#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod charm_physics;
mod dcomp;
mod editor;
#[allow(dead_code)]
mod frame_geo;
#[allow(dead_code)]
mod ime_engine;
mod server_pipe;
mod spring;
mod theme;
#[allow(dead_code)]
mod tray;
mod tsf_bridge;
#[allow(dead_code)]
mod ui_draw;
mod settings;
mod input_guard;
mod win32_host;
mod app_state;
mod stage_input;
mod tsf_dispatch;
mod renderer;
mod demo_capture;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, COLORREF, HANDLE, HWND};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
    TIMER_ALL_ACCESS,
};
use windows::Win32::UI::Input::Ime::{ImmAssociateContext, HIMC};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MessageBoxW, MsgWaitForMultipleObjects,
    PeekMessageW, SetLayeredWindowAttributes, ShowWindow, TranslateMessage, CW_USEDEFAULT,
    LWA_ALPHA, MB_ICONERROR, MB_OK, MSG, PM_REMOVE, QS_ALLINPUT, SW_SHOW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_OVERLAPPEDWINDOW, WS_POPUP,
};

use app_state::App;
use demo_capture::{run_accent_compare_suite, run_fps_benchmark, run_screenshot_suite};
use renderer::{graphics_recovery_in_backoff, graphics_recovery_should_retry};
use win32_host::{
    enable_per_monitor_dpi_awareness_v2, register_classes, set_taskbar_created_msg, CAND_CLASS,
    STAGE_CLASS, TOAST_CLASS,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CliMode {
    Normal { server: bool, replace: bool },
    Screenshot(PathBuf),
    CompareAccents(PathBuf),
    BenchFps(PathBuf),
}

/// 纯函数命令行解析：离线参数前置严格校验，绝不静默忽略缺失路径或混用模式。
pub(crate) fn parse_cli_args(args: &[String]) -> Result<CliMode, String> {
    const OFFLINE_FLAGS: [&str; 3] = ["--screenshot", "--compare-accents", "--bench-fps"];
    let mut offline: Vec<(&str, PathBuf)> = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if let Some(flag) = OFFLINE_FLAGS.iter().find(|&&f| f == arg.as_str()) {
            let Some(next) = args.get(i + 1) else {
                return Err("离线参数缺少路径".to_string());
            };
            if next.starts_with("--") {
                return Err("离线参数缺少路径".to_string());
            }
            offline.push((*flag, PathBuf::from(next)));
        }
    }
    let server = args.iter().any(|a| a == "--server");
    let replace = args.iter().any(|a| a == "--replace");
    if offline.len() > 1 || (!offline.is_empty() && (server || replace)) {
        return Err("离线参数不可与 --server/--replace 或其他离线模式混用".to_string());
    }
    match offline.pop() {
        Some(("--screenshot", p)) => Ok(CliMode::Screenshot(p)),
        Some(("--compare-accents", p)) => Ok(CliMode::CompareAccents(p)),
        Some(("--bench-fps", p)) => Ok(CliMode::BenchFps(p)),
        Some(_) => unreachable!(),
        None => Ok(CliMode::Normal { server, replace }),
    }
}

/// 固定相位帧推进：快帧严格按计划相位推进，慢帧收敛到实际完成时刻，绝不「画完再额外多睡 1 整拍」或追帧风暴
pub(crate) fn fixed_phase_next(
    scheduled: Instant,
    after: Instant,
    frame_interval: Duration,
) -> Instant {
    let candidate = scheduled + frame_interval;
    if candidate > after {
        candidate
    } else {
        after
    }
}

fn show_startup_error(msg: &str) {
    let text = windows::core::HSTRING::from(msg);
    let title = w!("Starlight IME V5 启动失败");
    unsafe {
        let _ = MessageBoxW(HWND::default(), PCWSTR(text.as_ptr()), title, MB_OK | MB_ICONERROR);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cli = match parse_cli_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    // 离线参数互斥隔离：离线模式绝不启用 TSF 服务/托盘，也绝不触碰正在运行的正式服务
    let mut server_mode = false;
    let mut replace_existing = false;
    let mut screenshot_dir: Option<PathBuf> = None;
    let mut compare_accents_dir: Option<PathBuf> = None;
    let mut bench_fps_out: Option<PathBuf> = None;
    match cli {
        CliMode::Normal { server, replace } => {
            server_mode = server;
            replace_existing = replace;
        }
        CliMode::Screenshot(dir) => screenshot_dir = Some(dir),
        CliMode::CompareAccents(dir) => compare_accents_dir = Some(dir),
        CliMode::BenchFps(out) => bench_fps_out = Some(out),
    }

    enable_per_monitor_dpi_awareness_v2();

    if let Err(e) = register_classes() {
        show_startup_error(&e);
        std::process::exit(1);
    }

    let (stage_hwnd, cand_hwnd, toast_hwnd) = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let stage_hwnd = match CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            STAGE_CLASS,
            w!("星光输入法 — 汽水晴空 · Soda Sky · 原生 Direct2D"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1180,
            740,
            None,
            None,
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                show_startup_error(&format!("创建主舞台窗口失败: {e:?}"));
                std::process::exit(1);
            }
        };

        let _ = ImmAssociateContext(stage_hwnd, HIMC::default());

        let cand_ex = if server_mode {
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP
        } else {
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP
        };
        let cand_owner = if server_mode { HWND::default() } else { stage_hwnd };
        let cand_hwnd = match CreateWindowExW(
            cand_ex,
            CAND_CLASS,
            w!("StarlightCand"),
            WS_POPUP,
            0,
            0,
            520,
            190,
            cand_owner,
            None,
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = DestroyWindow(stage_hwnd);
                show_startup_error(&format!("创建候选窗口失败: {e:?}"));
                std::process::exit(1);
            }
        };
        // P1-3：独立分层浮标窗，WS_EX_LAYERED | WS_EX_TRANSPARENT 保证 100% 内核级跨进程整窗穿透；
        // 叠加 WS_EX_NOREDIRECTIONBITMAP 消除 GDI 重定向黑底位图，并用 SetLayeredWindowAttributes 使分层窗可见。
        let toast_ex = WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW
            | WS_EX_TOPMOST
            | WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_NOREDIRECTIONBITMAP;
        let toast_hwnd = match CreateWindowExW(
            toast_ex,
            TOAST_CLASS,
            w!("StarlightToast"),
            WS_POPUP,
            0,
            0,
            144,
            62,
            None,
            None,
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = DestroyWindow(cand_hwnd);
                let _ = DestroyWindow(stage_hwnd);
                show_startup_error(&format!("创建模式浮标窗口失败: {e:?}"));
                std::process::exit(1);
            }
        };
        let _ = SetLayeredWindowAttributes(toast_hwnd, COLORREF(0), 255, LWA_ALPHA);
        (stage_hwnd, cand_hwnd, toast_hwnd)
    };

    let mut app = match App::new(stage_hwnd, cand_hwnd, toast_hwnd, server_mode, replace_existing) {
        Ok(a) => a,
        Err(e) => {
            unsafe {
                let _ = DestroyWindow(toast_hwnd);
                let _ = DestroyWindow(cand_hwnd);
                let _ = DestroyWindow(stage_hwnd);
            }
            if !server_mode {
                show_startup_error(&e);
            }
            std::process::exit(1);
        }
    };

    if let Some(t) = &app.tray {
        set_taskbar_created_msg(t.taskbar_created_msg());
    }

    if let Some(out) = bench_fps_out {
        let res = run_fps_benchmark(&mut app, out);
        unsafe {
            let _ = DestroyWindow(toast_hwnd);
            let _ = DestroyWindow(cand_hwnd);
            let _ = DestroyWindow(stage_hwnd);
        }
        if let Err(e) = res {
            eprintln!("fps benchmark failed: {e}");
            std::process::exit(2);
        }
        return;
    }

    if !server_mode {
        app.tick_and_render(Some(0.016));
        unsafe {
            let _ = ShowWindow(stage_hwnd, SW_SHOW);
            let _ = SetFocus(stage_hwnd);
        }
    }

    if let Some(dir) = compare_accents_dir {
        let res = run_accent_compare_suite(&mut app, dir);
        unsafe {
            let _ = DestroyWindow(toast_hwnd);
            let _ = DestroyWindow(cand_hwnd);
            let _ = DestroyWindow(stage_hwnd);
        }
        if let Err(e) = res {
            eprintln!("accent compare suite failed: {e}");
            std::process::exit(2);
        }
        return;
    }

    if let Some(dir) = screenshot_dir {
        let res = run_screenshot_suite(&mut app, dir);
        unsafe {
            let _ = DestroyWindow(toast_hwnd);
            let _ = DestroyWindow(cand_hwnd);
            let _ = DestroyWindow(stage_hwnd);
        }
        if let Err(e) = res {
            eprintln!("screenshot suite failed: {e}");
            std::process::exit(2);
        }
        return;
    }

    let frame_timer: Option<HANDLE> = unsafe {
        CreateWaitableTimerExW(
            None,
            PCWSTR::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
        .or_else(|_| CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0))
        .ok()
    };

    unsafe {
        let mut msg = MSG::default();
        let mut next_frame_at = Instant::now();
        while app.running {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    app.running = false;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            app.process_events();
            if !app.running {
                break;
            }

            let now = Instant::now();
            if graphics_recovery_should_retry(
                app.graphics_recovery_pending,
                app.gfx_backoff_until,
                now,
            ) {
                app.retry_pending_graphics_recovery();
            }
            let now = Instant::now();
            let in_backoff = app.graphics_recovery_pending
                || graphics_recovery_in_backoff(app.gfx_backoff_until, now);
            let frame_interval = Duration::from_secs_f64(
                1.0 / app.settings.target_fps.clamp(60, 240) as f64,
            );
            let pending_redraw = app.has_pending_redraw();
            let immediate_redraw = pending_redraw && app.immediate_redraw;
            let due_demo = app.has_due_demo(now);

            // 仅立即低延迟重绘（键盘输入/选词/首次显隐/状态切换/恢复后首帧/到期演示步骤）
            // 可以不等 next_frame_at；普通合并脏标记（滚轮/连续光标微调）严格按帧率节流。
            if !in_backoff && (immediate_redraw || due_demo) {
                let frame_start = now;
                app.tick_and_render(None);
                let after = Instant::now();
                next_frame_at = fixed_phase_next(frame_start, after, frame_interval);
            } else if !in_backoff
                && (app.is_animating() || app.has_throttled_redraw())
                && now >= next_frame_at
            {
                let scheduled = next_frame_at;
                app.tick_and_render(None);
                let after = Instant::now();
                next_frame_at = fixed_phase_next(scheduled, after, frame_interval);
            }
            app.engine.flush_user_dict_if_needed(false);

            let now = Instant::now();
            let in_backoff_now = app.graphics_recovery_pending
                || graphics_recovery_in_backoff(app.gfx_backoff_until, now);
            let animating = !in_backoff_now && app.is_animating();
            let throttled_wait =
                !in_backoff_now && app.has_throttled_redraw() && now < next_frame_at;
            let immediate_pending =
                !in_backoff_now && app.has_pending_redraw() && app.immediate_redraw;
            let wait_ms = app.next_wait_timeout_ms();

            // 进入 MsgWaitForMultipleObjects 前再次检查：若重建退避已到期必须立刻回环重试，
            // 绝不允许带着已过期的退避状态进入长睡眠（防止设备重建超时后 INFINITE 失眠）。
            if graphics_recovery_should_retry(
                app.graphics_recovery_pending,
                app.gfx_backoff_until,
                Instant::now(),
            ) {
                continue;
            }
            if immediate_pending {
                // 恢复成功或错误重试后要求当轮立即进入渲染，绝不等待睡眠
                continue;
            }
            if animating || throttled_wait {
                let rem = next_frame_at.saturating_duration_since(now);
                if !rem.is_zero() {
                    let rem_us = rem.as_micros().max(1) as i64;
                    let deadline_us =
                        if wait_ms == windows::Win32::System::Threading::INFINITE {
                            rem_us
                        } else {
                            rem_us.min(wait_ms as i64 * 1000)
                        };
                    if let Some(timer) = frame_timer {
                        let due_100ns = -(deadline_us.max(1) * 10);
                        if SetWaitableTimer(timer, &due_100ns, 0, None, None, false).is_ok() {
                            let _ =
                                MsgWaitForMultipleObjects(Some(&[timer]), false, wait_ms, QS_ALLINPUT);
                        } else {
                            let timeout =
                                wait_ms.min(((rem_us + 999) / 1000).max(1) as u32);
                            let _ = MsgWaitForMultipleObjects(None, false, timeout, QS_ALLINPUT);
                        }
                    } else {
                        let timeout = wait_ms.min(((rem_us + 999) / 1000).max(1) as u32);
                        let _ = MsgWaitForMultipleObjects(None, false, timeout, QS_ALLINPUT);
                    }
                }
            } else {
                let _ = MsgWaitForMultipleObjects(None, false, wait_ms, QS_ALLINPUT);
            }
        }
        if let Some(timer) = frame_timer {
            let _ = CloseHandle(timer);
        }
        app.engine.flush_user_dict_if_needed(true);
    }
}

#[cfg(test)]
mod tests {
    use super::{fixed_phase_next, parse_cli_args, CliMode};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn cli_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn cli_parser_rejects_missing_paths_and_mixed_offline_modes() {
        // --server --replace --screenshot 缺少路径：直接报错拒绝
        assert_eq!(
            parse_cli_args(&cli_args(&["prog", "--server", "--replace", "--screenshot"])),
            Err("离线参数缺少路径".to_string())
        );
        // 离线标志位于末尾
        assert_eq!(
            parse_cli_args(&cli_args(&["prog", "--screenshot"])),
            Err("离线参数缺少路径".to_string())
        );
        // 下一个参数本身是另一个 -- 标志
        assert_eq!(
            parse_cli_args(&cli_args(&["prog", "--screenshot", "--bench-fps", "out.txt"])),
            Err("离线参数缺少路径".to_string())
        );
        // 离线与 --server / --replace 混用
        assert_eq!(
            parse_cli_args(&cli_args(&["prog", "--screenshot", "dir", "--server"])),
            Err("离线参数不可与 --server/--replace 或其他离线模式混用".to_string())
        );
        assert_eq!(
            parse_cli_args(&cli_args(&["prog", "--replace", "--bench-fps", "out.txt"])),
            Err("离线参数不可与 --server/--replace 或其他离线模式混用".to_string())
        );
        // 多个离线模式混用
        assert_eq!(
            parse_cli_args(&cli_args(&[
                "prog",
                "--screenshot",
                "dir",
                "--compare-accents",
                "dir2"
            ])),
            Err("离线参数不可与 --server/--replace 或其他离线模式混用".to_string())
        );
        // 合法离线参数与正常模式
        assert_eq!(
            parse_cli_args(&cli_args(&["prog", "--screenshot", "dir"])),
            Ok(CliMode::Screenshot(PathBuf::from("dir")))
        );
        assert_eq!(
            parse_cli_args(&cli_args(&["prog", "--server", "--replace"])),
            Ok(CliMode::Normal {
                server: true,
                replace: true
            })
        );
        assert_eq!(
            parse_cli_args(&cli_args(&["prog"])),
            Ok(CliMode::Normal {
                server: false,
                replace: false
            })
        );
    }

    #[test]
    fn fixed_phase_advance_avoids_double_delay_and_catchup_storm() {
        let interval = Duration::from_micros(5556);
        let t = Instant::now();

        // 快帧：按固定相位推进，下一帧严格落在 frame_start + interval，而不是画完后再多睡整拍
        let fast_after = t + Duration::from_micros(1200);
        assert_eq!(fixed_phase_next(t, fast_after, interval), t + interval);

        // 慢帧：下一帧收敛到实际完成时刻，且后续继续按新相位推进，不会累积追赶债务
        let slow_after = t + interval * 3 + Duration::from_micros(400);
        let next = fixed_phase_next(t, slow_after, interval);
        assert_eq!(next, slow_after);
        let next2 = fixed_phase_next(next, next + Duration::from_micros(900), interval);
        assert_eq!(next2, next + interval);

        // 模拟静止刚唤醒时的超时相位，不产生追帧风暴
        let mut scheduled = t;
        let mut now = t;
        for _ in 0..8 {
            now += interval + Duration::from_millis(2);
            scheduled = fixed_phase_next(scheduled, now, interval);
            assert_eq!(scheduled, now);
        }
    }
}
