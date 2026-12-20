use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateRectRgn, DeleteObject, GetMonitorInfoW, MonitorFromPoint,
    SetWindowRgn, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, SetWindowPos, ShowWindow, HWND_TOPMOST, HWND_TOP, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE,
};

use crate::app_state::{toast_canvas_px_for_dpi, App};
use crate::dcomp::{
    is_device_lost_error, is_recreate_target_error, DCompSurface, GpuCore, GpuSprites,
};
use crate::demo_capture::DemoStep;
use crate::frame_geo::FrameGeoCache;
use crate::ui_draw::{
    cand_top_margin, draw_candidate_window, draw_mode_toast, draw_stage_window, Fonts, CAND_PAD_B,
    CAND_PAD_L, CAND_PAD_R, TOAST_H_DIP, TOAST_W_DIP,
};
use crate::win32_host::{
    clear_cand_hit_snapshot, current_memory_mib, set_cand_hit_snapshot,
};

const FIXED_CAND_SURFACE_W_DIP: f32 = 668.0;
const FIXED_CAND_SURFACE_H_DIP: f32 = 192.0;

fn fixed_cand_canvas_dip(total_w_dip: f32, total_h_dip: f32) -> (f32, f32) {
    (
        FIXED_CAND_SURFACE_W_DIP.max(total_w_dip),
        FIXED_CAND_SURFACE_H_DIP.max(total_h_dip),
    )
}

pub(crate) fn graphics_recovery_backoff_ms(fail_count: u8) -> u64 {
    let shift = fail_count.saturating_sub(1).min(4) as u32;
    (500u64.saturating_mul(1u64 << shift)).min(5000)
}

pub(crate) fn graphics_recovery_in_backoff(backoff_until: Option<Instant>, now: Instant) -> bool {
    backoff_until.is_some_and(|t| now < t)
}

pub(crate) fn graphics_recovery_should_retry(
    pending: bool,
    backoff_until: Option<Instant>,
    now: Instant,
) -> bool {
    pending && !graphics_recovery_in_backoff(backoff_until, now)
}

pub(crate) fn graphics_recovery_success_flags(stage_visible: bool) -> (bool, bool, bool) {
    (stage_visible, true, true)
}

fn cand_visible_region_dims(
    total_w_dip: f32,
    total_h_dip: f32,
    dpi: f32,
    max_w_px: u32,
    max_h_px: u32,
) -> (u32, u32) {
    let scale = (dpi / 96.0).max(1.0);
    let w = (total_w_dip * scale).ceil().max(1.0) as u32;
    let h = (total_h_dip * scale).ceil().max(1.0) as u32;
    (w.min(max_w_px.max(1)), h.min(max_h_px.max(1)))
}

pub(crate) fn should_update_cand_region(
    last_applied: Option<(u32, u32)>,
    last_target: Option<(u32, u32)>,
    next: (u32, u32),
    target: (u32, u32),
) -> bool {
    let Some(prev) = last_applied else {
        return true;
    };
    if prev == next {
        return false;
    }
    if last_target != Some(target) {
        return true;
    }
    if next == target {
        return true;
    }
    prev.0.abs_diff(next.0) >= 4 || prev.1.abs_diff(next.1) >= 4
}

fn apply_window_region(hwnd: HWND, width_px: u32, height_px: u32) -> bool {
    let w = width_px.max(1) as i32;
    let h = height_px.max(1) as i32;
    unsafe {
        let rgn = CreateRectRgn(0, 0, w, h);
        if rgn.is_invalid() {
            return false;
        }
        if SetWindowRgn(hwnd, rgn, true) == 0 {
            let _ = DeleteObject(rgn);
            false
        } else {
            // SetWindowRgn 成功后由系统接管 HRGN 所有权，绝不能再次 DeleteObject
            true
        }
    }
}

/// 按目标屏幕锚点取所在显示器的物理 DPI（回退 GetDpiForWindow），避免隐藏旧窗口 DPI 误判导致 DWM 拉伸发糊
fn target_dpi_at(x: i32, y: i32, fallback_hwnd: HWND) -> f32 {
    let mon = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    if unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok()
        && dpi_x >= 96
    {
        dpi_x as f32
    } else {
        unsafe { GetDpiForWindow(fallback_hwnd).max(96) as f32 }
    }
}

impl App {
    pub fn try_recover_graphics(&mut self, err: &windows::core::Error) -> bool {
        if !(is_recreate_target_error(err) || is_device_lost_error(err)) {
            return false;
        }
        self.attempt_graphics_recovery(Instant::now())
    }

    pub fn retry_pending_graphics_recovery(&mut self) -> bool {
        if !self.graphics_recovery_pending {
            return false;
        }
        let now = Instant::now();
        if graphics_recovery_in_backoff(self.gfx_backoff_until, now) {
            return false;
        }
        self.attempt_graphics_recovery(now)
    }

    fn attempt_graphics_recovery(&mut self, now: Instant) -> bool {
        if graphics_recovery_in_backoff(self.gfx_backoff_until, now) {
            return false;
        }
        self.graphics_recovery_pending = true;
        unsafe {
            let _ = ShowWindow(self.cand_hwnd, SW_HIDE);
            let _ = ShowWindow(self.toast_hwnd, SW_HIDE);
        }
        self.cand_visible = false;
        self.toast_visible = false;
        self.cand_last_rgn = None;
        self.cand_last_rgn_target = None;
        self.toast_last_geom = (0, 0, 0, 0);
        clear_cand_hit_snapshot();

        // P1-12：同一 HWND 的 topmost 合成层只能绑定一个 IDCompositionTarget，
        // 必须在重建前彻底解绑并销毁旧的 target/visual，否则 CreateTargetForHwnd 必失败。
        self.stage_surface.release_dcomp_binding();
        self.cand_surface.release_dcomp_binding();
        self.toast_surface.release_dcomp_binding();

        let stage_dpi = unsafe { GetDpiForWindow(self.stage_hwnd).max(96) as f32 };
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.stage_hwnd, &mut rc);
        }
        let sw_px = (rc.right - rc.left).max(1) as u32;
        let sh_px = (rc.bottom - rc.top).max(1) as u32;
        let cand_dpi = target_dpi_at(self.cand_screen_x, self.cand_screen_y, self.cand_hwnd);
        let cw_px = self.cand_surface.width_px.max(64);
        let ch_px = self.cand_surface.height_px.max(64);
        let toast_dpi = target_dpi_at(self.toast_screen_x, self.toast_screen_y, self.toast_hwnd);
        let (tw_px, th_px) = toast_canvas_px_for_dpi(toast_dpi);

        let rebuilt = (|| -> windows::core::Result<_> {
            let new_core = GpuCore::new()?;
            let new_fonts = Fonts::new(&new_core)?;
            let new_stage = DCompSurface::new(&new_core, self.stage_hwnd, sw_px, sh_px, stage_dpi)?;
            let new_cand = DCompSurface::new(&new_core, self.cand_hwnd, cw_px, ch_px, cand_dpi)?;
            let new_cand_sprites = GpuSprites::upload(&new_cand.ctx, &self.assets)?;
            let new_toast = DCompSurface::new(&new_core, self.toast_hwnd, tw_px, th_px, toast_dpi)?;
            Ok((
                new_core,
                new_fonts,
                new_stage,
                new_cand,
                new_cand_sprites,
                new_toast,
            ))
        })();

        match rebuilt {
            Ok((new_core, new_fonts, new_stage, new_cand, new_cand_sprites, new_toast)) => {
                self.core = new_core;
                self.fonts = new_fonts;
                self.stage_surface = new_stage;
                self.stage_bg_cache.invalidate();
                self.cand_surface = new_cand;
                self.cand_sprites = new_cand_sprites;
                self.cand_geo_cache = FrameGeoCache::new();
                self.cand_last_geom = (0, 0, 0, 0);
                self.cand_last_rgn = None;
                self.cand_last_rgn_target = None;
                self.toast_surface = new_toast;
                self.toast_last_geom = (0, 0, 0, 0);
                self.toast_visible = false;
                self.cand_visible = false;
                self.recompute_page_ranges();
                self.rebuild_cand_layout(false);
                let (stage_dirty, cand_dirty, toast_dirty) =
                    graphics_recovery_success_flags(self.stage_visible);
                self.stage_dirty = stage_dirty;
                self.cand_dirty = cand_dirty;
                self.toast_dirty = toast_dirty;
                self.immediate_redraw = true;
                self.animating = true;
                self.graphics_recovery_pending = false;
                self.gfx_fail_count = 0;
                self.gfx_backoff_until = None;
                self.gfx_recovery_count = self.gfx_recovery_count.saturating_add(1);
                self.telemetry.status_line = "图形设备已热重建恢复 ✓".to_string();
                true
            }
            Err(_) => {
                self.gfx_fail_count = self.gfx_fail_count.saturating_add(1);
                let backoff_ms = graphics_recovery_backoff_ms(self.gfx_fail_count);
                self.gfx_backoff_until =
                    Some(Instant::now() + Duration::from_millis(backoff_ms));
                self.graphics_recovery_pending = true;
                self.telemetry.status_line =
                    format!("图形设备重建失败，{backoff_ms}ms 后自动重试恢复");
                false
            }
        }
    }

    fn render_mode_toast(&mut self, alpha: f32, pop_scale: f32) -> bool {
        // 独立分层浮标小画布固定为 (TOAST_W + 28) × (TOAST_H + 28) DIP，
        // 四周各 14 DIP 透明留白，容纳外层 Glow (10px) 与 Prism Ripple (11 DIP) 不被硬切。
        const TOAST_CANVAS_PAD_DIP: f32 = 14.0;
        let pad_dip = TOAST_CANVAS_PAD_DIP;

        let mut anchor_left = 0_i32;
        let mut anchor_top = 0_i32;
        let mut anchor_bottom = 0_i32;
        let mut have_anchor = false;
        if self.is_external_tsf_active() {
            if let Some(rc) = self.tsf.as_ref().and_then(|t| t.caret_rect) {
                anchor_left = rc.left;
                anchor_top = rc.top;
                anchor_bottom = rc.bottom;
            } else {
                let (left, top, bottom) = self.external_tsf_fallback_anchor();
                anchor_left = left;
                anchor_top = top;
                anchor_bottom = bottom;
            }
            have_anchor = true;
        }
        if !have_anchor {
            let stage_dpi = unsafe { GetDpiForWindow(self.stage_hwnd).max(96) as f32 };
            let stage_scale = stage_dpi / 96.0;
            let mut pt = POINT {
                x: (self.caret_client.0 * stage_scale).round() as i32,
                y: (self.caret_client.1 * stage_scale).round() as i32,
            };
            unsafe {
                let _ = ClientToScreen(self.stage_hwnd, &mut pt);
            }
            anchor_left = pt.x;
            anchor_top = pt.y;
            anchor_bottom = pt.y + (18.0 * stage_scale).round() as i32;
        }

        let mon = unsafe {
            MonitorFromPoint(
                POINT {
                    x: anchor_left,
                    y: anchor_bottom,
                },
                MONITOR_DEFAULTTONEAREST,
            )
        };
        let dpi = {
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            if unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok()
                && dpi_x >= 96
            {
                dpi_x as f32
            } else {
                unsafe { GetDpiForWindow(self.cand_hwnd).max(96) as f32 }
            }
        };
        let scale = dpi / 96.0;
        let (px_w, px_h) = toast_canvas_px_for_dpi(dpi);
        let toast_box_w_px = px_w as i32;
        let toast_box_h_px = px_h as i32;
        let pad_px = (pad_dip * scale).round() as i32;
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if unsafe { GetMonitorInfoW(mon, &mut mi).as_bool() } {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        let gap = (10.0 * scale).round() as i32;
        let mut x = anchor_left - pad_px;
        let mut y = anchor_bottom + gap - pad_px;
        if y + toast_box_h_px - pad_px > work.bottom {
            y = anchor_top - gap - toast_box_h_px + pad_px;
        }
        x = x.clamp(work.left, (work.right - toast_box_w_px).max(work.left));
        y = y.clamp(work.top, (work.bottom - toast_box_h_px).max(work.top));
        self.toast_screen_x = x;
        self.toast_screen_y = y;

        let theme = self.theme();
        let english = self.lang_punct.english_mode;
        let en_punct = self.lang_punct.en_punct_mode;
        let res = self
            .toast_surface
            .resize(&self.core, px_w, px_h, dpi)
            .and_then(|()| self.toast_surface.ensure_bound())
            .and_then(|()| {
                draw_mode_toast(
                    &self.toast_surface.ctx,
                    &self.toast_surface.brush,
                    &self.fonts,
                    &theme,
                    pad_dip + TOAST_W_DIP * 0.5,
                    pad_dip + TOAST_H_DIP * 0.5,
                    self.toast_surface.dpi_scale(),
                    english,
                    en_punct,
                    alpha,
                    pop_scale,
                    &self.halo_rim,
                    Some(&mut self.cand_geo_cache),
                )
            })
            .and_then(|()| self.toast_surface.present(&self.core, 0));
        match res {
            Ok(()) => {
                let geom = (self.toast_screen_x, self.toast_screen_y, px_w, px_h);
                if geom != self.toast_last_geom || !self.toast_visible || self.cand_visible {
                    let pos_ok = unsafe {
                        SetWindowPos(
                            self.toast_hwnd,
                            HWND_TOPMOST,
                            geom.0,
                            geom.1,
                            geom.2 as i32,
                            geom.3 as i32,
                            SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        )
                        .is_ok()
                    };
                    if pos_ok {
                        if self.cand_visible {
                            unsafe {
                                let _ = ShowWindow(self.cand_hwnd, SW_HIDE);
                            }
                        }
                        if !self.toast_visible {
                            unsafe {
                                let _ = ShowWindow(self.toast_hwnd, SW_SHOWNOACTIVATE);
                            }
                        }
                        self.toast_visible = true;
                        self.cand_visible = false;
                        self.toast_last_geom = geom;
                    }
                } else {
                    self.toast_visible = true;
                    self.cand_visible = false;
                }
                clear_cand_hit_snapshot();
                true
            }
            Err(e) => {
                let recovered = self.try_recover_graphics(&e);
                if recovered {
                    self.immediate_redraw = true;
                } else if !self.graphics_recovery_pending {
                    self.immediate_redraw = false;
                }
                false
            }
        }
    }

    pub fn tick_and_render(&mut self, force_dt: Option<f64>) -> bool {
        let now = Instant::now();
        let dt = force_dt.unwrap_or_else(|| (now - self.last_frame).as_secs_f64().clamp(0.001, 0.05));
        self.last_frame = now;

        if self.graphics_recovery_pending {
            if !graphics_recovery_should_retry(
                self.graphics_recovery_pending,
                self.gfx_backoff_until,
                now,
            ) || !self.retry_pending_graphics_recovery()
            {
                self.animating = false;
                return false;
            }
        }

        while let Some((due, _)) = self.demo_queue.front() {
            if now >= *due {
                let (_, step) = self.demo_queue.pop_front().unwrap();
                match step {
                    DemoStep::TypeCode(c) => self.append_composing_char(c, false),
                    DemoStep::MoveNext => self.select_index(self.selected + 1),
                    DemoStep::Commit => self.commit_candidate(self.selected),
                    DemoStep::TogglePunct => self.toggle_punct_by_ctrl_dot(),
                    DemoStep::SetMode(m) => {
                        self.mode = m;
                        self.stage_dirty = true;
                        self.cand_dirty = true;
                    }
                }
            } else {
                break;
            }
        }

        if let Some((_, until, _)) = self.transient_expr {
            if now >= until {
                self.transient_expr = None;
                self.cand_dirty = true;
            }
        }

        let tsf_active = self.is_external_tsf_active();
        if !tsf_active && (self.stage_minimized || !self.app_active) {
            if self.toast_visible || self.cand_visible {
                self.hide_candidate_window();
            } else {
                self.cand_dirty = false;
                self.toast_dirty = false;
            }
            self.animating = false;
            self.immediate_redraw = false;
            return false;
        }
        if self.gfx_backoff_until.map_or(false, |t| now < t) {
            self.animating = false;
            return false;
        }

        let lively = self.settings.lively_motion;
        let slider_moving = if lively {
            self.slider_x.step_bouncy(dt, 0.76) | self.slider_w.step_bouncy(dt, 0.76)
        } else {
            self.slider_x.step(dt) | self.slider_w.step(dt)
        };
        let morph_moving = if lively {
            self.card_w_spring.step_bouncy(dt, 0.76)
                | self.card_h_spring.step_bouncy(dt, 0.76)
        } else {
            self.card_w_spring.step(dt) | self.card_h_spring.step(dt)
        };
        let mut cat_moving = if lively {
            self.cat_bounce.step_bouncy(dt, 0.76)
        } else {
            self.cat_bounce.step(dt)
        };
        let clamped = self.cat_bounce.pos.clamp(-3.6, 3.6);
        if (clamped - self.cat_bounce.pos).abs() > 1e-9 {
            self.cat_bounce.pos = clamped;
            if self.cat_bounce.vel.signum() == clamped.signum() {
                self.cat_bounce.vel = 0.0;
            }
            cat_moving = true;
        }
        let charm_moving = self.charm.step(dt);
        let accent_moving = self.optical_accent.step(dt);

        let toast_vis = self.lang_punct.toast_visual(now);
        let toast_active_empty = self.code.is_empty()
            && toast_vis.is_some()
            && !self.stage_in_sizemove
            && (self.app_active || tsf_active);
        let cand_should_be_visible = (self.app_active || tsf_active)
            && !self.stage_in_sizemove
            && !self.code.is_empty();
        // 方案 B：候选窗或模式浮标可见时持续慢转流光；均隐藏且无涟漪时返回 false，立即恢复 0% 空闲 CPU 深度睡眠
        // P2-09：用户关闭活跃动效（lively_motion=false）时停用连续光环旋转，
        // 仅在存在涟漪时跑完短暂涟漪（step 内部处理）后立刻返回 false 进入休眠。
        let halo_visible = lively && (cand_should_be_visible || toast_active_empty);
        let halo_moving = self.halo_rim.step(dt, halo_visible);
        let cand_fx_visible = cand_should_be_visible;
        let toast_fx_visible = toast_active_empty && !cand_should_be_visible;
        let animating = animation_wake_active(
            cand_fx_visible,
            toast_fx_visible,
            self.stage_visible,
            self.demo_running,
            slider_moving,
            morph_moving,
            cat_moving,
            charm_moving,
            accent_moving,
            halo_moving,
            toast_active_empty,
        );
        self.animating = animating;

        if animating {
            self.telemetry.is_idle = false;
            self.telemetry.fps = (1.0 / dt).min(360.0);
        } else if !self.telemetry.is_idle {
            self.telemetry.is_idle = true;
            self.telemetry.fps = 0.0;
            self.telemetry.mem_mib = current_memory_mib();
            if self.stage_visible && !self.stage_minimized {
                self.stage_dirty = true;
            }
            if self.cand_visible || self.toast_visible {
                self.cand_dirty = true;
            }
        }

        let draw_start = Instant::now();
        let theme = self.theme();

        if self.stage_dirty && self.can_render_stage() {
            let stage_res = self.stage_surface.ensure_bound().and_then(|()| {
                let scale = self.stage_surface.dpi_scale();
                let res = draw_stage_window(
                    &self.stage_surface.ctx,
                    &self.core,
                    &self.stage_surface.brush,
                    &mut self.stage_bg_cache,
                    &self.fonts,
                    &theme,
                    scale,
                    self.stage_w,
                    self.stage_h,
                    &self.doc,
                    &self.code,
                    self.lang_punct.english_mode,
                    self.show_cat,
                    &self.telemetry,
                    self.lang_punct.en_punct_mode,
                )?;
                self.stage_surface.present(&self.core, 0)?;
                Ok(res)
            });
            match stage_res {
                Ok(res) => {
                    self.stage_hits = res.hits;
                    self.caret_client = res.caret_anchor;
                    self.editor_origin = res.editor_origin;
                    self.editor_rect = res.editor_rect;
                    self.editor_layout = res.editor_layout;
                    self.doc.scroll_y = res.scroll_y;
                    self.doc.follow_caret = false;
                    self.editor_max_scroll = res.max_scroll_y;
                    self.sync_candidate_anchor();
                    self.stage_dirty = false;
                    self.gfx_fail_count = 0;
                    self.gfx_backoff_until = None;
                }
                Err(e) => {
                    if !self.try_recover_graphics(&e) {
                        self.stage_dirty = false;
                    }
                    return false;
                }
            }
        }

        if cand_should_be_visible {
            if self.cand_dirty || animating {
                if let Some(layout) = self.cand_layout.clone() {
                    let dpi = target_dpi_at(self.cand_screen_x, self.cand_screen_y, self.cand_hwnd);
                    let top_m = cand_top_margin(layout.show_cat);
                    let morph_w = self.card_w_spring.pos as f32;
                    let morph_h = self.card_h_spring.pos as f32;
                    let surface_card_w = layout.card_w.max(morph_w);
                    let surface_card_h = layout.card_h.max(morph_h);
                    let total_w_dip = surface_card_w + CAND_PAD_L + CAND_PAD_R;
                    let total_h_dip = surface_card_h + 8.0 + top_m + CAND_PAD_B;
                    let (surf_w_dip, surf_h_dip) =
                        fixed_cand_canvas_dip(total_w_dip, total_h_dip);
                    let px_w = (surf_w_dip * dpi / 96.0).ceil() as u32;
                    let px_h = (surf_h_dip * dpi / 96.0).ceil() as u32;
                    let visible_rgn = cand_visible_region_dims(
                        total_w_dip,
                        total_h_dip,
                        dpi,
                        px_w,
                        px_h,
                    );
                    let target_rgn = cand_visible_region_dims(
                        layout.card_w + CAND_PAD_L + CAND_PAD_R,
                        layout.card_h + 8.0 + top_m + CAND_PAD_B,
                        dpi,
                        px_w,
                        px_h,
                    );

                    let page_txt = self.page_badge();
                    let (p_start, p_end) =
                        self.page_ranges.get(self.page).copied().unwrap_or((0, 0));
                    let page_items = if p_start < p_end && p_end <= self.candidates.len() {
                        &self.candidates[p_start..p_end]
                    } else {
                        &[]
                    };
                    let expr = self.current_expr();
                    let cat_bounce_y = self.cat_bounce_y();
                    let cand_res = self
                        .cand_surface
                        .resize(&self.core, px_w, px_h, dpi)
                        .and_then(|()| self.cand_surface.ensure_bound())
                        .and_then(|()| {
                            let (hit_reg, draw_ms, end_draw_ms) = draw_candidate_window(
                                &self.cand_surface.ctx,
                                &self.core,
                                &self.cand_surface.brush,
                                &mut self.cand_geo_cache,
                                &self.fonts,
                                &self.cand_sprites,
                                &self.assets.cat_diecut_norm,
                                self.assets.cat_hair_tint,
                                &theme,
                                &layout,
                                &self.optical_accent,
                                self.bottom_accent_style,
                                &self.charm,
                                self.cand_surface.dpi_scale(),
                                &self.display_code,
                                &page_txt,
                                page_items,
                                self.slider_x.pos as f32,
                                self.slider_w.pos as f32,
                                self.slider_x.vel as f32,
                                morph_w,
                                morph_h,
                                expr,
                                self.lang_punct.english_mode,
                                self.lang_punct.en_punct_mode,
                                cat_bounce_y,
                                &self.halo_rim,
                            )?;
                            self.last_cand_draw_ms = draw_ms;
                            self.last_cand_end_draw_ms = end_draw_ms;
                            let present_start = Instant::now();
                            self.cand_surface.present(&self.core, 0)?;
                            self.last_cand_present_ms =
                                present_start.elapsed().as_secs_f64() * 1000.0;
                            Ok(hit_reg)
                        });
                    match cand_res {
                        Ok(hit_reg) => {
                            self.committed_layout = Some(layout);
                            set_cand_hit_snapshot(hit_reg);
                            let geom = (self.cand_screen_x, self.cand_screen_y, px_w, px_h);
                            if geom != self.cand_last_geom
                                || !self.cand_visible
                                || self.toast_visible
                            {
                                let z_order = if self.server_mode { HWND_TOPMOST } else { HWND_TOP };
                                let pos_ok = unsafe {
                                    SetWindowPos(
                                        self.cand_hwnd,
                                        z_order,
                                        geom.0,
                                        geom.1,
                                        geom.2 as i32,
                                        geom.3 as i32,
                                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                                    )
                                    .is_ok()
                                };
                                if pos_ok {
                                    if self.toast_visible {
                                        unsafe {
                                            let _ = ShowWindow(self.toast_hwnd, SW_HIDE);
                                        }
                                    }
                                    if !self.cand_visible {
                                        unsafe {
                                            let _ = ShowWindow(self.cand_hwnd, SW_SHOWNOACTIVATE);
                                        }
                                    }
                                    self.cand_visible = true;
                                    self.toast_visible = false;
                                    self.cand_last_geom = geom;
                                }
                            } else {
                                self.cand_visible = true;
                                self.toast_visible = false;
                            }
                            self.cand_present_count = self.cand_present_count.saturating_add(1);
                            if should_update_cand_region(
                                self.cand_last_rgn,
                                self.cand_last_rgn_target,
                                visible_rgn,
                                target_rgn,
                            ) && apply_window_region(
                                self.cand_hwnd,
                                visible_rgn.0,
                                visible_rgn.1,
                            ) {
                                self.cand_last_rgn = Some(visible_rgn);
                                self.cand_last_rgn_target = Some(target_rgn);
                            }
                            self.cand_dirty = false;
                            self.toast_dirty = false;
                            self.immediate_redraw = false;
                            self.gfx_fail_count = 0;
                        }
                        Err(e) => {
                            self.cand_draw_fail_count =
                                self.cand_draw_fail_count.saturating_add(1);
                            if !self.try_recover_graphics(&e) {
                                self.cand_dirty = false;
                            }
                            self.animating = false;
                            return false;
                        }
                    }
                }
            }
        } else if toast_active_empty {
            if let Some((alpha, pop_scale, _, _)) = toast_vis {
                if !self.render_mode_toast(alpha, pop_scale) {
                    return false;
                }
                self.cand_dirty = false;
                self.toast_dirty = false;
                self.immediate_redraw = false;
            }
        } else if self.cand_dirty || self.toast_dirty || self.cand_visible || self.toast_visible {
            self.hide_candidate_window();
            self.cand_dirty = false;
            self.toast_dirty = false;
            self.immediate_redraw = false;
        }

        self.engine.flush_user_dict_if_needed(false);

        let elapsed_ms = draw_start.elapsed().as_secs_f64() * 1000.0;
        if elapsed_ms > 0.01 {
            self.telemetry.frame_ms = elapsed_ms;
        }
        self.immediate_redraw = false;
        animating
    }
}

/// 判断是否存在需要高频帧循环驱动的活跃动画：
/// - 候选窗相关动效仅在候选窗可见时计入；
/// - 浮标可见时仅计入浮标淡入淡出与 halo 流光；
/// - 全部窗口隐藏且非自动演示时一律返回 false，彻底停止 180 FPS 空转唤醒。
pub(crate) fn animation_wake_active(
    cand_visible: bool,
    toast_visible: bool,
    stage_visible: bool,
    demo_running: bool,
    slider_moving: bool,
    morph_moving: bool,
    cat_moving: bool,
    charm_moving: bool,
    accent_moving: bool,
    halo_moving: bool,
    toast_active_empty: bool,
) -> bool {
    if !cand_visible && !toast_visible && !stage_visible && !demo_running {
        return false;
    }
    let cand_motion = cand_visible
        && (slider_moving
            || morph_moving
            || cat_moving
            || charm_moving
            || accent_moving);
    let halo_motion = halo_moving && (cand_visible || toast_visible);
    let toast_motion = toast_active_empty && (cand_visible || toast_visible);
    cand_motion || halo_motion || toast_motion
}

#[cfg(test)]
mod tests {
    use super::{
        animation_wake_active, cand_visible_region_dims, fixed_cand_canvas_dip,
        graphics_recovery_backoff_ms, graphics_recovery_in_backoff,
        graphics_recovery_should_retry, graphics_recovery_success_flags,
        should_update_cand_region, FIXED_CAND_SURFACE_H_DIP,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn graphics_recovery_backoff_blocks_draw_then_retries_and_restores_dirty() {
        let t0 = Instant::now();
        let mut pending = true;
        let mut backoff_until = Some(t0 + Duration::from_millis(graphics_recovery_backoff_ms(1)));
        assert_eq!(graphics_recovery_backoff_ms(1), 500);
        assert_eq!(graphics_recovery_backoff_ms(2), 1000);
        assert_eq!(graphics_recovery_backoff_ms(3), 2000);
        assert_eq!(graphics_recovery_backoff_ms(4), 4000);
        assert_eq!(graphics_recovery_backoff_ms(5), 5000);
        assert_eq!(graphics_recovery_backoff_ms(200), 5000);

        // 退避期间：pending 存在，禁止任何正常绘制路径，也不得提前重试
        let mid = t0 + Duration::from_millis(250);
        assert!(pending);
        assert!(graphics_recovery_in_backoff(backoff_until, mid));
        assert!(!graphics_recovery_should_retry(pending, backoff_until, mid));

        // 退避到期：允许主动重试，但重试成功前仍不得正常绘制
        let due = t0 + Duration::from_millis(500);
        assert!(!graphics_recovery_in_backoff(backoff_until, due));
        assert!(graphics_recovery_should_retry(pending, backoff_until, due));
        assert!(pending);

        // 重试成功后：清除 pending/退避并恢复完整重绘脏标记
        backoff_until = None;
        pending = false;
        let (stage_dirty, cand_dirty, toast_dirty) = graphics_recovery_success_flags(true);
        assert!(!pending);
        assert!(backoff_until.is_none());
        assert!(stage_dirty && cand_dirty && toast_dirty);
        let (stage_dirty_hidden, cand_dirty_hidden, toast_dirty_hidden) =
            graphics_recovery_success_flags(false);
        assert!(!stage_dirty_hidden && cand_dirty_hidden && toast_dirty_hidden);
    }

    #[test]
    fn fixed_canvas_height_covers_cat_and_spectrum_rail_without_resize() {
        // 猫猫 + 光轨最大需求 68+8+66+44 = 186 DIP，固定画布提到 192 DIP 消除 ResizeBuffers
        assert_eq!(FIXED_CAND_SURFACE_H_DIP, 192.0);
        let (w, h) = fixed_cand_canvas_dip(668.0, 186.0);
        assert_eq!((w, h), (668.0, 192.0));
        let (w2, h2) = fixed_cand_canvas_dip(700.0, 200.0);
        assert_eq!((w2, h2), (700.0, 200.0));
    }

    #[test]
    fn cand_window_region_steps_by_4px_and_snaps_to_target() {
        // 首次必须应用
        assert!(should_update_cand_region(None, None, (300, 120), (300, 120)));
        // 尺寸相同不重复应用
        assert!(!should_update_cand_region(
            Some((300, 120)),
            Some((300, 120)),
            (300, 120),
            (300, 120)
        ));
        // Morph 期间小于 4px 步进先合并
        assert!(!should_update_cand_region(
            Some((300, 120)),
            Some((360, 120)),
            (302, 120),
            (360, 120)
        ));
        // >= 4px 步进立即更新
        assert!(should_update_cand_region(
            Some((300, 120)),
            Some((360, 120)),
            (304, 120),
            (360, 120)
        ));
        // 到达目标即使 <4px 也精确贴合
        assert!(should_update_cand_region(
            Some((300, 120)),
            Some((302, 120)),
            (302, 120),
            (302, 120)
        ));
        // 目标变化立即更新
        assert!(should_update_cand_region(
            Some((300, 120)),
            Some((300, 120)),
            (301, 120),
            (360, 120)
        ));

        let d = cand_visible_region_dims(320.0, 100.0, 144.0, 1002, 288);
        assert_eq!(d, (480, 150));
    }

    #[test]
    fn test_hidden_candidates_after_commit_stop_animation_wakeup() {
        // 选词上屏后挂件/底轨/涟漪仍在物理惯性中，但候选窗与浮标已隐藏且主舞台未显示：
        // 动画唤醒判定必须为 false（不再请求 180 FPS 定时器唤醒）。
        assert!(!animation_wake_active(
            false, false, false, false, true, true, true, true, true, true, false,
        ));
    }

    #[test]
    fn test_animation_wake_visibility_gating() {
        // 候选窗可见：候选窗物理动效驱动
        assert!(animation_wake_active(
            true, false, false, false, true, false, false, false, false, false, false,
        ));
        // 仅浮标可见：隐藏候选窗的弹簧残留不得驱动高频，仅 halo / toast 计入
        assert!(!animation_wake_active(
            false, true, false, false, true, true, true, true, true, false, false,
        ));
        assert!(animation_wake_active(
            false, true, false, false, false, false, false, false, false, true, false,
        ));
        assert!(animation_wake_active(
            false, true, false, false, false, false, false, false, false, false, true,
        ));
    }
}
