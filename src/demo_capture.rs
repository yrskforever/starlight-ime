use std::cmp::Ordering;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, POINT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE,
    TIMER_ALL_ACCESS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    QS_ALLINPUT,
};

use crate::app_state::App;
use crate::charm_physics::{BottomAccentStyle, OpticalAccentState};
use crate::dcomp::save_rgba_png;
use crate::theme::{ColorMode, CraftStyle};

pub enum DemoStep {
    TypeCode(char),
    MoveNext,
    Commit,
    TogglePunct,
    SetMode(ColorMode),
}

struct DrawStats {
    avg_ms: f64,
    p95_ms: f64,
}

fn draw_stats(samples: &[f64]) -> DrawStats {
    if samples.is_empty() {
        return DrawStats {
            avg_ms: 0.0,
            p95_ms: 0.0,
        };
    }
    let avg_ms = samples.iter().sum::<f64>() / samples.len() as f64;
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let idx = (((sorted.len() - 1) as f64) * 0.95).round() as usize;
    DrawStats {
        avg_ms,
        p95_ms: sorted[idx.min(sorted.len() - 1)],
    }
}

fn pump_messages() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn wait_until(timer: Option<HANDLE>, deadline: Instant) {
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let rem_us = deadline.saturating_duration_since(now).as_micros().max(1) as i64;
        if let Some(timer) = timer {
            let due_100ns = -(rem_us * 10);
            if unsafe { SetWaitableTimer(timer, &due_100ns, 0, None, None, false) }.is_ok() {
                let _ = unsafe {
                    MsgWaitForMultipleObjects(Some(&[timer]), false, INFINITE, QS_ALLINPUT)
                };
                pump_messages();
            } else {
                std::thread::sleep(Duration::from_micros(rem_us as u64));
            }
        } else {
            std::thread::sleep(Duration::from_micros(rem_us as u64));
        }
    }
}

struct BenchPhase {
    loops: usize,
    rendered_frames: u64,
    failed_frames: u64,
    device_recovered: u64,
    resize_count: u64,
    draw_ms: Vec<f64>,
    draw_cmd_ms: Vec<f64>,
    end_draw_ms: Vec<f64>,
    present_ms: Vec<f64>,
    wall_secs: f64,
}

impl BenchPhase {
    fn fps(&self) -> f64 {
        if self.wall_secs > 0.0 {
            self.rendered_frames as f64 / self.wall_secs
        } else {
            0.0
        }
    }

    fn valid(&self, target_frames: u64) -> bool {
        self.failed_frames == 0
            && self.device_recovered == 0
            && self.rendered_frames >= target_frames
    }
}

fn avg_of(samples: &[f64]) -> f64 {
    if samples.is_empty() {
        0.0
    } else {
        samples.iter().sum::<f64>() / samples.len() as f64
    }
}

fn run_bench_phase<F>(
    app: &mut App,
    timer: Option<HANDLE>,
    frame_interval: Duration,
    frames: usize,
    mut before_frame: F,
) -> BenchPhase
where
    F: FnMut(&mut App, usize),
{
    let mut next_frame_at = Instant::now() + frame_interval;
    let wall_start = Instant::now();
    let mut draw_ms = Vec::with_capacity(frames);
    let mut draw_cmd_ms = Vec::with_capacity(frames);
    let mut end_draw_ms = Vec::with_capacity(frames);
    let mut present_ms = Vec::with_capacity(frames);
    let present_before = app.cand_present_count;
    let fail_before = app.cand_draw_fail_count;
    let recovery_before = app.gfx_recovery_count;
    let resize_before = app.cand_surface.resize_count;
    for i in 0..frames {
        before_frame(app, i);
        wait_until(timer, next_frame_at);
        let scheduled = next_frame_at;
        let t0 = Instant::now();
        let prev_present = app.cand_present_count;
        app.tick_and_render(None);
        let after = Instant::now();
        draw_ms.push((after - t0).as_secs_f64() * 1000.0);
        // 仅当该帧真正完成候选 draw + present 时才计入耗时样本
        if app.cand_present_count > prev_present && app.last_cand_draw_ms > 0.0 {
            draw_cmd_ms.push((app.last_cand_draw_ms - app.last_cand_end_draw_ms).max(0.0));
            end_draw_ms.push(app.last_cand_end_draw_ms);
            present_ms.push(app.last_cand_present_ms);
        }
        next_frame_at = crate::fixed_phase_next(scheduled, after, frame_interval);
    }
    let wall_secs = wall_start.elapsed().as_secs_f64();
    BenchPhase {
        loops: frames,
        rendered_frames: app.cand_present_count.saturating_sub(present_before),
        failed_frames: app.cand_draw_fail_count.saturating_sub(fail_before),
        device_recovered: app.gfx_recovery_count.saturating_sub(recovery_before),
        resize_count: app.cand_surface.resize_count.saturating_sub(resize_before),
        draw_ms,
        draw_cmd_ms,
        end_draw_ms,
        present_ms,
        wall_secs,
    }
}

/// 真机 GPU 帧率基准：真实高精度定时器 + 固定相位 next_frame_at + 真实 tick_and_render(None)
pub fn run_fps_benchmark(app: &mut App, out_path: PathBuf) -> Result<(), String> {
    app.settings.target_fps = 180;
    app.settings.lively_motion = true;
    app.settings.show_cat = true;
    app.show_cat = true;
    app.app_active = true;
    app.set_stage_visible(false);
    app.hide_candidate_window();
    app.cancel_auto_demo();
    app.lang_punct.mode_toast_started = None;
    app.lang_punct.mode_toast_until = None;
    app.lang_punct
        .apply_external_mode(false, false, Instant::now(), false);
    app.code.clear();
    app.refresh_query(true);
    for ch in "taishaole".chars() {
        app.append_composing_char(ch, true);
    }

    let target_fps = app.settings.target_fps.clamp(60, 240) as f64;
    let frame_interval = Duration::from_secs_f64(1.0 / target_fps);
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

    // 预热 20 帧，让首帧着色器/窗口/物理进入稳态
    let _ = run_bench_phase(app, frame_timer, frame_interval, 20, |_, _| {});

    // 场景 1：静止流光 180 帧
    let steady = run_bench_phase(app, frame_timer, frame_interval, 180, |_, _| {});
    let resize_count_delta = steady.resize_count;
    let steady_fps = steady.fps();
    let steady_valid = steady.valid(180);
    let steady_stats = draw_stats(&steady.draw_ms);

    // 场景 2：打字 Morph 连续伸缩 180 帧（每 15 帧真实切换拼音输入长度）
    let morph_codes = ["bi", "biandile", "shijian", "tai", "taishaole", "ni", "women"];
    let morph =
        run_bench_phase(app, frame_timer, frame_interval, 180, |app, i| {
            if i % 15 == 0 {
                let step = i / 15;
                app.code.clear();
                app.code.push_str(morph_codes[step % morph_codes.len()]);
                app.refresh_query(false);
                let dir = if step % 2 == 0 { 1.0 } else { -1.0 };
                app.kick_physics(dir, 0.65);
                app.halo_rim.trigger_ripple();
                app.cand_dirty = true;
            }
        });
    let morph_resize_count = morph.resize_count;
    let morph_fps = morph.fps();
    let morph_valid = morph.valid(180);
    let morph_stats = draw_stats(&morph.draw_ms);

    if let Some(timer) = frame_timer {
        unsafe {
            let _ = CloseHandle(timer);
        }
    }

    let report = format!(
        "Starlight IME 180 FPS Benchmark\n\
         target_fps=180\n\
         frames=180\n\
         surface_px={}x{}\n\
         adapter={}\n\
         \n\
         [steady_halo_180f]\n\
         valid={}\n\
         loops={}\n\
         rendered_frames={}\n\
         failed_frames={}\n\
         device_recovered={}\n\
         wall_secs={:.4}\n\
         fps={:.2}\n\
         avg_draw_cmd_ms={:.3}\n\
         avg_end_draw_ms={:.3}\n\
         avg_present_ms={:.3}\n\
         avg_total_ms={:.3}\n\
         p95_total_ms={:.3}\n\
         resize_count={}\n\
         steady_fps={:.2}\n\
         avg_draw_ms={:.3}\n\
         p95_draw_ms={:.3}\n\
         resize_count_delta={}\n\
         \n\
         [morph_typing_180f]\n\
         valid={}\n\
         loops={}\n\
         rendered_frames={}\n\
         failed_frames={}\n\
         device_recovered={}\n\
         wall_secs={:.4}\n\
         fps={:.2}\n\
         avg_draw_cmd_ms={:.3}\n\
         avg_end_draw_ms={:.3}\n\
         avg_present_ms={:.3}\n\
         avg_total_ms={:.3}\n\
         p95_total_ms={:.3}\n\
         resize_count={}\n\
         morph_fps={:.2}\n\
         morph_avg_draw_ms={:.3}\n\
         morph_p95_draw_ms={:.3}\n\
         morph_resize_count={}\n",
        app.cand_surface.width_px,
        app.cand_surface.height_px,
        app.core.adapter_name,
        steady_valid,
        steady.loops,
        steady.rendered_frames,
        steady.failed_frames,
        steady.device_recovered,
        steady.wall_secs,
        steady_fps,
        avg_of(&steady.draw_cmd_ms),
        avg_of(&steady.end_draw_ms),
        avg_of(&steady.present_ms),
        steady_stats.avg_ms,
        steady_stats.p95_ms,
        resize_count_delta,
        steady_fps,
        steady_stats.avg_ms,
        steady_stats.p95_ms,
        resize_count_delta,
        morph_valid,
        morph.loops,
        morph.rendered_frames,
        morph.failed_frames,
        morph.device_recovered,
        morph.wall_secs,
        morph_fps,
        avg_of(&morph.draw_cmd_ms),
        avg_of(&morph.end_draw_ms),
        avg_of(&morph.present_ms),
        morph_stats.avg_ms,
        morph_stats.p95_ms,
        morph_resize_count,
        morph_fps,
        morph_stats.avg_ms,
        morph_stats.p95_ms,
        morph_resize_count,
    );
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create report dir: {e}"))?;
        }
    }
    std::fs::write(&out_path, report).map_err(|e| format!("write fps report: {e}"))?;
    Ok(())
}

impl App {
    pub fn start_auto_demo(&mut self) {
        self.cancel_auto_demo();
        if self.is_external_tsf_active() || !self.demo_execution_allowed() {
            return;
        }
        let now = Instant::now();
        self.lang_punct.mode_toast_started = None;
        self.lang_punct.mode_toast_until = None;
        self.lang_punct.apply_external_mode(false, false, now, false);
        self.engine.reset_commit_context();
        self.code.clear();
        self.refresh_query(true);
        self.sync_mode_to_tsf();
        self.sync_tray();

        let mut t = now + Duration::from_millis(200);
        for ch in "taishaole".chars() {
            self.demo_queue.push_back((t, DemoStep::TypeCode(ch)));
            t += Duration::from_millis(95);
        }
        self.demo_queue.push_back((t + Duration::from_millis(260), DemoStep::MoveNext));
        self.demo_queue.push_back((t + Duration::from_millis(520), DemoStep::MoveNext));
        self.demo_queue.push_back((t + Duration::from_millis(820), DemoStep::Commit));
        self.demo_queue
            .push_back((t + Duration::from_millis(1450), DemoStep::SetMode(ColorMode::Dark)));
        self.demo_queue
            .push_back((t + Duration::from_millis(1950), DemoStep::TogglePunct));
        self.demo_running = true;
        self.telemetry.status_line =
            "自动演示已启动：汽水晴空打字 → 液态果冻选词 → 切换暮海极光与标点浮标（任意按键取消）"
                .to_string();
        self.stage_dirty = true;
        self.cand_dirty = true;
        self.immediate_redraw = true;
    }

    pub fn capture_composite(&mut self, out_path: &PathBuf) -> Result<(), String> {
        for frame_idx in 0..2 {
            self.stage_dirty = true;
            self.cand_dirty = true;
            if frame_idx == 1 {
                // 目标帧：在 EndDraw 后、Present 前精确抓取当前 BackBuffer 0
                self.stage_surface.capture_next_frame = true;
                self.cand_surface.capture_next_frame = true;
                self.toast_surface.capture_next_frame = true;
                self.stage_surface.last_captured = None;
                self.cand_surface.last_captured = None;
                self.toast_surface.last_captured = None;
                self.stage_surface.last_capture_error = None;
                self.cand_surface.last_capture_error = None;
                self.toast_surface.last_capture_error = None;
            }
            self.tick_and_render(Some(0.016));
        }
        self.stage_surface.capture_next_frame = false;
        self.cand_surface.capture_next_frame = false;
        self.toast_surface.capture_next_frame = false;

        if let Some(err) = self.stage_surface.last_capture_error.as_ref() {
            return Err(format!("capture stage failed: {err}"));
        }
        let (sw, sh, mut base) = self
            .stage_surface
            .take_captured()
            .ok_or_else(|| "capture stage failed: no frame captured".to_string())?;

        let mut origin = POINT { x: 0, y: 0 };
        unsafe {
            let _ = ClientToScreen(self.stage_hwnd, &mut origin);
        }

        if self.cand_visible {
            if let Some(err) = self.cand_surface.last_capture_error.as_ref() {
                return Err(format!("capture candidate failed: {err}"));
            }
            let (cw, ch, cand_rgba) = self
                .cand_surface
                .take_captured()
                .ok_or_else(|| "capture candidate failed: no frame captured".to_string())?;
            let ox = self.cand_screen_x - origin.x;
            let oy = self.cand_screen_y - origin.y;
            alpha_composite(&mut base, sw, sh, &cand_rgba, cw, ch, ox, oy);
        }
        if self.toast_visible {
            if let Some(err) = self.toast_surface.last_capture_error.as_ref() {
                return Err(format!("capture toast failed: {err}"));
            }
            let (tw, th, toast_rgba) = self
                .toast_surface
                .take_captured()
                .ok_or_else(|| "capture toast failed: no frame captured".to_string())?;
            let ox = self.toast_screen_x - origin.x;
            let oy = self.toast_screen_y - origin.y;
            alpha_composite(&mut base, sw, sh, &toast_rgba, tw, th, ox, oy);
        }

        save_rgba_png(out_path, sw, sh, &base)
    }
}

pub fn run_screenshot_suite(app: &mut App, dir: PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(&dir).map_err(|e| format!("create screenshot dir: {e}"))?;
    app.settings.lively_motion = true;
    app.craft = crate::theme::CraftStyle::CrystalAcrylic;

    app.lang_punct.mode_toast_started = None;
    app.lang_punct.mode_toast_until = None;
    app.lang_punct.apply_external_mode(false, false, Instant::now(), false);
    app.mode = ColorMode::Light;
    app.show_cat = true;
    app.hide_candidate_window();
    app.code.clear();
    app.refresh_query(true);
    for ch in "tai'shao'le".chars() {
        app.append_composing_char(ch, true);
    }
    app.kick_physics(1.0, 0.55);
    for _ in 0..10 {
        app.tick_and_render(Some(0.014));
    }
    app.halo_rim.angle = -0.35;
    app.halo_rim.intensity = 0.88;
    app.halo_rim.ripple = None;
    app.capture_composite(&dir.join("01_soda_sky_light_beads.png"))?;

    app.mode = ColorMode::Dark;
    app.hide_candidate_window();
    app.code = "gemini".to_string();
    app.refresh_query(true);
    app.select_index(1);
    for _ in 0..3 {
        app.tick_and_render(Some(0.010));
    }
    app.halo_rim.angle = 0.85;
    app.halo_rim.intensity = 0.92;
    app.halo_rim.ripple = None;
    app.capture_composite(&dir.join("02_twilight_aurora_dark_beads.png"))?;

    app.mode = ColorMode::Light;
    app.show_cat = true;
    app.hide_candidate_window();
    for candidate_code in ["shi", "yi", "ji", "zhi", "qi"] {
        app.code = candidate_code.to_string();
        app.refresh_query(true);
        if app.total_pages() > 1 {
            break;
        }
    }
    app.tick_and_render(Some(0.016));
    if app.total_pages() > 1 {
        app.change_page(1, false);
    }
    for _ in 0..3 {
        app.tick_and_render(Some(0.012));
    }
    app.halo_rim.trigger_ripple();
    app.halo_rim.angle = 1.65;
    app.halo_rim.ripple = Some(0.28);
    app.capture_composite(&dir.join("03_page_turn_bounce.png"))?;

    app.mode = ColorMode::Light;
    app.show_cat = true;
    app.hide_candidate_window();
    app.code.clear();
    app.refresh_query(true);
    app.hide_candidate_window();
    let toast_start = Instant::now() - Duration::from_millis(200);
    app.lang_punct.apply_external_mode(false, false, toast_start, true);
    app.stage_dirty = true;
    app.cand_dirty = true;
    for _ in 0..3 {
        app.tick_and_render(Some(0.016));
    }
    app.halo_rim.angle = -0.60;
    app.halo_rim.intensity = 0.90;
    app.halo_rim.ripple = Some(0.28);
    app.capture_composite(&dir.join("04_mode_toast_cn_light.png"))?;

    app.mode = ColorMode::Dark;
    app.hide_candidate_window();
    let toast_start = Instant::now() - Duration::from_millis(200);
    app.lang_punct.apply_external_mode(true, true, toast_start, true);
    app.stage_dirty = true;
    app.cand_dirty = true;
    for _ in 0..3 {
        app.tick_and_render(Some(0.016));
    }
    app.halo_rim.angle = 2.20;
    app.halo_rim.intensity = 0.95;
    app.halo_rim.ripple = Some(0.28);
    app.capture_composite(&dir.join("05_mode_toast_en_dark.png"))?;

    Ok(())
}

pub fn run_accent_compare_suite(app: &mut App, dir: PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(&dir).map_err(|e| format!("create compare dir: {e}"))?;
    let prev_style = app.bottom_accent_style;
    let styles = [
        (BottomAccentStyle::SpectrumRail, "01_a_rail"),
        (BottomAccentStyle::Off, "02_b_clean_off"),
    ];
    let modes = [(ColorMode::Light, "light"), (ColorMode::Dark, "dark")];

    app.settings.lively_motion = true;
    app.craft = CraftStyle::CrystalAcrylic;
    app.show_cat = true;

    for (style, style_tag) in styles {
        for (mode, mode_tag) in modes {
            app.lang_punct.mode_toast_started = None;
            app.lang_punct.mode_toast_until = None;
            app.lang_punct
                .apply_external_mode(false, false, Instant::now(), false);
            app.bottom_accent_style = style;
            app.mode = mode;
            app.hide_candidate_window();
            app.code = "taishaole".to_string();
            app.selected = 0;
            app.refresh_query(true);
            app.rebuild_cand_layout(true);
            let (lw, lh) = app
                .cand_layout
                .as_ref()
                .map(|l| (l.card_w as f64, l.card_h as f64))
                .unwrap_or((0.0, 0.0));
            app.card_w_spring.snap(lw);
            app.card_h_spring.snap(lh);

            // 先推进几帧让候选卡片和字号稳定，再回到一致的物理激发瞬间
            for _ in 0..4 {
                app.tick_and_render(Some(0.012));
            }
            app.select_index(1);
            let target_nx = app
                .cand_layout
                .as_ref()
                .and_then(|l| {
                    l.item_rects
                        .get(app.selected)
                        .map(|r| ((r.left + r.right) * 0.5 / l.card_w.max(1.0)).clamp(0.06, 0.94))
                })
                .unwrap_or(0.36);

            // 统一构造完全相同的活跃物理帧：光核自第 1 词牵引追向第 2 词 + 饱满拨弦波与行波脉冲
            let mut accent = OpticalAccentState::new();
            accent.set_focus_target(0.16, true);
            accent.set_focus_target(target_nx, false);
            accent.pluck(1.0, 1.0);
            accent.pulse_x = (target_nx + 0.08).clamp(0.06, 0.94);
            app.optical_accent = accent;
            app.halo_rim.angle = if mode == ColorMode::Light { -0.35 } else { 0.85 };
            app.halo_rim.intensity = 0.90;
            app.halo_rim.ripple = None;
            for _ in 0..5 {
                app.tick_and_render(Some(0.014));
            }

            let file_name = format!("cmp_{style_tag}_{mode_tag}.png");
            app.capture_composite(&dir.join(file_name))?;
        }
    }

    app.bottom_accent_style = prev_style;
    app.rebuild_cand_layout(true);
    Ok(())
}

fn alpha_composite(
    dst: &mut [u8],
    dw: u32,
    dh: u32,
    src: &[u8],
    sw: u32,
    sh: u32,
    ox: i32,
    oy: i32,
) {
    for y in 0..sh as i32 {
        let dy = oy + y;
        if dy < 0 || dy >= dh as i32 {
            continue;
        }
        for x in 0..sw as i32 {
            let dx = ox + x;
            if dx < 0 || dx >= dw as i32 {
                continue;
            }
            let si = ((y as u32 * sw + x as u32) * 4) as usize;
            let di = ((dy as u32 * dw + dx as u32) * 4) as usize;
            let sa = src[si + 3] as u32;
            if sa == 0 {
                continue;
            }
            if sa == 255 {
                dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
            } else {
                let inv = 255 - sa;
                dst[di] = ((src[si] as u32 * sa + dst[di] as u32 * inv + 127) / 255) as u8;
                dst[di + 1] = ((src[si + 1] as u32 * sa + dst[di + 1] as u32 * inv + 127) / 255) as u8;
                dst[di + 2] = ((src[si + 2] as u32 * sa + dst[di + 2] as u32 * inv + 127) / 255) as u8;
                dst[di + 3] = (sa + (dst[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
            }
        }
    }
}
