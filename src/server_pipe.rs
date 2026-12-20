//! Starlight IME 后台命名管道服务端（兼容 Win32 + Chrome/Edge/UWP AppContainer + LPAC）

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use starlight_protocol::{
    encode_shutdown, FrameHeader, MsgKind, HEADER_LEN, MAX_FRAME_LEN, PIPE_PREFIX,
    SERVER_MUTEX_NAME,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE,
    ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, HWND,
    LPARAM, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenSessionId, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED,
    FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, OpenProcessToken, ResetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_TSF_EVENT: u32 = WM_APP + 0x41;

pub struct PipeInbound {
    pub client_id: u64,
    pub hdr: FrameHeader,
    pub body: Vec<u8>,
}

pub enum PipeEvent {
    Frame(PipeInbound),
    Disconnected(u64),
    ShutdownRequested,
}

struct ClientConn {
    handle: isize,
    closed: AtomicBool,
    write_lock: Mutex<()>,
}

impl Drop for ClientConn {
    fn drop(&mut self) {
        let h = HANDLE(self.handle as *mut _);
        if !h.is_invalid() && !h.0.is_null() {
            unsafe {
                let _ = DisconnectNamedPipe(h);
                let _ = CloseHandle(h);
            }
        }
    }
}

impl ClientConn {
    fn write_frame(&self, data: &[u8]) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let Ok(_g) = self.write_lock.lock() else {
            return false;
        };
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let h = HANDLE(self.handle as *mut _);
        if h.is_invalid() || h.0.is_null() {
            return false;
        }
        let Ok(ev) = (unsafe { CreateEventW(None, true, false, None) }) else {
            return false;
        };
        let mut ov = OVERLAPPED {
            hEvent: ev,
            ..Default::default()
        };
        let mut written = 0u32;
        let ok = unsafe { WriteFile(h, Some(data), Some(&mut written), Some(&mut ov)) };
        let res = match ok {
            Ok(()) => true,
            Err(_) => {
                if unsafe { GetLastError() } == ERROR_IO_PENDING {
                    if unsafe { WaitForSingleObject(ev, 30) } == WAIT_OBJECT_0 {
                        let mut n = 0u32;
                        unsafe { GetOverlappedResult(h, &ov, &mut n, false).is_ok() }
                    } else {
                        unsafe {
                            let _ = CancelIoEx(h, Some(&ov));
                            let mut n = 0u32;
                            let _ = GetOverlappedResult(h, &ov, &mut n, true);
                        }
                        false
                    }
                } else {
                    false
                }
            }
        };
        unsafe {
            let _ = CloseHandle(ev);
        }
        res
    }
}

type BroadcastSlot = Arc<(Mutex<Option<(u64, Vec<u8>)>>, Condvar)>;

pub struct PipeServer {
    pipe_name: String,
    stop: Arc<AtomicBool>,
    clients: Arc<Mutex<HashMap<u64, Arc<ClientConn>>>>,
    rx: mpsc::Receiver<PipeEvent>,
    mutex_handle: HANDLE,
    broadcast_slot: BroadcastSlot,
    broadcast_seq: AtomicU64,
}

impl PipeServer {
    /// 获取当前用户的管道名与 SID，支持 `--replace` 通知旧实例退出
    pub fn start(wake_hwnd: HWND, replace_existing: bool) -> Result<Self, String> {
        let (sid, session_id) = current_user_sid_and_session();
        let pipe_name = format!("{PIPE_PREFIX}{sid}.{session_id}");

        if replace_existing {
            send_shutdown_to_existing(&pipe_name);
            thread::sleep(Duration::from_millis(160));
        }

        let mtx_name = HSTRING::from(SERVER_MUTEX_NAME);
        let mutex_handle = unsafe {
            CreateMutexW(None, false, PCWSTR(mtx_name.as_ptr()))
                .map_err(|e| format!("CreateMutexW 失败: {e:?}"))?
        };
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(mutex_handle);
            }
            return Err("已有 Starlight IME 服务实例正在运行（加 --replace 可热替换）".to_string());
        }

        let sddl = format!(
            "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;GRGW;;;{sid})(A;;GRGW;;;AC)(A;;GRGW;;;S-1-15-2-2)S:(ML;;NW;;;LW)"
        );

        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let clients: Arc<Mutex<HashMap<u64, Arc<ClientConn>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let broadcast_slot: BroadcastSlot = Arc::new((Mutex::new(None), Condvar::new()));
        let bcast_stop = Arc::clone(&stop);
        let bcast_clients = Arc::clone(&clients);
        let bcast_slot = Arc::clone(&broadcast_slot);
        thread::Builder::new()
            .name("starlight-pipe-broadcast".to_string())
            .spawn(move || {
                broadcast_loop(bcast_stop, bcast_slot, bcast_clients);
            })
            .map_err(|e| format!("创建管道广播线程失败: {e}"))?;

        let accept_stop = Arc::clone(&stop);
        let accept_clients = Arc::clone(&clients);
        let accept_name = pipe_name.clone();
        let wake_raw = wake_hwnd.0 as isize;
        let next_id = Arc::new(AtomicU64::new(1));

        thread::Builder::new()
            .name("starlight-pipe-accept".to_string())
            .spawn(move || {
                accept_loop(
                    accept_name,
                    sddl,
                    accept_stop,
                    accept_clients,
                    tx,
                    wake_raw,
                    next_id,
                );
            })
            .map_err(|e| format!("创建管道监听线程失败: {e}"))?;

        Ok(Self {
            pipe_name,
            stop,
            clients,
            rx,
            mutex_handle,
            broadcast_slot,
            broadcast_seq: AtomicU64::new(0),
        })
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    pub fn try_recv(&self) -> Option<PipeEvent> {
        self.rx.try_recv().ok()
    }

    pub fn send_to(&self, client_id: u64, frame: &[u8]) -> bool {
        let conn = self
            .clients
            .lock()
            .ok()
            .and_then(|m| m.get(&client_id).cloned());
        match conn {
            Some(c) => c.write_frame(frame),
            None => false,
        }
    }

    /// 微秒级入队最新广播帧，由单一后台广播线程异步发送给所有客户端；
    /// 绝不在 UI 线程同步遍历慢读客户端。
    pub fn broadcast_async(&self, frame: Vec<u8>) {
        let seq = self
            .broadcast_seq
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let (lock, cv) = &*self.broadcast_slot;
        if let Ok(mut slot) = lock.lock() {
            *slot = Some((seq, frame));
            cv.notify_one();
        }
    }
}

#[cfg(test)]
impl PipeServer {
    pub(crate) fn stub_for_test() -> Self {
        let (_tx, rx) = mpsc::channel();
        Self {
            pipe_name: String::new(),
            stop: Arc::new(AtomicBool::new(false)),
            clients: Arc::new(Mutex::new(HashMap::new())),
            rx,
            mutex_handle: HANDLE::default(),
            broadcast_slot: Arc::new((Mutex::new(None), Condvar::new())),
            broadcast_seq: AtomicU64::new(0),
        }
    }
}

fn broadcast_loop(stop: Arc<AtomicBool>, slot: BroadcastSlot, clients: Arc<Mutex<HashMap<u64, Arc<ClientConn>>>>) {
    let (lock, cv) = &*slot;
    let mut last_sent = 0u64;
    loop {
        let frame = {
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            loop {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                if let Some((seq, _)) = guard.as_ref() {
                    if *seq != last_sent {
                        break;
                    }
                }
                let (g, _) = match cv.wait_timeout(guard, Duration::from_millis(250)) {
                    Ok(x) => x,
                    Err(p) => p.into_inner(),
                };
                guard = g;
            }
            let (seq, frame) = guard.take().unwrap();
            last_sent = seq;
            frame
        };
        let conns: Vec<Arc<ClientConn>> = clients
            .lock()
            .ok()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        for c in conns {
            let _ = c.write_frame(&frame);
        }
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        {
            let (_, cv) = &*self.broadcast_slot;
            cv.notify_all();
        }
        // 主动连一次自己，解除 ConnectNamedPipe 等待
        let p = HSTRING::from(&self.pipe_name);
        if let Ok(h) = unsafe {
            CreateFileW(
                PCWSTR(p.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        } {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        if !self.mutex_handle.is_invalid() && !self.mutex_handle.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.mutex_handle);
            }
        }
    }
}

fn wake_ui(hwnd_raw: isize) {
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut _),
                WM_APP_TSF_EVENT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn send_shutdown_to_existing(pipe_name: &str) {
    let p = HSTRING::from(pipe_name);
    let Ok(h) = (unsafe {
        CreateFileW(
            PCWSTR(p.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }) else {
        return;
    };
    if let Some(frame) = encode_shutdown(1) {
        let mut written = 0u32;
        unsafe {
            let _ = WriteFile(h, Some(&frame), Some(&mut written), None);
        }
    }
    unsafe {
        let _ = CloseHandle(h);
    }
}

fn create_pipe_instance(pipe_name: &str, sddl: &str) -> Option<HANDLE> {
    let sddl_h = HSTRING::from(sddl);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let sd_ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_h.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .is_ok()
    };

    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: if sd_ok { sd.0 } else { std::ptr::null_mut() },
        bInheritHandle: false.into(),
    };

    let name_h = HSTRING::from(pipe_name);
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(name_h.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            MAX_FRAME_LEN as u32,
            MAX_FRAME_LEN as u32,
            0,
            if sd_ok { Some(&mut sa as *mut _) } else { None },
        )
    };

    if sd_ok && !sd.0.is_null() {
        unsafe {
            let _ = LocalFree(HLOCAL(sd.0));
        }
    }

    if h.is_invalid() {
        None
    } else {
        Some(h)
    }
}

fn accept_loop(
    pipe_name: String,
    sddl: String,
    stop: Arc<AtomicBool>,
    clients: Arc<Mutex<HashMap<u64, Arc<ClientConn>>>>,
    tx: mpsc::Sender<PipeEvent>,
    wake_hwnd: isize,
    next_id: Arc<AtomicU64>,
) {
    let Ok(ev) = (unsafe { CreateEventW(None, true, false, None) }) else {
        return;
    };

    while !stop.load(Ordering::Acquire) {
        let Some(h) = create_pipe_instance(&pipe_name, &sddl) else {
            thread::sleep(Duration::from_millis(120));
            continue;
        };

        unsafe {
            let _ = ResetEvent(ev);
        }
        let mut ov = OVERLAPPED {
            hEvent: ev,
            ..Default::default()
        };
        let connected = match unsafe { ConnectNamedPipe(h, Some(&mut ov)) } {
            Ok(()) => true,
            Err(_) => {
                let err = unsafe { GetLastError() };
                if err == ERROR_PIPE_CONNECTED {
                    true
                } else if err == ERROR_IO_PENDING {
                    loop {
                        if stop.load(Ordering::Acquire) {
                            unsafe {
                                let _ = CancelIoEx(h, Some(&ov));
                                let mut dummy = 0u32;
                                let _ = GetOverlappedResult(h, &ov, &mut dummy, true);
                            }
                            break false;
                        }
                        if unsafe { WaitForSingleObject(ev, 250) } == WAIT_OBJECT_0 {
                            let mut dummy = 0u32;
                            break unsafe { GetOverlappedResult(h, &ov, &mut dummy, false).is_ok() };
                        }
                    }
                } else {
                    false
                }
            }
        };

        if !connected || stop.load(Ordering::Acquire) {
            unsafe {
                let _ = CloseHandle(h);
            }
            continue;
        }

        let cid = next_id.fetch_add(1, Ordering::Relaxed);
        let conn = Arc::new(ClientConn {
            handle: h.0 as isize,
            closed: AtomicBool::new(false),
            write_lock: Mutex::new(()),
        });
        if let Ok(mut map) = clients.lock() {
            map.insert(cid, Arc::clone(&conn));
        }

        let c_stop = Arc::clone(&stop);
        let c_clients = Arc::clone(&clients);
        let c_tx = tx.clone();
        let _ = thread::Builder::new()
            .name(format!("starlight-client-{cid}"))
            .spawn(move || {
                client_read_loop(cid, conn, c_stop, c_clients, c_tx, wake_hwnd);
            });
    }

    unsafe {
        let _ = CloseHandle(ev);
    }
}

fn client_read_loop(
    cid: u64,
    conn: Arc<ClientConn>,
    stop: Arc<AtomicBool>,
    clients: Arc<Mutex<HashMap<u64, Arc<ClientConn>>>>,
    tx: mpsc::Sender<PipeEvent>,
    wake_hwnd: isize,
) {
    let h = HANDLE(conn.handle as *mut _);
    let mut buf = vec![0u8; MAX_FRAME_LEN];
    let Ok(ev) = (unsafe { CreateEventW(None, true, false, None) }) else {
        return;
    };

    while !stop.load(Ordering::Acquire) {
        unsafe {
            let _ = ResetEvent(ev);
        }
        let mut ov = OVERLAPPED {
            hEvent: ev,
            ..Default::default()
        };
        let mut nread = 0u32;
        let ok = match unsafe { ReadFile(h, Some(&mut buf), Some(&mut nread), Some(&mut ov)) } {
            Ok(()) => true,
            Err(_) => {
                let err = unsafe { GetLastError() };
                if err == ERROR_IO_PENDING {
                    loop {
                        if stop.load(Ordering::Acquire) {
                            unsafe {
                                let _ = CancelIoEx(h, Some(&ov));
                                let _ = GetOverlappedResult(h, &ov, &mut nread, true);
                            }
                            break false;
                        }
                        if unsafe { WaitForSingleObject(ev, 250) } == WAIT_OBJECT_0 {
                            break unsafe { GetOverlappedResult(h, &ov, &mut nread, false).is_ok() };
                        }
                    }
                } else if err == ERROR_BROKEN_PIPE {
                    false
                } else {
                    false
                }
            }
        };

        if !ok || (nread as usize) < HEADER_LEN {
            break;
        }
        let slice = &buf[..nread as usize];
        let Some(hdr) = FrameHeader::decode(slice) else {
            break;
        };
        if (hdr.len as usize) != slice.len() {
            continue;
        }
        if hdr.kind == MsgKind::Shutdown as u8 {
            let _ = tx.send(PipeEvent::ShutdownRequested);
            wake_ui(wake_hwnd);
            break;
        }
        if hdr.ver != starlight_protocol::PROTO_VERSION {
            break;
        }
        let body = slice[HEADER_LEN..hdr.len as usize].to_vec();
        let _ = tx.send(PipeEvent::Frame(PipeInbound {
            client_id: cid,
            hdr,
            body,
        }));
        wake_ui(wake_hwnd);
    }

    conn.closed.store(true, Ordering::Release);
    if let Ok(mut map) = clients.lock() {
        map.remove(&cid);
    }
    unsafe {
        let _ = CancelIoEx(h, None);
        let _ = CloseHandle(ev);
    }
    let _ = tx.send(PipeEvent::Disconnected(cid));
    wake_ui(wake_hwnd);
}

pub fn current_user_sid_and_session() -> (String, u32) {
    let mut token = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return ("default".to_string(), 0);
    }

    let mut session_id = 0u32;
    let mut slen = std::mem::size_of::<u32>() as u32;
    unsafe {
        let _ = GetTokenInformation(
            token,
            TokenSessionId,
            Some(&mut session_id as *mut _ as *mut _),
            slen,
            &mut slen,
        );
    }

    let mut sid_str = "default".to_string();
    let mut needed = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    if needed > 0 {
        let mut buf = vec![0u8; needed as usize];
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr() as *mut _),
                needed,
                &mut needed,
            )
        }
        .is_ok()
        {
            let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
            let mut psid = PWSTR::null();
            if unsafe { ConvertSidToStringSidW(tu.User.Sid, &mut psid) }.is_ok() && !psid.is_null() {
                unsafe {
                    sid_str = psid.to_string().unwrap_or_else(|_| "default".to_string());
                    let _ = LocalFree(HLOCAL(psid.0 as *mut _));
                }
            }
        }
    }

    unsafe {
        let _ = CloseHandle(token);
    }
    (sid_str, session_id)
}
