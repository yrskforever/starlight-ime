use std::collections::VecDeque;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowRect,
    SetForegroundWindow, ShowWindow, SW_HIDE, SW_SHOW,
};

use starlight_protocol::EditOp;

use crate::assets::{Expression, SpriteAssets};
use crate::charm_physics::{BottomAccentStyle, HaloRimState, OpticalAccentState, PendulumCharm};
use crate::dcomp::{DCompSurface, GpuCore, GpuSprites, StageBgCache};
use crate::demo_capture::DemoStep;
use crate::editor::{SurrogateDecoder, TextDoc};
use crate::frame_geo::FrameGeoCache;
use crate::ime_engine::{
    CandidateItem, FuzzyConfig, ImeEngine, RemoveWordOutcome, SlashCommand,
};
use crate::input_guard::{LangPunctState, SpaceCharGuard};
use crate::settings::Settings;
use crate::spring::Spring;
use crate::theme::{ColorMode, CraftStyle, ThemeTokens};
use crate::tray::TrayIcon;
use crate::tsf_bridge::{to_utf16, TsfBridge};
use crate::ui_draw::{
    cand_top_margin, compute_candidate_pages, CandidateLayout, Fonts, HitRect, StageBtn, Telemetry,
    CAND_PAD_B, CAND_PAD_L, CAND_PAD_R, TOAST_H_DIP, TOAST_W_DIP,
};
use crate::win32_host::{
    clear_cand_hit_snapshot, current_memory_mib, set_taskbar_created_msg,
};

pub const PAGE_SIZE: usize = 5;
pub const MAX_CODE_LEN: usize = 48;

pub(crate) fn demo_step_due(running: bool, front_due: Option<Instant>, now: Instant) -> bool {
    running && front_due.is_some_and(|due| now >= due)
}

/// 独立浮标小画布固定尺寸：Toast 胶囊 + 四周各 14 DIP 透明留白（容纳外发光与流光细环）。
pub(crate) fn toast_canvas_px_for_dpi(dpi: f32) -> (u32, u32) {
    let scale = (dpi / 96.0).max(1.0);
    let w = ((TOAST_W_DIP + 28.0) * scale).ceil().max(1.0) as u32;
    let h = ((TOAST_H_DIP + 28.0) * scale).ceil().max(1.0) as u32;
    (w, h)
}

/// 选择外部 TSF 候选框的显示器边界：
/// 当前台窗口完全覆盖整块显示器（全屏/无边框游戏盖住任务栏）时使用 rcMonitor，否则使用 rcWork。
pub(crate) fn select_anchor_bounds(
    fg_rect: Option<RECT>,
    monitor_rect: RECT,
    work_rect: RECT,
) -> RECT {
    if let Some(fg) = fg_rect {
        if fg.left <= monitor_rect.left
            && fg.top <= monitor_rect.top
            && fg.right >= monitor_rect.right
            && fg.bottom >= monitor_rect.bottom
        {
            return monitor_rect;
        }
    }
    work_rect
}

/// 垂直定位候选窗外框 Y 坐标（`card_y - top_m_px`）：
/// 优先下方弹出 → 其次上方弹出 → 极窄时选空间更大一侧并夹紧到 bounds，避免无脑压住光标。
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_candidate_vertical(
    anchor_top: i32,
    anchor_bottom: i32,
    card_h_px: i32,
    top_m_px: i32,
    pad_b_px: i32,
    gap_below: i32,
    gap_above: i32,
    bounds_top: i32,
    bounds_bottom: i32,
) -> i32 {
    let total_h_px = top_m_px + card_h_px + pad_b_px;
    let max_y = (bounds_bottom - total_h_px).max(bounds_top);
    let below_fits = anchor_bottom + gap_below + card_h_px + pad_b_px <= bounds_bottom;
    let above_fits = anchor_top - gap_above - card_h_px - top_m_px >= bounds_top;
    let card_y = if below_fits {
        anchor_bottom + gap_below
    } else if above_fits {
        anchor_top - card_h_px - gap_above
    } else {
        let space_above = anchor_top - bounds_top;
        let space_below = bounds_bottom - anchor_bottom;
        if space_above >= space_below {
            bounds_top + top_m_px
        } else {
            bounds_bottom - pad_b_px - card_h_px
        }
    };
    (card_y - top_m_px).clamp(bounds_top, max_y)
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RedrawFlags {
    pub stage_dirty: bool,
    pub stage_visible: bool,
    pub stage_minimized: bool,
    pub app_active: bool,
    pub external_tsf_active: bool,
    pub cand_dirty: bool,
    pub toast_dirty: bool,
    pub immediate_redraw: bool,
}

impl RedrawFlags {
    pub fn can_render_stage(&self) -> bool {
        self.stage_visible
            && !self.stage_minimized
            && (self.app_active || self.external_tsf_active)
    }

    pub fn has_pending_redraw(&self) -> bool {
        (self.stage_dirty && self.can_render_stage()) || self.cand_dirty || self.toast_dirty
    }

    pub fn has_throttled_redraw(&self) -> bool {
        self.has_pending_redraw() && !self.immediate_redraw
    }
}

pub(crate) fn compute_wait_timeout_ms(
    transient_until: Option<Instant>,
    demo_due: Option<Instant>,
    flush_due: Option<Instant>,
    graphics_recovery_pending: bool,
    gfx_backoff_until: Option<Instant>,
    toast_remaining_ms: Option<u32>,
    now: Instant,
) -> u32 {
    let mut earliest: Option<Instant> = None;
    let mut push = |t: Instant| {
        earliest = Some(match earliest {
            Some(e) => e.min(t),
            None => t,
        });
    };
    if let Some(until) = transient_until {
        if until > now {
            push(until);
        }
    }
    if let Some(due) = demo_due {
        push(due);
    }
    if let Some(due) = flush_due {
        push(due);
    }
    if let Some(backoff) = gfx_backoff_until {
        if backoff > now {
            push(backoff);
        }
    }
    if let Some(ms) = toast_remaining_ms {
        push(now + Duration::from_millis(ms as u64));
    }
    if graphics_recovery_pending && gfx_backoff_until.map_or(true, |t| t <= now) {
        return 1;
    }
    match earliest {
        Some(t) => t.saturating_duration_since(now).as_millis().clamp(1, 5000) as u32,
        None => windows::Win32::System::Threading::INFINITE,
    }
}

pub struct App {
    pub core: GpuCore,
    pub fonts: Fonts,
    pub assets: SpriteAssets,
    pub engine: ImeEngine,
    pub settings: Settings,

    pub stage_hwnd: HWND,
    pub stage_surface: DCompSurface,
    pub stage_bg_cache: StageBgCache,
    pub stage_w: f32,
    pub stage_h: f32,
    pub stage_hits: Vec<HitRect<StageBtn>>,
    pub stage_minimized: bool,
    pub stage_in_sizemove: bool,
    pub app_active: bool,
    pub gfx_fail_count: u8,
    pub gfx_backoff_until: Option<Instant>,
    pub graphics_recovery_pending: bool,
    pub gfx_recovery_count: u64,
    pub editor_origin: (f32, f32),
    pub editor_rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    pub editor_layout: Option<IDWriteTextLayout>,
    pub editor_max_scroll: f32,

    pub cand_hwnd: HWND,
    pub cand_surface: DCompSurface,
    pub cand_sprites: GpuSprites,
    pub cand_geo_cache: FrameGeoCache,
    pub cand_visible: bool,
    pub toast_visible: bool,
    pub cand_screen_x: i32,
    pub cand_screen_y: i32,
    pub cand_last_geom: (i32, i32, u32, u32),
    pub cand_last_rgn: Option<(u32, u32)>,
    pub cand_last_rgn_target: Option<(u32, u32)>,
    pub caret_client: (f32, f32),

    pub toast_hwnd: HWND,
    pub toast_surface: DCompSurface,
    pub toast_screen_x: i32,
    pub toast_screen_y: i32,
    pub toast_last_geom: (i32, i32, u32, u32),

    pub craft: CraftStyle,
    pub mode: ColorMode,
    pub show_cat: bool,
    pub lang_punct: LangPunctState,
    pub shift_tap_candidate: bool,
    pub space_guard: SpaceCharGuard,
    pub swallow_stage_char: Option<char>,

    pub doc: TextDoc,
    pub stage_surrogate: SurrogateDecoder,
    pub code: String,
    pub display_code: String,
    pub query_revision: u64,
    pub layout_gen: u64,
    pub candidates: Vec<CandidateItem>,
    pub page_ranges: Vec<(usize, usize)>,
    pub page: usize,
    pub selected: usize,
    pub cand_layout: Option<CandidateLayout>,
    pub committed_layout: Option<CandidateLayout>,

    pub slider_x: Spring,
    pub slider_w: Spring,
    pub card_w_spring: Spring,
    pub card_h_spring: Spring,
    pub cat_bounce: Spring,
    pub charm: PendulumCharm,
    pub optical_accent: OpticalAccentState,
    pub bottom_accent_style: BottomAccentStyle,
    pub halo_rim: HaloRimState,
    pub base_expr: Expression,
    pub transient_expr: Option<(Expression, Instant, u8)>,

    pub telemetry: Telemetry,
    pub last_cand_draw_ms: f64,
    pub last_cand_end_draw_ms: f64,
    pub last_cand_present_ms: f64,
    pub cand_present_count: u64,
    pub cand_draw_fail_count: u64,
    pub stage_dirty: bool,
    pub cand_dirty: bool,
    pub toast_dirty: bool,
    pub immediate_redraw: bool,
    pub animating: bool,
    pub last_frame: Instant,
    pub demo_queue: VecDeque<(Instant, DemoStep)>,
    pub demo_running: bool,
    pub running: bool,

    pub server_mode: bool,
    pub stage_visible: bool,
    pub tsf: Option<TsfBridge>,
    pub tray: Option<TrayIcon>,
}

impl App {
    pub fn new(
        stage_hwnd: HWND,
        cand_hwnd: HWND,
        toast_hwnd: HWND,
        server_mode: bool,
        replace_existing: bool,
    ) -> Result<Self, String> {
        let tsf = if server_mode {
            Some(TsfBridge::start(stage_hwnd, replace_existing)?)
        } else {
            None
        };
        let core = GpuCore::new().map_err(|e| format!("初始化 Direct3D/D2D/DComp 失败: {e:?}"))?;
        let fonts = Fonts::new(&core).map_err(|e| format!("加载高颜值 DirectWrite 字体失败: {e:?}"))?;
        let assets = SpriteAssets::load_embedded()?;
        let settings = Settings::load_or_default();
        let init_mode = settings.color_mode;
        let init_show_cat = settings.show_cat;
        let init_accent = settings.bottom_accent_style;
        let mut engine = ImeEngine::new();
        if settings.fuzzy_pinyin {
            engine.set_fuzzy_config(FuzzyConfig {
                zh_z: true,
                ch_c: true,
                sh_s: true,
                l_n: true,
                an_ang: true,
                en_eng: true,
                in_ing: true,
            });
        }

        let tray = if server_mode {
            match TrayIcon::new(stage_hwnd, Some(&assets.expressions[Expression::Smile as usize])) {
                Ok(t) => {
                    set_taskbar_created_msg(t.taskbar_created_msg());
                    Some(t)
                }
                Err(_) => None,
            }
        } else {
            None
        };

        let dpi = unsafe { GetDpiForWindow(stage_hwnd).max(96) as f32 };
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(stage_hwnd, &mut rc);
        }
        let sw_px = (rc.right - rc.left).max(640) as u32;
        let sh_px = (rc.bottom - rc.top).max(460) as u32;

        let stage_surface = DCompSurface::new(&core, stage_hwnd, sw_px, sh_px, dpi)
            .map_err(|e| format!("创建主窗口 DCompSurface 失败: {e:?}"))?;
        let cand_surface = DCompSurface::new(&core, cand_hwnd, 520, 190, dpi)
            .map_err(|e| format!("创建候选窗 DCompSurface 失败: {e:?}"))?;
        let cand_sprites = GpuSprites::upload(&cand_surface.ctx, &assets)
            .map_err(|e| format!("上传猫猫表情贴图失败: {e:?}"))?;
        let (toast_w_px, toast_h_px) = toast_canvas_px_for_dpi(dpi);
        let toast_surface = DCompSurface::new(&core, toast_hwnd, toast_w_px, toast_h_px, dpi)
            .map_err(|e| format!("创建浮标窗 DCompSurface 失败: {e:?}"))?;

        let pipe_hint = tsf
            .as_ref()
            .map(|t| format!("TSF 系统服务已就绪 ({})", t.pipe_name()))
            .unwrap_or_else(|| {
                "F2 切换「汽水晴空 / 暮海极光」· F3 破框猫猫 · Space 确认 · Shift 切中英 · Ctrl+. 标点 · F5 自动演示"
                    .to_string()
            });

        let mut app = Self {
            core,
            fonts,
            assets,
            engine,
            settings,

            stage_hwnd,
            stage_surface,
            stage_bg_cache: StageBgCache::new(),
            stage_w: sw_px as f32 * 96.0 / dpi,
            stage_h: sh_px as f32 * 96.0 / dpi,
            stage_hits: Vec::new(),
            stage_minimized: false,
            stage_in_sizemove: false,
            app_active: !server_mode,
            gfx_fail_count: 0,
            gfx_backoff_until: None,
            graphics_recovery_pending: false,
            gfx_recovery_count: 0,
            editor_origin: (44.0, 210.0),
            editor_rect: crate::dcomp::rect(44.0, 200.0, 900.0, 560.0),
            editor_layout: None,
            editor_max_scroll: 0.0,

            cand_hwnd,
            cand_surface,
            cand_sprites,
            cand_geo_cache: FrameGeoCache::new(),
            cand_visible: false,
            toast_visible: false,
            cand_screen_x: 0,
            cand_screen_y: 0,
            cand_last_geom: (0, 0, 0, 0),
            cand_last_rgn: None,
            cand_last_rgn_target: None,
            caret_client: (220.0, 240.0),

            toast_hwnd,
            toast_surface,
            toast_screen_x: 0,
            toast_screen_y: 0,
            toast_last_geom: (0, 0, 0, 0),

            craft: CraftStyle::CrystalAcrylic,
            mode: init_mode,
            show_cat: init_show_cat,
            lang_punct: LangPunctState::new(),
            shift_tap_candidate: false,
            space_guard: SpaceCharGuard::default(),
            swallow_stage_char: None,

            doc: TextDoc::new(
                "星光输入法 · 汽水晴空（Soda Sky）：\n按 F2 切换日间汽水晴空 / 深夜暮海极光，手感：",
            ),
            stage_surrogate: SurrogateDecoder::default(),
            code: if server_mode {
                String::new()
            } else {
                String::from("weishenme")
            },
            display_code: String::new(),
            query_revision: 0,
            layout_gen: 0,
            candidates: Vec::new(),
            page_ranges: Vec::new(),
            page: 0,
            selected: 0,
            cand_layout: None,
            committed_layout: None,

            slider_x: Spring::position(18.0, 0.026),
            slider_w: Spring::position(96.0, 0.026),
            card_w_spring: Spring::position(440.0, 0.032),
            card_h_spring: Spring::position(74.0, 0.032),
            cat_bounce: Spring::position(0.0, 0.05),
            charm: PendulumCharm::new(),
            optical_accent: OpticalAccentState::new(),
            bottom_accent_style: init_accent,
            halo_rim: HaloRimState::new(),
            base_expr: Expression::Smile,
            transient_expr: None,

            telemetry: Telemetry {
                query_us: 0.0,
                frame_ms: 0.0,
                fps: 0.0,
                is_idle: true,
                mem_mib: current_memory_mib(),
                status_line: pipe_hint,
                query_revision: 0,
            },
            last_cand_draw_ms: 0.0,
            last_cand_end_draw_ms: 0.0,
            last_cand_present_ms: 0.0,
            cand_present_count: 0,
            cand_draw_fail_count: 0,
            stage_dirty: !server_mode,
            cand_dirty: !server_mode,
            toast_dirty: false,
            immediate_redraw: !server_mode,
            animating: false,
            last_frame: Instant::now(),
            demo_queue: VecDeque::new(),
            demo_running: false,
            running: true,

            server_mode,
            stage_visible: !server_mode,
            tsf,
            tray,
        };
        if !server_mode {
            app.refresh_query(true);
        }
        app.sync_tray();
        Ok(app)
    }

    pub fn can_render_stage(&self) -> bool {
        self.redraw_flags().can_render_stage()
    }

    fn redraw_flags(&self) -> RedrawFlags {
        RedrawFlags {
            stage_dirty: self.stage_dirty,
            stage_visible: self.stage_visible,
            stage_minimized: self.stage_minimized,
            app_active: self.app_active,
            external_tsf_active: self.is_external_tsf_active(),
            cand_dirty: self.cand_dirty,
            toast_dirty: self.toast_dirty,
            immediate_redraw: self.immediate_redraw,
        }
    }

    pub fn has_pending_redraw(&self) -> bool {
        self.redraw_flags().has_pending_redraw()
    }

    pub fn has_throttled_redraw(&self) -> bool {
        self.redraw_flags().has_throttled_redraw()
    }

    pub fn request_immediate_redraw(&mut self) {
        self.immediate_redraw = true;
    }

    pub fn has_due_demo(&self, now: Instant) -> bool {
        demo_step_due(
            self.demo_running,
            self.demo_queue.front().map(|(due, _)| *due),
            now,
        )
    }

    pub fn is_animating(&self) -> bool {
        self.animating
    }

    pub fn theme(&self) -> ThemeTokens {
        ThemeTokens::resolve(self.craft, self.mode)
    }

    pub fn current_expr(&self) -> Expression {
        if let Some((e, until, _)) = self.transient_expr {
            if Instant::now() < until {
                return e;
            }
        }
        self.base_expr
    }

    pub fn set_transient_expr(&mut self, expr: Expression, ms: u64, priority: u8) {
        let now = Instant::now();
        if let Some((_, until, cur_p)) = self.transient_expr {
            if now < until && cur_p > priority {
                return;
            }
        }
        self.transient_expr = Some((expr, now + Duration::from_millis(ms), priority));
        self.cand_dirty = true;
    }

    pub fn impulse_cat_bounce(&mut self, strength: f32) {
        let dv = -(65.0 + strength * 175.0);
        self.cat_bounce.impulse(dv as f64);
        self.cat_bounce.vel = self.cat_bounce.vel.clamp(-250.0, 40.0);
        self.cand_dirty = true;
    }

    pub fn cat_bounce_y(&self) -> f32 {
        self.cat_bounce.pos.clamp(-3.6, 3.6) as f32
    }

    pub fn kick_physics(&mut self, dir: f32, strength: f32) {
        self.charm.kick((dir * strength * 2.2) as f64);
        self.optical_accent.pluck(dir, strength);
        self.halo_rim.kick_typing(strength);
        self.impulse_cat_bounce(strength);
        self.cand_dirty = true;
    }

    pub fn recompute_page_ranges(&mut self) {
        self.page_ranges = compute_candidate_pages(
            &self.core,
            &self.fonts,
            self.craft,
            &self.candidates,
            PAGE_SIZE,
        );
        if self.page >= self.page_ranges.len() {
            self.page = self.page_ranges.len().saturating_sub(1);
        }
    }

    pub fn page_candidates(&self) -> &[CandidateItem] {
        let Some(&(start, end)) = self.page_ranges.get(self.page) else {
            return &[];
        };
        let end = end.min(self.candidates.len());
        if start >= end {
            &[]
        } else {
            &self.candidates[start..end]
        }
    }

    pub fn total_pages(&self) -> usize {
        self.page_ranges.len()
    }

    pub fn page_badge(&self) -> String {
        let tp = self.total_pages();
        if tp == 0 {
            String::new()
        } else {
            format!("{}/{}", self.page + 1, tp)
        }
    }

    pub fn on_doc_mutated(&mut self) {
        self.stage_dirty = true;
    }

    pub fn refresh_query(&mut self, snap_slider: bool) {
        let res = self.engine.query(&self.code);
        self.display_code = res.display_code;
        self.candidates = res.candidates;
        self.telemetry.query_us = res.elapsed_us;
        self.query_revision += 1;
        self.telemetry.query_revision = self.query_revision;
        self.page = 0;
        self.selected = 0;
        self.recompute_page_ranges();
        self.base_expr = res.suggested_expr;
        self.rebuild_cand_layout(snap_slider);
        self.stage_dirty = true;
        self.cand_dirty = true;
        self.request_immediate_redraw();
    }

    pub fn rebuild_cand_layout(&mut self, snap_slider: bool) {
        self.layout_gen = self.layout_gen.wrapping_add(1);
        let items = self.page_candidates();
        let layout = crate::ui_draw::compute_candidate_layout(
            &self.core,
            &self.fonts,
            self.craft,
            self.bottom_accent_style,
            &self.display_code,
            items,
            self.show_cat,
            self.layout_gen,
        );
        if self.selected >= layout.visible_count && layout.visible_count > 0 {
            self.selected = layout.visible_count - 1;
        }
        let snap_here = snap_slider && !self.cand_visible;
        if let Some(r) = layout.item_rects.get(self.selected) {
            let tx = r.left as f64;
            let tw = (r.right - r.left) as f64;
            let nx = ((r.left + r.right) * 0.5 / layout.card_w.max(1.0)).clamp(0.06, 0.94);
            if snap_here {
                self.slider_x.snap(tx);
                self.slider_w.snap(tw);
            } else {
                self.slider_x.retarget(tx);
                self.slider_w.retarget(tw);
            }
            self.optical_accent.set_focus_target(nx, snap_here);
        } else {
            self.slider_w.snap(0.0);
        }
        if snap_here {
            self.card_w_spring.snap(layout.card_w as f64);
            self.card_h_spring.snap(layout.card_h as f64);
        } else {
            self.card_w_spring.retarget(layout.card_w as f64);
            self.card_h_spring.retarget(layout.card_h as f64);
        }
        self.cand_layout = Some(layout);
        if self.is_external_tsf_active() {
            self.sync_candidate_anchor();
        }
    }

    pub fn select_index(&mut self, idx: usize) {
        let visible = self
            .cand_layout
            .as_ref()
            .map(|l| l.visible_count)
            .unwrap_or_else(|| self.page_candidates().len());
        if visible == 0 {
            return;
        }
        let prev = self.selected;
        self.selected = idx.min(visible - 1);
        let dir = if self.selected >= prev { 1.0 } else { -1.0 };
        self.kick_physics(dir, 0.55);
        let target_span = self.cand_layout.as_ref().and_then(|layout| {
            layout
                .item_rects
                .get(self.selected)
                .map(|r| (r.left, r.right, layout.card_w))
        });
        if let Some((left, right, card_w)) = target_span {
            self.slider_x.retarget(left as f64);
            self.slider_w.retarget((right - left) as f64);
            let nx = ((left + right) * 0.5 / card_w.max(1.0)).clamp(0.06, 0.94);
            self.optical_accent.set_focus_target(nx, false);
        }
        self.cand_dirty = true;
        self.immediate_redraw = true;
    }

    pub fn change_page(&mut self, delta: i32, select_last: bool) {
        let tp = self.total_pages();
        if tp <= 1 {
            return;
        }
        let next = (self.page as i32 + delta).clamp(0, (tp - 1) as i32) as usize;
        if next != self.page {
            self.page = next;
            self.selected = 0;
            self.rebuild_cand_layout(false);
            if select_last {
                let vis = self.cand_layout.as_ref().map(|l| l.visible_count).unwrap_or(1);
                self.selected = vis.saturating_sub(1);
                self.rebuild_cand_layout(false);
                let target_span = self.cand_layout.as_ref().and_then(|l| {
                    l.item_rects
                        .get(self.selected)
                        .map(|r| (r.left, r.right, l.card_w))
                });
                if let Some((left, right, card_w)) = target_span {
                    self.slider_x.retarget(left as f64);
                    self.slider_w.retarget((right - left) as f64);
                    let nx = ((left + right) * 0.5 / card_w.max(1.0)).clamp(0.06, 0.94);
                    self.optical_accent.set_focus_target(nx, false);
                }
            }
            self.kick_physics(delta.signum() as f32, 0.75);
            self.cand_dirty = true;
            self.immediate_redraw = true;
        }
    }

    pub fn execute_slash_command(&mut self, cmd: SlashCommand) {
        match cmd {
            SlashCommand::InsertDate | SlashCommand::InsertTime => {
                if let Some(txt) = self.engine.format_slash_insert(cmd) {
                    self.doc.insert_str(&txt);
                    self.telemetry.status_line = format!("已插入：{txt}（Ctrl+Z 可撤销）");
                    self.set_transient_expr(Expression::Wink, 360, 2);
                    self.on_doc_mutated();
                }
            }
            SlashCommand::ToggleColorMode => self.toggle_color_mode(),
            _ => {}
        }
    }

    pub fn is_external_tsf_active(&self) -> bool {
        self.server_mode
            && !self.app_active
            && self.tsf.as_ref().map(|t| t.has_focus).unwrap_or(false)
    }

    pub fn sync_tray(&mut self) {
        if let Some(t) = &mut self.tray {
            t.update(
                self.lang_punct.english_mode,
                self.lang_punct.en_punct_mode,
                self.mode,
            );
        }
    }

    pub fn sync_mode_to_tsf(&mut self) {
        if let Some(tsf) = &mut self.tsf {
            tsf.broadcast_mode(
                self.lang_punct.english_mode,
                self.lang_punct.en_punct_mode,
            );
        }
    }

    pub fn push_ops_to_active_tsf(&mut self, ops: Vec<EditOp>) {
        if let Some(tsf) = &mut self.tsf {
            for op in ops {
                match op {
                    EditOp::CommitText { text } => {
                        let s = String::from_utf16_lossy(&text);
                        let _ = tsf.push_commit(&s);
                    }
                    EditOp::SetComposition { text, .. } => {
                        let s = String::from_utf16_lossy(&text);
                        let _ = tsf.push_composition(&s, true);
                    }
                    EditOp::ClearComposition => {
                        let _ = tsf.push_composition("", false);
                    }
                }
            }
        }
    }

    pub fn request_exit(&mut self) {
        self.engine.flush_user_dict_if_needed(true);
        self.running = false;
        self.tray = None;
        self.tsf = None;
        unsafe {
            let _ = DestroyWindow(self.cand_hwnd);
            let _ = DestroyWindow(self.toast_hwnd);
            let _ = DestroyWindow(self.stage_hwnd);
        }
    }

    pub fn commit_candidate_to_tsf_ops(&mut self, idx: usize, suffix: &str) -> Vec<EditOp> {
        let Some(cand) = self.page_candidates().get(idx).cloned() else {
            if self.code.is_empty() {
                return Vec::new();
            }
            let mut raw = std::mem::take(&mut self.code);
            raw.push_str(suffix);
            self.kick_physics(0.8, 0.7);
            self.refresh_query(true);
            self.hide_candidate_window();
            return vec![EditOp::CommitText {
                text: to_utf16(&raw),
            }];
        };
        if let Some(cmd) = cand.slash_cmd {
            self.code.clear();
            self.refresh_query(true);
            self.hide_candidate_window();
            self.execute_slash_command(cmd);
            return vec![EditOp::ClearComposition];
        }
        let mut commit_text = cand.text.clone();
        commit_text.push_str(suffix);
        let consume = cand.consumed.min(self.code.len());
        let mut safe_consume = consume;
        while safe_consume > 0 && !self.code.is_char_boundary(safe_consume) {
            safe_consume -= 1;
        }
        let consumed_py = self.code[..safe_consume].to_string();
        self.engine.record_commit(&consumed_py, &cand.text);
        self.code.drain(..safe_consume);
        self.telemetry.status_line = format!("TSF 已上屏「{}」", commit_text);
        self.set_transient_expr(Expression::Wink, 380, 2);
        self.kick_physics(1.0, 1.0);
        self.halo_rim.trigger_ripple();
        self.refresh_query(true);
        let mut ops = vec![EditOp::CommitText {
            text: to_utf16(&commit_text),
        }];
        if !self.code.is_empty() {
            let units = to_utf16(&self.display_code);
            let caret = units.len() as u32;
            ops.push(EditOp::SetComposition { text: units, caret });
            self.sync_candidate_anchor();
        } else {
            self.hide_candidate_window();
        }
        ops
    }

    pub fn demo_execution_allowed(&self) -> bool {
        !self.server_mode || (self.stage_visible && self.app_active)
    }

    pub fn cancel_auto_demo(&mut self) {
        self.demo_queue.clear();
        self.demo_running = false;
    }

    pub fn enforce_demo_isolation(&mut self) {
        if self.is_external_tsf_active()
            || !self.demo_execution_allowed()
            || self.demo_queue.is_empty()
        {
            self.cancel_auto_demo();
        }
    }

    pub fn commit_candidate_local_only(&mut self, idx: usize) {
        let Some(cand) = self.page_candidates().get(idx).cloned() else {
            return;
        };
        if let Some(cmd) = cand.slash_cmd {
            self.code.clear();
            self.refresh_query(true);
            self.execute_slash_command(cmd);
            return;
        }
        self.doc.insert_str(&cand.text);
        let consume = cand.consumed.min(self.code.len());
        let mut safe_consume = consume;
        while safe_consume > 0 && !self.code.is_char_boundary(safe_consume) {
            safe_consume -= 1;
        }
        let consumed_py = self.code[..safe_consume].to_string();
        self.engine.record_commit(&consumed_py, &cand.text);
        self.code.drain(..safe_consume);
        self.telemetry.status_line = format!("已上屏「{}」（Ctrl+Z 可撤销）", cand.text);
        self.set_transient_expr(Expression::Wink, 380, 2);
        self.kick_physics(1.0, 1.0);
        self.halo_rim.trigger_ripple();
        self.refresh_query(true);
        self.on_doc_mutated();
    }

    pub fn commit_candidate(&mut self, idx: usize) {
        if self.demo_running || !self.demo_queue.is_empty() {
            if self.is_external_tsf_active() || !self.demo_execution_allowed() {
                self.cancel_auto_demo();
                return;
            }
            self.commit_candidate_local_only(idx);
            return;
        }
        if self.is_external_tsf_active() {
            let ops = self.commit_candidate_to_tsf_ops(idx, "");
            self.push_ops_to_active_tsf(ops);
            return;
        }
        self.commit_candidate_local_only(idx);
    }

    pub fn commit_raw_code(&mut self) {
        if self.code.is_empty() {
            return;
        }
        let raw = std::mem::take(&mut self.code);
        self.doc.insert_str(&raw);
        self.telemetry.status_line = format!("已直接上屏原码「{raw}」");
        self.kick_physics(0.8, 0.7);
        self.refresh_query(true);
        self.on_doc_mutated();
    }

    pub fn remove_or_demote_selected(&mut self) -> RemoveWordOutcome {
        let Some(cand) = self.page_candidates().get(self.selected).cloned() else {
            return RemoveWordOutcome::NotFound;
        };
        let outcome = self.engine.remove_or_demote_candidate(&self.code, &cand);
        match outcome {
            RemoveWordOutcome::RemovedUserWord => {
                self.telemetry.status_line = format!("已删除个人错学词「{}」", cand.text);
                self.refresh_query(false);
                self.kick_physics(-0.85, 0.6);
            }
            RemoveWordOutcome::DemotedSystemWord => {
                self.telemetry.status_line = format!("已降权系统词「{}」并沉至候选末尾", cand.text);
                self.refresh_query(false);
                self.kick_physics(-0.85, 0.6);
            }
            RemoveWordOutcome::NotFound => {}
        }
        outcome
    }

    pub fn toggle_color_mode(&mut self) {
        self.mode = match self.mode {
            ColorMode::Light => ColorMode::Dark,
            ColorMode::Dark => ColorMode::Light,
        };
        self.settings.color_mode = self.mode;
        let _ = self.settings.save();
        let mode_name = match self.mode {
            ColorMode::Light => "日间 · 汽水晴空",
            ColorMode::Dark => "深夜 · 暮海极光",
        };
        self.telemetry.status_line = format!("已切换色板 → {mode_name}");
        self.kick_physics(-1.0, 0.8);
        self.stage_dirty = true;
        self.cand_dirty = true;
        self.immediate_redraw = true;
        self.sync_tray();
    }

    pub fn toggle_peek_cat(&mut self) {
        self.show_cat = !self.show_cat;
        self.settings.show_cat = self.show_cat;
        let _ = self.settings.save();
        self.telemetry.status_line = if self.show_cat {
            "破框猫猫挂件已开启（亚克力自动融合模切，空白区点击穿透）".to_string()
        } else {
            "破框猫猫挂件已关闭（顶区自动收紧零空白）".to_string()
        };
        self.impulse_cat_bounce(0.7);
        self.rebuild_cand_layout(false);
        self.stage_dirty = true;
        self.cand_dirty = true;
        self.immediate_redraw = true;
        self.sync_tray();
    }

    pub fn cycle_bottom_accent(&mut self) {
        let (next, label) = match self.bottom_accent_style {
            BottomAccentStyle::SpectrumRail => (BottomAccentStyle::Off, "纯净无底轨"),
            BottomAccentStyle::Off => (BottomAccentStyle::SpectrumRail, "液态丝滑光轨"),
        };
        self.bottom_accent_style = next;
        self.settings.bottom_accent_style = next;
        let _ = self.settings.save();
        self.rebuild_cand_layout(true);
        self.optical_accent.pluck(1.0, 0.95);
        self.halo_rim.kick_typing(0.8);
        self.telemetry.status_line = format!("底部光效已切换 → {label}");
        self.stage_dirty = true;
        self.cand_dirty = true;
        self.immediate_redraw = true;
    }

    pub fn cycle_target_fps(&mut self) {
        let next = crate::settings::next_target_fps(self.settings.target_fps);
        self.settings.target_fps = next;
        let _ = self.settings.save();
        self.telemetry.status_line = format!("动画刷新率已切换 → {} FPS", self.settings.target_fps);
        self.stage_dirty = true;
        self.cand_dirty = true;
        self.immediate_redraw = true;
    }

    fn after_mode_changed(&mut self) {
        self.engine.reset_commit_context();
        self.lang_punct.reset_quotes();
        self.sync_mode_to_tsf();
        self.sync_tray();
        self.optical_accent.pulse_mode_switch();
        self.halo_rim.trigger_ripple();
        self.charm.kick(1.5);
        self.impulse_cat_bounce(0.8);
        self.telemetry.status_line = if self.lang_punct.english_mode {
            "已切至英文直输模式（单击 Shift 切回中文拼音）".to_string()
        } else if self.lang_punct.en_punct_mode {
            "中文模式 · 英文半角标点（Ctrl+. 切回中文全角）".to_string()
        } else if self.code.is_empty() {
            "已切至中文拼音模式（Space 上屏候选无多余空格 · Enter 上屏原码）".to_string()
        } else {
            "中文标点已切回全角（Ctrl+. 切换半角）".to_string()
        };
        self.stage_dirty = true;
        self.cand_dirty = true;
        self.toast_dirty = true;
        self.immediate_redraw = true;
    }

    pub fn toggle_lang_by_shift(&mut self) -> Vec<EditOp> {
        let now = Instant::now();
        let mut ops = Vec::new();
        let was_english = self.lang_punct.english_mode;
        if !self.code.is_empty() && !was_english {
            let raw: String = std::mem::take(&mut self.code)
                .chars()
                .filter(|&c| c != '\'')
                .collect();
            self.refresh_query(true);
            self.hide_candidate_window();
            if !raw.is_empty() {
                ops.push(EditOp::CommitText {
                    text: to_utf16(&raw),
                });
            } else {
                ops.push(EditOp::ClearComposition);
            }
        }
        self.lang_punct.toggle_lang_by_shift(now);
        if self.lang_punct.english_mode {
            if !self.code.is_empty() {
                self.code.clear();
            }
            self.refresh_query(true);
            self.hide_candidate_window();
        }
        self.after_mode_changed();
        ops
    }

    pub fn toggle_punct_by_ctrl_dot(&mut self) {
        let before = self.lang_punct.en_punct_mode;
        self.lang_punct.toggle_punct_by_ctrl_dot(Instant::now());
        if self.lang_punct.en_punct_mode == before {
            return;
        }
        self.after_mode_changed();
    }

    pub fn hide_candidate_window(&mut self) {
        if self.cand_visible || self.toast_visible {
            unsafe {
                let _ = ShowWindow(self.cand_hwnd, SW_HIDE);
                let _ = ShowWindow(self.toast_hwnd, SW_HIDE);
            }
            self.cand_visible = false;
            self.toast_visible = false;
            clear_cand_hit_snapshot();
        }
        self.cand_dirty = false;
        self.toast_dirty = false;
        self.cand_last_rgn = None;
        self.cand_last_rgn_target = None;
        self.toast_last_geom = (0, 0, 0, 0);
        self.animating = false;
    }

    pub fn set_stage_visible(&mut self, visible: bool) {
        self.stage_visible = visible;
        if !visible {
            self.cancel_auto_demo();
        }
        unsafe {
            if visible {
                let _ = ShowWindow(self.stage_hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.stage_hwnd);
            } else {
                let _ = ShowWindow(self.stage_hwnd, SW_HIDE);
            }
        }
        self.stage_dirty = visible;
        self.immediate_redraw = true;
    }

    /// 外部 TSF 模式缺少有效光标矩形时的安全兜底锚点（前台窗口工作区/全屏显示器底部居中，
    /// 其次屏幕鼠标位置），绝不回退到隐藏演练台窗口坐标。
    pub(crate) fn external_tsf_fallback_anchor(&self) -> (i32, i32, i32) {
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.0.is_null() && fg != self.stage_hwnd && fg != self.cand_hwnd {
                let mut fg_rc = RECT::default();
                let fg_rect = GetWindowRect(fg, &mut fg_rc).ok().map(|_| fg_rc);
                let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    let bounds = select_anchor_bounds(fg_rect, mi.rcMonitor, mi.rcWork);
                    let cx = bounds.left + (bounds.right - bounds.left) / 2;
                    let bottom = bounds.bottom - 20;
                    return (cx, bottom - 22, bottom);
                }
            }
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                return (pt.x, pt.y, pt.y + 22);
            }
            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                let work = mi.rcWork;
                let cx = work.left + (work.right - work.left) / 2;
                let bottom = work.bottom - 20;
                return (cx, bottom - 22, bottom);
            }
            (0, 0, 22)
        }
    }

    pub fn sync_candidate_anchor(&mut self) {
        unsafe {
            let cand_dpi = GetDpiForWindow(self.cand_hwnd).max(96) as f32;
            let cand_scale = cand_dpi / 96.0;

            let (card_w, card_h, show_cat) = self
                .cand_layout
                .as_ref()
                .map(|l| (l.card_w, l.card_h, l.show_cat))
                .unwrap_or((420.0, 74.0, self.show_cat));
            let top_m = cand_top_margin(show_cat);
            let total_w_px = ((card_w + CAND_PAD_L + CAND_PAD_R) * cand_scale).ceil() as i32;
            let total_h_px = ((card_h + 8.0 + top_m + CAND_PAD_B) * cand_scale).ceil() as i32;
            let pad_l_px = (CAND_PAD_L * cand_scale).round() as i32;
            let top_m_px = ((top_m + 8.0) * cand_scale).round() as i32;
            let card_h_px = (card_h * cand_scale).ceil() as i32;

            let external_anchor = if self.is_external_tsf_active() {
                Some(
                    self.tsf
                        .as_ref()
                        .and_then(|t| t.caret_rect)
                        .map(|rc| (rc.left, rc.top, rc.bottom))
                        .unwrap_or_else(|| self.external_tsf_fallback_anchor()),
                )
            } else {
                None
            };
            if let Some((anchor_left, anchor_top, anchor_bottom)) = external_anchor {
                // 使用 (anchor_left, anchor_top) 选显示器，避免全屏游戏底部贴屏底时 exclusive bottom 落入下方堆叠副屏
                let pt = POINT { x: anchor_left, y: anchor_top };
                let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                let (mon_rect, work_rect) = if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    (mi.rcMonitor, mi.rcWork)
                } else {
                    let fallback = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
                    (fallback, fallback)
                };
                let fg = GetForegroundWindow();
                let fg_rect = if !fg.0.is_null() && fg != self.stage_hwnd && fg != self.cand_hwnd {
                    let mut fg_rc = RECT::default();
                    GetWindowRect(fg, &mut fg_rc).ok().map(|_| fg_rc)
                } else {
                    None
                };
                let bounds = select_anchor_bounds(fg_rect, mon_rect, work_rect);
                let mut dpi_x = 0u32;
                let mut dpi_y = 0u32;
                let target_dpi = if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
                    && dpi_x >= 96
                {
                    dpi_x as f32
                } else {
                    cand_dpi
                };
                let cand_scale = target_dpi / 96.0;
                let total_w_px = ((card_w + CAND_PAD_L + CAND_PAD_R) * cand_scale).ceil() as i32;
                let pad_l_px = (CAND_PAD_L * cand_scale).round() as i32;
                let top_m_px = ((top_m + 8.0) * cand_scale).round() as i32;
                let card_h_px = (card_h * cand_scale).ceil() as i32;
                let pad_b_px = (CAND_PAD_B * cand_scale).ceil() as i32;
                let total_h_px = ((card_h + 8.0 + top_m + CAND_PAD_B) * cand_scale)
                    .ceil() as i32;
                let effective_pad_b_px = pad_b_px.max(total_h_px - top_m_px - card_h_px);
                let gap_below = (24.0 * cand_scale).round() as i32;
                let gap_above = (14.0 * cand_scale).round() as i32;
                let max_x = (bounds.right - total_w_px).max(bounds.left);
                self.cand_screen_x = (anchor_left - pad_l_px).clamp(bounds.left, max_x);
                self.cand_screen_y = place_candidate_vertical(
                    anchor_top,
                    anchor_bottom,
                    card_h_px,
                    top_m_px,
                    effective_pad_b_px,
                    gap_below,
                    gap_above,
                    bounds.top,
                    bounds.bottom,
                );
                return;
            }

            let stage_dpi = GetDpiForWindow(self.stage_hwnd).max(96) as f32;
            let stage_scale = stage_dpi / 96.0;
            let mut caret_pt = POINT {
                x: (self.caret_client.0 * stage_scale).round() as i32,
                y: (self.caret_client.1 * stage_scale).round() as i32,
            };
            let _ = ClientToScreen(self.stage_hwnd, &mut caret_pt);

            let mon = MonitorFromPoint(caret_pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let work = if GetMonitorInfoW(mon, &mut mi).as_bool() {
                mi.rcWork
            } else {
                RECT { left: 0, top: 0, right: 1920, bottom: 1080 }
            };

            let gap_below = (28.0 * cand_scale).round() as i32;
            let card_y_below = caret_pt.y + gap_below;
            let card_y_screen = if card_y_below + card_h_px + (CAND_PAD_B * cand_scale) as i32 > work.bottom {
                (caret_pt.y - card_h_px - (36.0 * cand_scale) as i32).max(work.top + top_m_px)
            } else {
                card_y_below
            };

            let raw_x = caret_pt.x - pad_l_px;
            let raw_y = card_y_screen - top_m_px;

            let mut stage_rc = RECT::default();
            let _ = GetWindowRect(self.stage_hwnd, &mut stage_rc);
            let preferred_right = if (stage_rc.right - stage_rc.left) > total_w_px + 40 {
                (stage_rc.right - 16).min(work.right)
            } else {
                work.right
            };
            self.cand_screen_x = raw_x.clamp(work.left, (preferred_right - total_w_px).max(work.left));
            self.cand_screen_y = raw_y.clamp(work.top, (work.bottom - total_h_px).max(work.top));
        }
    }

    pub fn next_wait_timeout_ms(&self) -> u32 {
        let now = Instant::now();
        compute_wait_timeout_ms(
            self.transient_expr.map(|(_, until, _)| until),
            self.demo_queue.front().map(|(due, _)| *due),
            self.engine.next_flush_deadline(),
            self.graphics_recovery_pending,
            self.gfx_backoff_until,
            self.lang_punct.remaining_toast_ms(now),
            now,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        compute_wait_timeout_ms, demo_step_due, place_candidate_vertical, select_anchor_bounds,
        toast_canvas_px_for_dpi, RedrawFlags,
    };
    use windows::Win32::Foundation::RECT;
    use crate::renderer::{
        graphics_recovery_backoff_ms, graphics_recovery_should_retry,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn has_due_demo_only_true_when_running_and_front_step_due() {
        let now = Instant::now();
        let future = now + Duration::from_millis(200);
        let past = now - Duration::from_millis(1);

        assert!(!demo_step_due(false, Some(past), now));
        assert!(!demo_step_due(true, None, now));
        assert!(!demo_step_due(true, Some(future), now));
        assert!(!demo_step_due(true, Some(future), now));
        assert!(demo_step_due(true, Some(now), now));
        assert!(demo_step_due(true, Some(past), now));
    }

    #[test]
    fn long_graphics_rebuild_never_returns_infinite_wait() {
        let t0 = Instant::now();
        let backoff_ms = graphics_recovery_backoff_ms(1);
        assert_eq!(backoff_ms, 500);
        let backoff_until = Some(t0 + Duration::from_millis(backoff_ms));

        // 模拟一次图形设备重建阻塞 800ms 后才返回失败：此刻 500ms 退避截止点早已过期
        let after_long_rebuild = t0 + Duration::from_millis(800);
        assert!(graphics_recovery_should_retry(
            true,
            backoff_until,
            after_long_rebuild
        ));
        let wait = compute_wait_timeout_ms(
            None,
            None,
            None,
            true,
            backoff_until,
            None,
            after_long_rebuild,
        );
        assert_ne!(wait, windows::Win32::System::Threading::INFINITE);
        assert_eq!(wait, 1);

        // 退避截止点缺失时同样必须立刻唤醒，绝不能陷入 INFINITE 失眠
        let wait_none = compute_wait_timeout_ms(None, None, None, true, None, None, after_long_rebuild);
        assert_eq!(wait_none, 1);

        // 重建失败后以失败时刻重新起算的退避期：等待有限且不超过退避时长
        let fresh_backoff = Some(after_long_rebuild + Duration::from_millis(backoff_ms));
        let wait_fresh = compute_wait_timeout_ms(
            None,
            None,
            None,
            true,
            fresh_backoff,
            None,
            after_long_rebuild,
        );
        assert_ne!(wait_fresh, windows::Win32::System::Threading::INFINITE);
        assert!(wait_fresh >= 1 && wait_fresh <= 500);
        // 无 pending 且无任何定时源时才允许 INFINITE
        assert_eq!(
            compute_wait_timeout_ms(None, None, None, false, None, None, after_long_rebuild),
            windows::Win32::System::Threading::INFINITE
        );
    }

    #[test]
    fn inactive_stage_does_not_request_redraw_while_dirty_is_preserved() {
        let flags = RedrawFlags {
            stage_dirty: true,
            stage_visible: true,
            stage_minimized: false,
            app_active: false,
            external_tsf_active: false,
            cand_dirty: false,
            toast_dirty: false,
            immediate_redraw: true,
        };
        assert!(!flags.can_render_stage());
        assert!(!flags.has_pending_redraw());
        assert!(!flags.has_throttled_redraw());
        // 窗口重新激活后保留的 stage_dirty 立即恢复请求重绘
        let active = RedrawFlags {
            app_active: true,
            ..flags
        };
        assert!(active.can_render_stage());
        assert!(active.has_pending_redraw());
    }

    #[test]
    fn toast_canvas_is_fixed_to_toast_size_plus_28_dip_padding() {
        assert_eq!(toast_canvas_px_for_dpi(96.0), (144, 62));
        assert_eq!(toast_canvas_px_for_dpi(144.0), (216, 93));
    }

    #[test]
    fn select_anchor_bounds_uses_monitor_for_borderless_fullscreen_and_work_for_windowed() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        // 无边框全屏覆盖整块显示器 -> 返回 rcMonitor
        assert_eq!(select_anchor_bounds(Some(mon), mon, work), mon);
        // 略微超出显示器边界（例如某些 DX 全屏）-> 返回 rcMonitor
        let overscan = RECT {
            left: -2,
            top: -2,
            right: 1922,
            bottom: 1082,
        };
        assert_eq!(select_anchor_bounds(Some(overscan), mon, work), mon);
        // 普通窗口未覆盖任务栏 -> 返回 rcWork
        let windowed = RECT {
            left: 100,
            top: 60,
            right: 1700,
            bottom: 980,
        };
        assert_eq!(select_anchor_bounds(Some(windowed), mon, work), work);
        // 无前台矩形 -> 返回 rcWork
        assert_eq!(select_anchor_bounds(None, mon, work), work);
    }

    #[test]
    fn place_candidate_vertical_prefers_below_then_above_then_larger_side() {
        // 正常下方空间足够：放下方
        let y_below = place_candidate_vertical(300, 324, 74, 20, 14, 24, 14, 0, 1032);
        assert_eq!(y_below, 324 + 24 - 20);

        // 贴底（全屏/无边框或工作区底部）：上翻不压光标
        let y_above = place_candidate_vertical(928, 952, 74, 20, 14, 24, 14, 0, 1032);
        assert_eq!(y_above, 928 - 14 - 74 - 20);

        // 极窄空间且上方空间 > 下方空间：贴顶（远离光标）
        let y_narrow_top = place_candidate_vertical(100, 124, 120, 20, 14, 24, 14, 0, 150);
        assert_eq!(y_narrow_top, 0);

        // 极窄空间且下方空间 > 上方空间：贴底（远离光标）
        let y_narrow_bot = place_candidate_vertical(40, 64, 120, 20, 14, 24, 14, 0, 180);
        assert_eq!(y_narrow_bot, 180 - (20 + 120 + 14));

        // 副屏负坐标（位于主屏上方 -1080..0）
        let y_neg_below = place_candidate_vertical(-800, -776, 74, 20, 14, 24, 14, -1080, 0);
        assert_eq!(y_neg_below, -776 + 24 - 20);
        let y_neg_above = place_candidate_vertical(-90, -66, 74, 20, 14, 24, 14, -1080, 0);
        assert_eq!(y_neg_above, -90 - 14 - 74 - 20);
    }
}
