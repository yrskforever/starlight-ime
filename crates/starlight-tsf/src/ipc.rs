//! TSF 极薄外壳命名管道双工通信客户端
//!
//! 关键防卡死与线程安全铁律：
//! - 管道名由当前进程 Token 的 UserSID + SessionId 派生，Win32 与 AppContainer 进程结果一致；
//! - 严禁调用 WaitNamedPipe；无服务端时立即离线并英文直通；
//! - 写管道由 UI 线程顺序加锁执行，读管道独占后台读线程；
//! - 应答帧通过 Event 唤醒 UI 线程（45ms 硬超时，连续 3 次超时熔断 2s）；
//! - 服务端主动推送帧（鼠标点选上屏、就地润色、聊天写回）入队后 PostMessage 到 STA 隐藏窗口！

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use starlight_protocol::{
    decode_hello_resp, encode_hello_req, encode_sync_mode, FrameHeader, HelloReq, MsgKind,
    SyncModePush, HEADER_LEN, MAX_FRAME_LEN, PIPE_PREFIX, PROTO_VERSION,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, ERROR_IO_PENDING, GENERIC_READ,
    GENERIC_WRITE, HANDLE, HLOCAL, HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
    TokenIsAppContainer, TokenSessionId, TokenUser, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED,
    FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Pipes::{SetNamedPipeHandleState, PIPE_READMODE_MESSAGE};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, CreateProcessW, GetCurrentProcess, GetCurrentProcessId,
    OpenProcessToken, ReleaseMutex, ResetEvent, SetEvent, WaitForSingleObject,
    CREATE_BREAKAWAY_FROM_JOB, DETACHED_PROCESS, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_APP_IPC_PUSH: u32 = WM_APP + 0x21;
pub const WM_APP_IPC_DISCONNECTED: u32 = WM_APP + 0x22;
pub const WM_APP_IPC_READY: u32 = WM_APP + 0x23;

const CONN_DISCONNECTED: u8 = 0;
const CONN_CONNECTING: u8 = 1;
const CONN_HANDSHAKING: u8 = 2;
const CONN_SYNCING_STA: u8 = 3;
const CONN_READY: u8 = 4;

const REQUEST_TIMEOUT_MS: u32 = 45;
const CIRCUIT_BREAK_DURATION: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub struct PushFrame {
    pub hdr: FrameHeader,
    pub body: Vec<u8>,
}

struct PendingWait {
    seq: u32,
    expected_kind: u8,
    event: HANDLE,
    response: Option<(FrameHeader, Vec<u8>)>,
}
unsafe impl Send for PendingWait {}

struct PipeHandle {
    handle: HANDLE,
    closed: AtomicBool,
}
unsafe impl Send for PipeHandle {}
unsafe impl Sync for PipeHandle {}

impl PipeHandle {
    fn new(handle: HANDLE) -> Arc<Self> {
        Arc::new(Self {
            handle,
            closed: AtomicBool::new(false),
        })
    }
}

impl Drop for PipeHandle {
    fn drop(&mut self) {
        if !self.handle.is_invalid() && !self.handle.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

struct SharedIpc {
    pipe_name: String,
    is_appcontainer: bool,
    is_medium_il: bool,
    msg_hwnd: isize,
    dll_hmodule: isize,
    stop: AtomicBool,
    conn_state: AtomicU8,
    server_build_id: AtomicU64,
    seq: AtomicU32,
    launch_requested: AtomicBool,
    reconnect_event: HANDLE,
    pipe_handle: Mutex<Option<Arc<PipeHandle>>>,
    write_lock: Mutex<()>,
    pending: Mutex<PendingWait>,
    pushes: Mutex<VecDeque<PushFrame>>,
    circuit: Mutex<CircuitState>,
    last_launch: Mutex<Option<Instant>>,
}

unsafe impl Send for SharedIpc {}
unsafe impl Sync for SharedIpc {}

struct CircuitState {
    consecutive_timeouts: u32,
    broken_until: Option<Instant>,
}

pub struct IpcClient {
    shared: Arc<SharedIpc>,
    reader_thread: Option<JoinHandle<()>>,
}

impl IpcClient {
    pub fn new(msg_hwnd: HWND, dll_hmodule: isize) -> Option<Self> {
        let (sid, session_id, is_appcontainer, is_medium_il) = query_process_identity();
        let pipe_name = format!("{PIPE_PREFIX}{sid}.{session_id}");
        let wait_event = unsafe { CreateEventW(None, true, false, None).ok()? };
        let reconnect_event = match unsafe { CreateEventW(None, false, false, None) } {
            Ok(h) => h,
            Err(_) => {
                unsafe {
                    let _ = CloseHandle(wait_event);
                }
                return None;
            }
        };

        let shared = Arc::new(SharedIpc {
            pipe_name,
            is_appcontainer,
            is_medium_il,
            msg_hwnd: msg_hwnd.0 as isize,
            dll_hmodule,
            stop: AtomicBool::new(false),
            conn_state: AtomicU8::new(CONN_DISCONNECTED),
            server_build_id: AtomicU64::new(0),
            seq: AtomicU32::new(1),
            launch_requested: AtomicBool::new(false),
            reconnect_event,
            pipe_handle: Mutex::new(None),
            write_lock: Mutex::new(()),
            pending: Mutex::new(PendingWait {
                seq: 0,
                expected_kind: 0,
                event: wait_event,
                response: None,
            }),
            pushes: Mutex::new(VecDeque::new()),
            circuit: Mutex::new(CircuitState {
                consecutive_timeouts: 0,
                broken_until: None,
            }),
            last_launch: Mutex::new(None),
        });

        let bg = Arc::clone(&shared);
        let reader_thread = thread::Builder::new()
            .name("starlight-tsf-ipc".to_string())
            .spawn(move || reader_loop(bg))
            .ok();

        Some(Self {
            shared,
            reader_thread,
        })
    }

    pub fn next_seq(&self) -> u32 {
        self.shared.seq.fetch_add(1, Ordering::Relaxed)
    }

    pub fn is_ready(&self) -> bool {
        self.shared.conn_state.load(Ordering::Acquire) == CONN_READY
    }

    pub fn is_connected(&self) -> bool {
        self.is_ready()
    }

    pub fn is_connecting_or_handshaking(&self) -> bool {
        let state = self.shared.conn_state.load(Ordering::Acquire);
        state == CONN_CONNECTING || state == CONN_HANDSHAKING || state == CONN_SYNCING_STA
    }

    pub fn confirm_sta_ready(&self) -> bool {
        self.shared
            .conn_state
            .compare_exchange(
                CONN_SYNCING_STA,
                CONN_READY,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    pub fn server_build_id(&self) -> u64 {
        self.shared.server_build_id.load(Ordering::Acquire)
    }

    /// 尝试立即拉起/唤醒连接（非阻塞，仅在离线且未熔断时触发；STA 线程零阻塞）
    pub fn nudge_connect(&self) {
        if !self.is_connected() && !self.is_circuit_broken() {
            request_launch(&self.shared);
        }
    }

    pub fn drain_pushes(&self) -> Vec<PushFrame> {
        let Ok(mut q) = self.shared.pushes.lock() else {
            return Vec::new();
        };
        q.drain(..).collect()
    }

    fn is_circuit_broken(&self) -> bool {
        let Ok(mut c) = self.shared.circuit.lock() else {
            return false;
        };
        if let Some(until) = c.broken_until {
            if Instant::now() < until {
                return true;
            }
            c.broken_until = None;
            c.consecutive_timeouts = 0;
        }
        false
    }

    fn record_timeout(&self) {
        if let Ok(mut c) = self.shared.circuit.lock() {
            c.consecutive_timeouts = c.consecutive_timeouts.saturating_add(1);
            if c.consecutive_timeouts >= 3 {
                c.broken_until = Some(Instant::now() + CIRCUIT_BREAK_DURATION);
                drop_pipe_handle(&self.shared);
            }
        }
    }

    fn record_success(&self) {
        if let Ok(mut c) = self.shared.circuit.lock() {
            c.consecutive_timeouts = 0;
            c.broken_until = None;
        }
    }

    /// 发送单向通知（如 CaretRect / Focus / OpResult），超时 15ms 即放弃
    pub fn send_notify(&self, frame: &[u8]) -> bool {
        if !self.is_ready() || self.is_circuit_broken() {
            return false;
        }
        write_frame_overlapped(&self.shared, frame, 15)
    }

    /// 发送同步请求并等待对应 seq 回包（写 15ms + 等待 45ms，连续 3 次超时熔断 2s，绝不卡死键盘）
    pub fn send_request(&self, seq: u32, frame: &[u8]) -> Option<(FrameHeader, Vec<u8>)> {
        if self.is_circuit_broken() {
            return None;
        }
        if !self.is_ready() {
            request_launch(&self.shared);
            return None;
        }

        let expected_kind = frame.get(4).copied().unwrap_or(0);
        let wait_event = {
            let mut p = self.shared.pending.lock().ok()?;
            p.seq = seq;
            p.expected_kind = expected_kind;
            p.response = None;
            unsafe {
                let _ = ResetEvent(p.event);
            }
            p.event
        };

        if !write_frame_overlapped(&self.shared, frame, 15) {
            if let Ok(mut p) = self.shared.pending.lock() {
                p.seq = 0;
                p.expected_kind = 0;
            }
            self.record_timeout();
            return None;
        }

        let wait_res = unsafe { WaitForSingleObject(wait_event, REQUEST_TIMEOUT_MS) };
        let resp = if let Ok(mut p) = self.shared.pending.lock() {
            p.seq = 0;
            p.expected_kind = 0;
            if wait_res == WAIT_OBJECT_0 {
                p.response.take()
            } else {
                None
            }
        } else {
            None
        };

        if resp.is_some() {
            self.record_success();
        } else {
            self.record_timeout();
        }
        resp
    }
}

impl Drop for IpcClient {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        drop_pipe_handle(&self.shared);
        if let Some(th) = self.reader_thread.take() {
            let _ = th.join();
        }
        if let Ok(p) = self.shared.pending.lock() {
            if !p.event.is_invalid() {
                unsafe {
                    let _ = CloseHandle(p.event);
                }
            }
        }
        if !self.shared.reconnect_event.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.shared.reconnect_event);
            }
        }
    }
}

fn request_launch(shared: &SharedIpc) {
    shared.launch_requested.store(true, Ordering::Release);
    unsafe {
        let _ = SetEvent(shared.reconnect_event);
    }
}

fn current_pipe_handle(shared: &SharedIpc) -> Option<Arc<PipeHandle>> {
    let slot = shared
        .pipe_handle
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    slot.clone()
}

fn drop_pipe_handle(shared: &SharedIpc) {
    let was_ready =
        shared.conn_state.swap(CONN_DISCONNECTED, Ordering::AcqRel) == CONN_READY;
    shared.server_build_id.store(0, Ordering::Release);
    {
        let mut slot = shared
            .pipe_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pipe) = slot.take() {
            pipe.closed.store(true, Ordering::Release);
            if !pipe.handle.is_invalid() && !pipe.handle.0.is_null() {
                unsafe {
                    let _ = CancelIoEx(pipe.handle, None);
                }
            }
        }
    }
    if was_ready && shared.msg_hwnd != 0 && !shared.stop.load(Ordering::Acquire) {
        unsafe {
            let _ = PostMessageW(
                HWND(shared.msg_hwnd as *mut _),
                WM_APP_IPC_DISCONNECTED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn write_frame_overlapped(shared: &SharedIpc, frame: &[u8], timeout_ms: u32) -> bool {
    let Ok(_guard) = shared.write_lock.lock() else {
        return false;
    };
    let Some(pipe) = current_pipe_handle(shared) else {
        return false;
    };
    if pipe.closed.load(Ordering::Acquire) {
        return false;
    }
    let h = pipe.handle;
    let Ok(ev) = (unsafe { CreateEventW(None, true, false, None) }) else {
        return false;
    };
    let mut ov = OVERLAPPED {
        hEvent: ev,
        ..Default::default()
    };
    let mut written = 0u32;
    let ok = unsafe { WriteFile(h, Some(frame), Some(&mut written), Some(&mut ov)) };
    let success = match ok {
        Ok(()) => true,
        Err(_) => {
            if unsafe { GetLastError() } == ERROR_IO_PENDING {
                let wr = unsafe { WaitForSingleObject(ev, timeout_ms) };
                if wr == WAIT_OBJECT_0 {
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
    if !success {
        drop_pipe_handle(shared);
    }
    success
}

fn try_connect_pipe(shared: &SharedIpc) -> Option<HANDLE> {
    let path = HSTRING::from(&shared.pipe_name);
    let h = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0),
            None,
        )
        .ok()?
    };
    if h.is_invalid() {
        return None;
    }
    let mut mode = PIPE_READMODE_MESSAGE;
    unsafe {
        let _ = SetNamedPipeHandleState(h, Some(&mut mode), None, None);
    }
    Some(h)
}

fn reader_loop(shared: Arc<SharedIpc>) {
    let mut backoff_ms = 200u64;
    let mut read_buf = vec![0u8; MAX_FRAME_LEN];
    let Ok(read_ev) = (unsafe { CreateEventW(None, true, false, None) }) else {
        return;
    };

    while !shared.stop.load(Ordering::Acquire) {
        shared.conn_state.store(CONN_CONNECTING, Ordering::Release);
        if let Some(raw_handle) = try_connect_pipe(&shared) {
            let pipe = PipeHandle::new(raw_handle);
            shared.launch_requested.store(false, Ordering::Release);
            {
                let mut slot = shared
                    .pipe_handle
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *slot = Some(Arc::clone(&pipe));
            }
            // 仅进入握手态，绝不在此置为 Ready
            shared.conn_state.store(CONN_HANDSHAKING, Ordering::Release);
            backoff_ms = 200;

            // 发送 Hello 握手
            let hello = HelloReq {
                pid: unsafe { GetCurrentProcessId() },
                arch: if cfg!(target_pointer_width = "64") { 64 } else { 32 },
                is_appcontainer: shared.is_appcontainer,
                caps: 0x3F,
                build_id: starlight_protocol::BUILD_ID,
            };
            let hello_seq = shared.seq.fetch_add(1, Ordering::Relaxed);
            let hello_sent = match encode_hello_req(hello_seq, 0, &hello) {
                Some(frame) => write_frame_overlapped(&shared, &frame, 30),
                None => false,
            };

            if hello_sent {
                let handshake_deadline = Instant::now() + Duration::from_secs(2);
                let h = pipe.handle;

                // 持续读消息帧
                while !shared.stop.load(Ordering::Acquire)
                    && !pipe.closed.load(Ordering::Acquire)
                {
                    if shared.conn_state.load(Ordering::Acquire) == CONN_HANDSHAKING
                        && Instant::now() >= handshake_deadline
                    {
                        break;
                    }
                    unsafe {
                        let _ = ResetEvent(read_ev);
                    }
                    let mut ov = OVERLAPPED {
                        hEvent: read_ev,
                        ..Default::default()
                    };
                    let mut nread = 0u32;
                    let r =
                        unsafe { ReadFile(h, Some(&mut read_buf), Some(&mut nread), Some(&mut ov)) };
                    let ok = match r {
                        Ok(()) => true,
                        Err(_) => {
                            if unsafe { GetLastError() } == ERROR_IO_PENDING {
                                // 同一挂起的 ReadFile 持续等待：500ms 轮询退出/握手超时，
                                // 取消后必须 GetOverlappedResult(true) 收割，避免 ov/read_ev 悬空
                                loop {
                                    let wr = unsafe { WaitForSingleObject(read_ev, 500) };
                                    if wr == WAIT_OBJECT_0 {
                                        break unsafe {
                                            GetOverlappedResult(h, &ov, &mut nread, false).is_ok()
                                        };
                                    }
                                    let stop = shared.stop.load(Ordering::Acquire);
                                    let closed = pipe.closed.load(Ordering::Acquire);
                                    let handshake_expired = shared
                                        .conn_state
                                        .load(Ordering::Acquire)
                                        == CONN_HANDSHAKING
                                        && Instant::now() >= handshake_deadline;
                                    if stop || closed || handshake_expired {
                                        unsafe {
                                            let _ = CancelIoEx(h, Some(&ov));
                                            let mut dummy = 0u32;
                                            let _ = GetOverlappedResult(h, &ov, &mut dummy, true);
                                        }
                                        break false;
                                    }
                                }
                            } else {
                                false
                            }
                        }
                    };
                    if !ok || (nread as usize) < HEADER_LEN {
                        break;
                    }
                    let slice = &read_buf[..nread as usize];
                    let Some(hdr) = FrameHeader::decode(slice) else {
                        break;
                    };
                    if hdr.ver != PROTO_VERSION {
                        // 协议版本不匹配：立即断开连接直通输入，绝不静默解错帧
                        break;
                    }
                    if (hdr.len as usize) != slice.len() {
                        // 声明长度与实际报文长度不一致：拒绝残帧/错帧并断开
                        break;
                    }
                    let body = slice[HEADER_LEN..hdr.len as usize].to_vec();

                    if hdr.is_response() {
                        if hdr.kind == MsgKind::Hello as u8 {
                            if shared.conn_state.load(Ordering::Acquire) == CONN_HANDSHAKING
                                && hdr.ver == PROTO_VERSION
                                && hdr.seq == hello_seq
                            {
                                if let Some(hr) = decode_hello_resp(&body) {
                                    // 先压入初始 SyncModePush
                                    let sync_msg = SyncModePush {
                                        ascii_mode: hr.ascii_mode,
                                        en_punct_mode: hr.en_punct_mode,
                                    };
                                    if let Some(sync_frame) = encode_sync_mode(0, 0, &sync_msg) {
                                        if let (Some(sync_hdr), Some(sync_body)) = (
                                            FrameHeader::decode(&sync_frame),
                                            sync_frame.get(HEADER_LEN..),
                                        ) {
                                            if let Ok(mut q) = shared.pushes.lock() {
                                                if q.len() < 64 {
                                                    q.push_back(PushFrame {
                                                        hdr: sync_hdr,
                                                        body: sync_body.to_vec(),
                                                    });
                                                }
                                            }
                                        }
                                    }
                                    // 记录对端 build_id，先置 SYNCING_STA（is_ready 仍为 false），
                                    // 待 STA 窗口确认同步后再由 confirm_sta_ready 置为 READY
                                    shared
                                        .server_build_id
                                        .store(hr.build_id, Ordering::Release);
                                    shared
                                        .conn_state
                                        .store(CONN_SYNCING_STA, Ordering::Release);
                                    if shared.msg_hwnd != 0 {
                                        unsafe {
                                            let _ = PostMessageW(
                                                HWND(shared.msg_hwnd as *mut _),
                                                WM_APP_IPC_PUSH,
                                                WPARAM(0),
                                                LPARAM(0),
                                            );
                                            let _ = PostMessageW(
                                                HWND(shared.msg_hwnd as *mut _),
                                                WM_APP_IPC_READY,
                                                WPARAM(0),
                                                LPARAM(0),
                                            );
                                        }
                                    }
                                }
                            }
                            continue;
                        }
                        if let Ok(mut p) = shared.pending.lock() {
                            if p.seq == hdr.seq
                                && p.seq != 0
                                && p.expected_kind == hdr.kind
                            {
                                p.response = Some((hdr, body));
                                unsafe {
                                    let _ = SetEvent(p.event);
                                }
                            }
                        }
                    } else {
                        if let Ok(mut q) = shared.pushes.lock() {
                            if q.len() < 64 {
                                q.push_back(PushFrame { hdr, body });
                            }
                        }
                        if shared.msg_hwnd != 0 {
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(shared.msg_hwnd as *mut _),
                                    WM_APP_IPC_PUSH,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                }
            }

            drop_pipe_handle(&shared);
            drop(pipe);
        } else if shared.launch_requested.swap(false, Ordering::AcqRel) {
            // 连接失败且收到拉起请求：由后台线程执行文件探测与 CreateProcessW，绝不阻塞 STA
            maybe_launch_server(&shared);
        }

        // 退避等待重连（按 50ms 步进，可被 reconnect_event 立即唤醒，保证 Deactivate 秒退）
        let steps = (backoff_ms / 50).max(1);
        let mut woken = false;
        for _ in 0..steps {
            if shared.stop.load(Ordering::Acquire) {
                break;
            }
            let wr = unsafe { WaitForSingleObject(shared.reconnect_event, 50) };
            if wr == WAIT_OBJECT_0 {
                woken = true;
                break;
            }
        }
        if woken {
            backoff_ms = 200;
        } else {
            backoff_ms = (backoff_ms * 2).min(2000);
        }
    }

    unsafe {
        let _ = CloseHandle(read_ev);
    }
}

struct LaunchMutexGuard(HANDLE);

impl Drop for LaunchMutexGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = ReleaseMutex(self.0);
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn maybe_launch_server(shared: &SharedIpc) {
    // 铁律：仅在非 AppContainer 且 Medium 完整性进程中拉起，禁止拉出提权或沙箱 Server！
    if shared.is_appcontainer || !shared.is_medium_il {
        return;
    }
    if let Ok(mut last) = shared.last_launch.lock() {
        if let Some(t) = *last {
            if t.elapsed() < Duration::from_secs(5) {
                return;
            }
        }
        *last = Some(Instant::now());
    }

    // 跨进程启动互斥量：请求初始所有权并检查是否已有其他进程持有，
    // 持有锁时绝不再并发拉起第二个短命 Server
    let guard_name = HSTRING::from(starlight_protocol::LAUNCH_MUTEX_NAME);
    let Ok(raw_mtx) =
        (unsafe { CreateMutexW(None, true, PCWSTR(guard_name.as_ptr())) })
    else {
        return;
    };
    let already_existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_existed {
        let wr = unsafe { WaitForSingleObject(raw_mtx, 0) };
        if wr != WAIT_OBJECT_0 && wr != WAIT_ABANDONED {
            unsafe {
                let _ = CloseHandle(raw_mtx);
            }
            return;
        }
    }
    let _mtx_guard = LaunchMutexGuard(raw_mtx);

    let mut dll_buf = vec![0u16; 1024];
    let n = unsafe {
        GetModuleFileNameW(
            windows::Win32::Foundation::HMODULE(shared.dll_hmodule as *mut _),
            &mut dll_buf,
        )
    } as usize;
    if n == 0 || n >= dll_buf.len() {
        return;
    }
    let dll_path = std::path::PathBuf::from(String::from_utf16_lossy(&dll_buf[..n]));
    let Some(dll_dir) = dll_path.parent() else {
        return;
    };

    // 依次在同目录、上一级目录（如 C:\Program Files\Starlight\x64 -> ..\starlight-ime.exe）查找 Server
    let candidates = [
        dll_dir.join("starlight-ime.exe"),
        dll_dir
            .parent()
            .map(|p| p.join("starlight-ime.exe"))
            .unwrap_or_default(),
    ];
    let Some(exe) = candidates.into_iter().find(|p| p.is_file()) else {
        return;
    };

    let cmd = format!("\"{}\" --server", exe.display());
    let mut cmd_w: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    let mut started = unsafe {
        CreateProcessW(
            None,
            PWSTR(cmd_w.as_mut_ptr()),
            None,
            None,
            false,
            CREATE_BREAKAWAY_FROM_JOB | DETACHED_PROCESS,
            None,
            None,
            &si,
            &mut pi,
        )
        .is_ok()
    };
    if !started {
        started = unsafe {
            CreateProcessW(
                None,
                PWSTR(cmd_w.as_mut_ptr()),
                None,
                None,
                false,
                DETACHED_PROCESS,
                None,
                None,
                &si,
                &mut pi,
            )
            .is_ok()
        };
    }
    if started {
        unsafe {
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
    }
}

fn query_process_identity() -> (String, u32, bool, bool) {
    let mut token = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return ("default".to_string(), 0, false, false);
    }

    // 0. SessionId（直接从 TokenSessionId 读取，AppContainer/Win32 通用）
    let mut session_id = 0u32;
    let mut sid_len = std::mem::size_of::<u32>() as u32;
    unsafe {
        let _ = GetTokenInformation(
            token,
            TokenSessionId,
            Some(&mut session_id as *mut _ as *mut _),
            sid_len,
            &mut sid_len,
        );
    }

    // 1. User SID 字符串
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

    // 2. 是否 AppContainer
    let mut is_ac = 0u32;
    let mut ac_len = std::mem::size_of::<u32>() as u32;
    let is_appcontainer = unsafe {
        GetTokenInformation(
            token,
            TokenIsAppContainer,
            Some(&mut is_ac as *mut _ as *mut _),
            ac_len,
            &mut ac_len,
        )
        .is_ok()
            && is_ac != 0
    };

    // 3. 完整性级别（仅 Medium 允许兜底拉起 Server）
    let mut is_medium_il = false;
    let mut il_needed = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut il_needed) };
    if il_needed > 0 {
        let mut il_buf = vec![0u8; il_needed as usize];
        if unsafe {
            GetTokenInformation(
                token,
                TokenIntegrityLevel,
                Some(il_buf.as_mut_ptr() as *mut _),
                il_needed,
                &mut il_needed,
            )
        }
        .is_ok()
        {
            let tml = unsafe { &*(il_buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
            unsafe {
                let count = *GetSidSubAuthorityCount(tml.Label.Sid);
                if count > 0 {
                    let rid = *GetSidSubAuthority(tml.Label.Sid, (count - 1) as u32);
                    const SECURITY_MANDATORY_MEDIUM_RID: u32 = 0x2000;
                    is_medium_il = rid == SECURITY_MANDATORY_MEDIUM_RID;
                }
            }
        }
    }

    unsafe {
        let _ = CloseHandle(token);
    }
    (sid_str, session_id, is_appcontainer, is_medium_il)
}
