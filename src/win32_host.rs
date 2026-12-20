#![allow(dead_code)]

//! 去 Chat 化的 Win32 宿主层：
//! - 仅保留主舞台窗 `STAGE_CLASS`、候选窗 `CAND_CLASS` 与独立分层浮标窗 `TOAST_CLASS`
//! - 不拦截 `Alt+C` / `Alt+Q` / `Ctrl+Space`（系统按键原样交由 `DefWindowProcW` 或事件队列）
//! - 统一管理 UI 事件队列、候选区透明命中快照、任务栏重建消息、DPI 与内存查询

use std::cell::RefCell;
use std::collections::VecDeque;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, LoadCursorW, PostQuitMessage, RegisterClassExW, CS_HREDRAW, CS_VREDRAW,
    HTCLIENT, HTTRANSPARENT, IDC_ARROW, MA_NOACTIVATE, SIZE_MINIMIZED, WM_ACTIVATEAPP, WM_CHAR,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEWHEEL, WM_MOVE, WM_NCHITTEST, WM_SIZE,
    WM_SYSKEYDOWN, WNDCLASSEXW,
};

use crate::frame_geo::HitRegionSnapshot;
use crate::server_pipe::WM_APP_TSF_EVENT;
use crate::tray::WM_APP_TRAY;

pub const STAGE_CLASS: PCWSTR = w!("StarlightImeV5Stage");
pub const CAND_CLASS: PCWSTR = w!("StarlightImeV5Cand");
pub const TOAST_CLASS: PCWSTR = w!("StarlightImeV5Toast");

/// 宿主窗口产生并投递到 UI 线程队列的事件（已彻底移除所有 Chat* 变体）。
#[derive(Debug, Clone)]
pub enum UiEvent {
    StageSize {
        w_px: u32,
        h_px: u32,
        dpi: f32,
        minimized: bool,
    },
    StageMove,
    StageEnterSizeMove,
    StageExitSizeMove,
    StageDpiChanged {
        dpi: f32,
        suggested: RECT,
    },
    StageActivateApp(bool),
    StageKeyDown {
        vk: u16,
        repeat: bool,
        ctrl: bool,
        alt: bool,
        shift: bool,
    },
    StageKeyUp {
        vk: u16,
    },
    StageChar {
        utf16: u16,
    },
    StageClick {
        x_dip: f32,
        y_dip: f32,
    },
    StageWheel {
        delta: i16,
    },
    StageClose,

    CandClick {
        x_dip: f32,
        y_dip: f32,
    },
    CandDpiChanged,

    TsfPipeWake,
    TrayCallback(usize),
    TaskbarCreated,
}

thread_local! {
    static EVENT_QUEUE: RefCell<VecDeque<UiEvent>> = const { RefCell::new(VecDeque::new()) };
    static CAND_HIT_SNAPSHOT: RefCell<HitRegionSnapshot> = RefCell::new(HitRegionSnapshot::default());
    static TASKBAR_CREATED_MSG: RefCell<u32> = const { RefCell::new(0) };
}

pub fn push_event(ev: UiEvent) {
    EVENT_QUEUE.with(|q| q.borrow_mut().push_back(ev));
}

/// 按 FIFO 顺序取出当前线程全部待处理 UI 事件。
pub fn drain_events() -> Vec<UiEvent> {
    EVENT_QUEUE.with(|q| q.borrow_mut().drain(..).collect())
}

pub fn pending_event_count() -> usize {
    EVENT_QUEUE.with(|q| q.borrow().len())
}

pub fn set_cand_hit_snapshot(snapshot: HitRegionSnapshot) {
    CAND_HIT_SNAPSHOT.with(|s| *s.borrow_mut() = snapshot);
}

pub fn clear_cand_hit_snapshot() {
    CAND_HIT_SNAPSHOT.with(|s| *s.borrow_mut() = HitRegionSnapshot::default());
}

pub fn cand_hit_snapshot() -> HitRegionSnapshot {
    CAND_HIT_SNAPSHOT.with(|s| s.borrow().clone())
}

pub fn cand_hits_opaque(x: f32, y: f32) -> bool {
    CAND_HIT_SNAPSHOT.with(|s| s.borrow().hits_opaque(x, y))
}

pub fn set_taskbar_created_msg(msg: u32) {
    TASKBAR_CREATED_MSG.with(|m| *m.borrow_mut() = msg);
}

pub fn taskbar_created_msg() -> u32 {
    TASKBAR_CREATED_MSG.with(|m| *m.borrow())
}

pub fn loword_i16(v: usize) -> i16 {
    (v & 0xFFFF) as i16
}

pub fn hiword_i16(v: usize) -> i16 {
    ((v >> 16) & 0xFFFF) as i16
}

pub fn loword_u16(v: usize) -> u16 {
    (v & 0xFFFF) as u16
}

pub fn hiword_u16(v: usize) -> u16 {
    ((v >> 16) & 0xFFFF) as u16
}

pub fn is_key_down(vk: u16) -> bool {
    unsafe { (GetKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

/// 窗口 DPI（保证不低于 96）。
pub fn dpi_for_window(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd).max(96) as f32 }
}

/// 物理像素换算为 96-DPI 逻辑 DIP。
pub fn px_to_dip(px: f32, dpi: f32) -> f32 {
    px * 96.0 / dpi.max(96.0)
}

/// 进程物理内存工作集（MiB）；查询失败返回 0。
pub fn current_memory_mib() -> f64 {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS::default();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).is_ok() {
            pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }
}

/// 启用 Per-Monitor V2 DPI 感知（启动时调用一次）。
pub fn enable_per_monitor_dpi_awareness_v2() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 仅注册主舞台窗、候选窗与独立分层浮标窗三个窗口类（彻底不再注册 Chat 窗口类）。
pub fn register_classes() -> Result<(), String> {
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e:?}"))?;
        let cursor = LoadCursorW(None, IDC_ARROW).map_err(|e| format!("LoadCursorW: {e:?}"))?;
        for (name, proc) in [
            (
                STAGE_CLASS,
                stage_wnd_proc as unsafe extern "system" fn(_, _, _, _) -> _,
            ),
            (CAND_CLASS, cand_wnd_proc as _),
            (TOAST_CLASS, toast_wnd_proc as _),
        ] {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(proc),
                hInstance: hinst.into(),
                hCursor: cursor,
                lpszClassName: name,
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err("RegisterClassExW 失败".to_string());
            }
        }
    }
    Ok(())
}

pub unsafe extern "system" fn stage_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_SIZE => {
            let dpi = dpi_for_window(hwnd);
            let minimized = wp.0 as u32 == SIZE_MINIMIZED;
            let w_px = loword_u16(lp.0 as usize) as u32;
            let h_px = hiword_u16(lp.0 as usize) as u32;
            push_event(UiEvent::StageSize {
                w_px,
                h_px,
                dpi,
                minimized,
            });
            LRESULT(0)
        }
        WM_MOVE => {
            push_event(UiEvent::StageMove);
            LRESULT(0)
        }
        WM_ENTERSIZEMOVE => {
            push_event(UiEvent::StageEnterSizeMove);
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            push_event(UiEvent::StageExitSizeMove);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = hiword_u16(wp.0).max(96) as f32;
            let suggested = *(lp.0 as *const RECT);
            push_event(UiEvent::StageDpiChanged { dpi, suggested });
            LRESULT(0)
        }
        WM_ACTIVATEAPP => {
            push_event(UiEvent::StageActivateApp(wp.0 != 0));
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_KEYDOWN => {
            let vk = wp.0 as u16;
            let repeat = (lp.0 & (1 << 30)) != 0;
            push_event(UiEvent::StageKeyDown {
                vk,
                repeat,
                ctrl: is_key_down(VK_CONTROL.0),
                alt: is_key_down(VK_MENU.0),
                shift: is_key_down(VK_SHIFT.0),
            });
            LRESULT(0)
        }
        // Alt+C / Alt+Q 等系统组合键不再被拦截，交还系统默认处理。
        WM_SYSKEYDOWN => DefWindowProcW(hwnd, msg, wp, lp),
        WM_KEYUP => {
            push_event(UiEvent::StageKeyUp { vk: wp.0 as u16 });
            LRESULT(0)
        }
        WM_CHAR => {
            push_event(UiEvent::StageChar { utf16: wp.0 as u16 });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let dpi = dpi_for_window(hwnd);
            let x_dip = px_to_dip(loword_i16(lp.0 as usize) as f32, dpi);
            let y_dip = px_to_dip(hiword_i16(lp.0 as usize) as f32, dpi);
            push_event(UiEvent::StageClick { x_dip, y_dip });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = hiword_i16(wp.0);
            push_event(UiEvent::StageWheel { delta });
            LRESULT(0)
        }
        WM_APP_TSF_EVENT => {
            push_event(UiEvent::TsfPipeWake);
            LRESULT(0)
        }
        WM_APP_TRAY => {
            push_event(UiEvent::TrayCallback(lp.0 as usize));
            LRESULT(0)
        }
        WM_CLOSE => {
            push_event(UiEvent::StageClose);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => {
            let tcm = taskbar_created_msg();
            if tcm != 0 && msg == tcm {
                push_event(UiEvent::TaskbarCreated);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

pub unsafe extern "system" fn cand_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: loword_i16(lp.0 as usize) as i32,
                y: hiword_i16(lp.0 as usize) as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            let dpi = dpi_for_window(hwnd);
            let x = px_to_dip(pt.x as f32, dpi);
            let y = px_to_dip(pt.y as f32, dpi);
            // 仅在精确命中圆角候选卡实体、耳标、猫猫剪影或吊饰实体时接收点击，
            // 其余透明边距（含外发光/圆角外空白）一律跨进程穿透，且不裁切棱镜流光外发光。
            if cand_hits_opaque(x, y) {
                LRESULT(HTCLIENT as isize)
            } else {
                LRESULT(HTTRANSPARENT as isize)
            }
        }
        WM_LBUTTONDOWN => {
            let dpi = dpi_for_window(hwnd);
            let x_dip = px_to_dip(loword_i16(lp.0 as usize) as f32, dpi);
            let y_dip = px_to_dip(hiword_i16(lp.0 as usize) as f32, dpi);
            push_event(UiEvent::CandClick { x_dip, y_dip });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            push_event(UiEvent::CandDpiChanged);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// 独立分层浮标窗过程：纯展示、不激活、不接收任何输入（整窗由 WS_EX_LAYERED | WS_EX_TRANSPARENT 保证跨进程穿透）。
pub unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_queue_is_fifo_and_drains_cleanly() {
        let _ = drain_events();
        push_event(UiEvent::StageClose);
        push_event(UiEvent::CandClick {
            x_dip: 12.5,
            y_dip: 34.0,
        });
        push_event(UiEvent::TsfPipeWake);
        assert_eq!(pending_event_count(), 3);

        let events = drain_events();
        assert_eq!(events.len(), 3);
        assert!(matches!(events[0], UiEvent::StageClose));
        assert!(matches!(
            events[1],
            UiEvent::CandClick { x_dip, y_dip } if (x_dip - 12.5).abs() < 1e-4 && (y_dip - 34.0).abs() < 1e-4
        ));
        assert!(matches!(events[2], UiEvent::TsfPipeWake));
        assert_eq!(pending_event_count(), 0);
        assert!(drain_events().is_empty());
    }

    #[test]
    fn cand_hit_snapshot_roundtrip_and_opaque_test() {
        clear_cand_hit_snapshot();
        assert!(!cand_hits_opaque(10.0, 10.0));

        let snap = HitRegionSnapshot {
            card_l: 0.0,
            card_t: 0.0,
            card_r: 100.0,
            card_b: 60.0,
            card_radius: 0.0,
            tab: Some((110.0, 0.0, 140.0, 20.0)),
            cat: Some((-20.0, 0.0, -1.0, 40.0)),
            cat_poly: Vec::new(),
            charm: None,
            drag_bar: None,
            close_btn: None,
        };
        set_cand_hit_snapshot(snap);
        assert!(cand_hits_opaque(50.0, 30.0));
        assert!(cand_hits_opaque(125.0, 10.0));
        assert!(!cand_hits_opaque(200.0, 30.0));
        assert!(cand_hit_snapshot().drag_bar.is_none());

        clear_cand_hit_snapshot();
        assert!(!cand_hits_opaque(50.0, 30.0));
    }

    #[test]
    fn word_helpers_and_dip_conversion() {
        assert_eq!(loword_i16(0xFFFF_FFFE), -2);
        assert_eq!(hiword_i16(0x0003_0002), 3);
        assert_eq!(loword_u16(0x0005_0007), 7);
        assert_eq!(hiword_u16(0x0005_0007), 5);
        assert_eq!(px_to_dip(144.0, 144.0), 96.0);
        assert_eq!(px_to_dip(100.0, 0.0), 100.0);
    }
}
