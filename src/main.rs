#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod charm_physics;
mod dcomp;
mod editor;
mod frame_geo;
mod ime_engine;
mod spring;
mod theme;
mod ui_draw;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromPoint, ScreenToClient, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::Ime::{ImmAssociateContext, HIMC};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F2,
    VK_F3, VK_F5, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_OEM_MINUS, VK_OEM_PLUS, VK_PRIOR,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetWindowRect,
    LoadCursorW, MessageBoxW, MsgWaitForMultipleObjects, PeekMessageW, PostQuitMessage,
    RegisterClassExW, SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    CW_USEDEFAULT, HTCAPTION, HTCLIENT, HTTRANSPARENT, HWND_TOP, IDC_ARROW, MA_NOACTIVATE,
    MB_ICONERROR, MB_OK, MSG, PM_REMOVE, QS_ALLINPUT, SIZE_MINIMIZED, SWP_NOACTIVATE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, WM_ACTIVATEAPP, WM_CHAR,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_IME_ENDCOMPOSITION,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEWHEEL,
    WM_MOVE, WM_NCDESTROY, WM_NCHITTEST, WM_SIZE, WM_SYSKEYDOWN, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, WS_POPUP,
};

use assets::{Expression, SpriteAssets};
use charm_physics::{PendulumCharm, QuicksandChamber};
use dcomp::{
    is_device_lost_error, is_recreate_target_error, save_rgba_png, DCompSurface, GpuCore,
    GpuSprites, StageBgCache,
};
use editor::{clipboard_get_text, clipboard_set_text, SurrogateDecoder, TextDoc};
use frame_geo::{FrameGeoCache, HitRegionSnapshot};
use ime_engine::{
    CandidateItem, ImeEngine, InlineAction, InlineEffect, InlineOption, SlashCommand,
};
use spring::Spring;
use theme::{ColorMode, CraftStyle, ThemeTokens};
use ui_draw::{
    cand_top_margin, compute_candidate_layout, compute_candidate_pages, draw_candidate_window,
    draw_chat_window, draw_stage_window, CandHit, CandidateLayout, ChatHit, ChatMessage, Fonts,
    HitRect, StageBtn, Telemetry, WriteBackState, CAND_PAD_B, CAND_PAD_L, CAND_PAD_R,
};

const STAGE_CLASS: PCWSTR = w!("StarlightImeV5Stage");
const CAND_CLASS: PCWSTR = w!("StarlightImeV5Cand");
const CHAT_CLASS: PCWSTR = w!("StarlightImeV5Chat");

const PAGE_SIZE: usize = 5;

#[derive(Debug)]
enum UiEvent {
    StageSize { w_px: u32, h_px: u32, dpi: f32, minimized: bool },
    StageMove,
    StageEnterSizeMove,
    StageExitSizeMove,
    StageDpiChanged { dpi: f32, suggested: RECT },
    StageActivateApp(bool),
    StageKeyDown { vk: u16, repeat: bool, ctrl: bool, alt: bool, shift: bool },
    StageKeyUp { vk: u16 },
    StageChar { utf16: u16 },
    StageClick { x_dip: f32, y_dip: f32 },
    StageWheel { delta: i16 },
    StageClose,

    CandClick { x_dip: f32, y_dip: f32 },
    CandDpiChanged,

    ChatClick { hwnd: isize, x_dip: f32, y_dip: f32 },
    ChatKeyDown { hwnd: isize, vk: u16 },
    ChatChar { hwnd: isize, utf16: u16 },
    ChatWheel { hwnd: isize, delta: i16 },
    ChatImeComposing { hwnd: isize, composing: bool },
    ChatDpiChanged { hwnd: isize, dpi: f32, suggested: RECT },
    ChatCloseRequest { hwnd: isize },
    ChatDestroyed { hwnd: isize },
}

thread_local! {
    static EVENT_QUEUE: RefCell<VecDeque<UiEvent>> = const { RefCell::new(VecDeque::new()) };
    static CAND_HIT_SNAPSHOT: RefCell<HitRegionSnapshot> = RefCell::new(HitRegionSnapshot::default());
    static CHAT_HIT_SNAPSHOT: RefCell<HitRegionSnapshot> = RefCell::new(HitRegionSnapshot::default());
    static CHAT_IME_COMPOSING: RefCell<bool> = const { RefCell::new(false) };
}

fn push_event(ev: UiEvent) {
    EVENT_QUEUE.with(|q| q.borrow_mut().push_back(ev));
}

/// 物理按压级「空格确认防吞/防自动重复多出空格」过滤器（修复 P1 #4：长按空格 auto-repeat 也不多出空格、不连选下一词！）
#[derive(Default, Debug)]
struct SpaceCharGuard {
    suppressed_until_keyup: bool,
    swallow_next_space: bool,
}

impl SpaceCharGuard {
    fn on_non_space_keydown(&mut self) {
        self.swallow_next_space = false;
    }
    fn on_space_keydown(&mut self, repeat: bool) -> bool {
        if repeat && self.suppressed_until_keyup {
            self.swallow_next_space = true;
            return true; // 抑制自动重复
        }
        self.swallow_next_space = false;
        false
    }
    fn on_space_keyup(&mut self) {
        self.suppressed_until_keyup = false;
        self.swallow_next_space = false;
    }
    fn reset(&mut self) {
        self.suppressed_until_keyup = false;
        self.swallow_next_space = false;
    }
    fn mark_space_consumed(&mut self) {
        self.suppressed_until_keyup = true;
        self.swallow_next_space = true;
    }
    fn should_swallow_char(&mut self, ch: char) -> bool {
        if ch == ' ' && (self.swallow_next_space || self.suppressed_until_keyup) {
            self.swallow_next_space = false;
            true
        } else {
            self.swallow_next_space = false;
            false
        }
    }
}

#[derive(Clone, Debug)]
struct WriteBackTicket {
    reply_id: u64,
    reply_text: String,
    doc_revision: u64,
    applied: bool,
}

struct ChatWindowState {
    hwnd: HWND,
    surface: DCompSurface,
    sprites: GpuSprites,
    geo_cache: FrameGeoCache,
    width: f32,
    height: f32,
    messages: Vec<ChatMessage>,
    next_msg_id: u64,
    draft: String,
    surrogate: SurrogateDecoder,
    expr: Expression,
    hits: Vec<HitRect<ChatHit>>,
    ticket: Option<WriteBackTicket>,
    feedback_note: String,
    scroll_y: f32,
    max_scroll_y: f32,
    auto_scroll_bottom: bool,
    ime_composing: bool,
}

struct InlineSnapshot {
    doc_revision: u64,
    target_range: Range<usize>,
    header: String,
    items: Vec<InlineOption>,
}

enum DemoStep {
    TypeCode(char),
    MoveNext,
    Commit,
    ToggleInline,
    SetMode(ColorMode),
}

struct App {
    core: GpuCore,
    fonts: Fonts,
    assets: SpriteAssets,
    engine: ImeEngine,

    stage_hwnd: HWND,
    stage_surface: DCompSurface,
    stage_bg_cache: StageBgCache,
    stage_w: f32,
    stage_h: f32,
    stage_hits: Vec<HitRect<StageBtn>>,
    stage_minimized: bool,
    stage_in_sizemove: bool,
    app_active: bool,
    gfx_fail_count: u8,
    gfx_backoff_until: Option<Instant>,
    editor_origin: (f32, f32),
    editor_rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    editor_layout: Option<IDWriteTextLayout>,
    editor_max_scroll: f32,

    cand_hwnd: HWND,
    cand_surface: DCompSurface,
    cand_sprites: GpuSprites,
    cand_geo_cache: FrameGeoCache,
    cand_visible: bool,
    cand_screen_x: i32,
    cand_screen_y: i32,
    cand_last_geom: (i32, i32, u32, u32),
    caret_client: (f32, f32),

    chat: Option<ChatWindowState>,

    craft: CraftStyle,
    mode: ColorMode,
    show_cat: bool,
    english_mode: bool,
    shift_tap_candidate: bool,
    space_guard: SpaceCharGuard,

    doc: TextDoc,
    stage_surrogate: SurrogateDecoder,
    code: String,
    display_code: String,
    query_revision: u64,
    layout_gen: u64,
    candidates: Vec<CandidateItem>,
    page_ranges: Vec<(usize, usize)>,
    page: usize,
    selected: usize,
    cand_layout: Option<CandidateLayout>,
    committed_layout: Option<CandidateLayout>,

    inline_open: bool,
    inline_action: InlineAction,
    inline_snapshot: Option<InlineSnapshot>,

    slider_x: Spring,
    slider_w: Spring,
    card_w_spring: Spring,
    card_h_spring: Spring,
    charm: PendulumCharm,
    quicksand: QuicksandChamber,
    base_expr: Expression,
    transient_expr: Option<(Expression, Instant, u8)>,

    telemetry: Telemetry,
    stage_dirty: bool,
    cand_dirty: bool,
    chat_dirty: bool,
    last_frame: Instant,
    demo_queue: VecDeque<(Instant, DemoStep)>,
    running: bool,
}

fn current_memory_mib() -> f64 {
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

fn is_key_down(vk: u16) -> bool {
    unsafe { (GetKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn loword_i16(v: usize) -> i16 {
    (v & 0xFFFF) as i16
}

fn hiword_i16(v: usize) -> i16 {
    ((v >> 16) & 0xFFFF) as i16
}

fn loword_u16(v: usize) -> u16 {
    (v & 0xFFFF) as u16
}

fn hiword_u16(v: usize) -> u16 {
    ((v >> 16) & 0xFFFF) as u16
}

fn show_startup_error(msg: &str) {
    let text = windows::core::HSTRING::from(msg);
    let title = w!("Starlight IME V5 启动失败");
    unsafe {
        let _ = MessageBoxW(HWND::default(), PCWSTR(text.as_ptr()), title, MB_OK | MB_ICONERROR);
    }
}

impl App {
    fn new(stage_hwnd: HWND, cand_hwnd: HWND) -> Result<Self, String> {
        let core = GpuCore::new().map_err(|e| format!("初始化 Direct3D/D2D/DComp 失败: {e:?}"))?;
        let fonts = Fonts::new(&core).map_err(|e| format!("加载高颜值 DirectWrite 字体失败: {e:?}"))?;
        let assets = SpriteAssets::load_embedded()?;
        let engine = ImeEngine::new();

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

        let mut app = Self {
            core,
            fonts,
            assets,
            engine,
            stage_hwnd,
            stage_surface,
            stage_bg_cache: StageBgCache::new(),
            stage_w: sw_px as f32 * 96.0 / dpi,
            stage_h: sh_px as f32 * 96.0 / dpi,
            stage_hits: Vec::new(),
            stage_minimized: false,
            stage_in_sizemove: false,
            app_active: true,
            gfx_fail_count: 0,
            gfx_backoff_until: None,
            editor_origin: (44.0, 210.0),
            editor_rect: dcomp::rect(44.0, 200.0, 900.0, 560.0),
            editor_layout: None,
            editor_max_scroll: 0.0,

            cand_hwnd,
            cand_surface,
            cand_sprites,
            cand_geo_cache: FrameGeoCache::new(),
            cand_visible: false,
            cand_screen_x: 0,
            cand_screen_y: 0,
            cand_last_geom: (0, 0, 0, 0),
            caret_client: (220.0, 240.0),

            chat: None,

            craft: CraftStyle::CrystalAcrylic,
            mode: ColorMode::Light,
            show_cat: true,
            english_mode: false,
            shift_tap_candidate: false,
            space_guard: SpaceCharGuard::default(),

            doc: TextDoc::new(
                "星光输入法 · 汽水晴空（Soda Sky）：\n按 F2 切换日间汽水晴空 / 深夜暮海极光，手感：",
            ),
            stage_surrogate: SurrogateDecoder::default(),
            code: String::from("weishenme"),
            display_code: String::new(),
            query_revision: 0,
            layout_gen: 0,
            candidates: Vec::new(),
            page_ranges: Vec::new(),
            page: 0,
            selected: 0,
            cand_layout: None,
            committed_layout: None,

            inline_open: false,
            inline_action: InlineAction::Polish,
            inline_snapshot: None,

            slider_x: Spring::position(18.0, 0.026),
            slider_w: Spring::position(96.0, 0.026),
            card_w_spring: Spring::position(440.0, 0.032),
            card_h_spring: Spring::position(69.0, 0.032),
            charm: PendulumCharm::new(),
            quicksand: QuicksandChamber::new(),
            base_expr: Expression::Smile,
            transient_expr: None,

            telemetry: Telemetry {
                query_us: 0.0,
                frame_ms: 0.0,
                fps: 0.0,
                is_idle: true,
                mem_mib: current_memory_mib(),
                status_line:
                    "F2 切换「汽水晴空 / 暮海极光」· F3 破框猫猫 · Space 确认（零多余空格）· Shift 切中英 · Ctrl+Space 润色 · Alt+C 聊天"
                        .to_string(),
                query_revision: 0,
            },
            stage_dirty: true,
            cand_dirty: true,
            chat_dirty: false,
            last_frame: Instant::now(),
            demo_queue: VecDeque::new(),
            running: true,
        };
        app.refresh_query(true);
        Ok(app)
    }

    fn theme(&self) -> ThemeTokens {
        ThemeTokens::resolve(self.craft, self.mode)
    }

    fn current_expr(&self) -> Expression {
        if let Some((e, until, _)) = self.transient_expr {
            if Instant::now() < until {
                return e;
            }
        }
        self.base_expr
    }

    fn set_transient_expr(&mut self, expr: Expression, ms: u64, priority: u8) {
        let now = Instant::now();
        if let Some((_, until, cur_p)) = self.transient_expr {
            if now < until && cur_p > priority {
                return;
            }
        }
        self.transient_expr = Some((expr, now + Duration::from_millis(ms), priority));
        self.cand_dirty = true;
    }

    fn kick_physics(&mut self, dir: f32, strength: f32) {
        self.charm.kick((dir * strength * 2.2) as f64);
        self.quicksand.shake(dir, strength);
        self.cand_dirty = true;
        if self.chat.is_some() {
            self.chat_dirty = true;
        }
    }

    fn recompute_page_ranges(&mut self) {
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

    fn page_candidates(&self) -> &[CandidateItem] {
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

    fn total_pages(&self) -> usize {
        self.page_ranges.len()
    }

    fn page_badge(&self) -> String {
        let tp = self.total_pages();
        if tp == 0 {
            String::new()
        } else {
            format!("{}/{}", self.page + 1, tp)
        }
    }

    fn refresh_inline_content(&mut self) {
        if !self.inline_open {
            return;
        }
        let range = self.doc.target_inline_range();
        let target_text = self.doc.text[range.clone()].to_string();
        let (header, items) = self.engine.inline_preview(self.inline_action, &target_text);
        self.inline_snapshot = Some(InlineSnapshot {
            doc_revision: self.doc.revision,
            target_range: range,
            header,
            items,
        });
    }

    fn on_doc_mutated(&mut self) {
        self.stage_dirty = true;
        if self.inline_open {
            self.refresh_inline_content();
            self.rebuild_cand_layout(false);
            self.cand_dirty = true;
        }
        if self.chat.is_some() {
            self.chat_dirty = true;
        }
    }

    fn refresh_query(&mut self, snap_slider: bool) {
        let res = self.engine.query(&self.code);
        self.display_code = res.display_code;
        self.candidates = res.candidates;
        self.telemetry.query_us = res.elapsed_us;
        self.query_revision += 1;
        self.telemetry.query_revision = self.query_revision;
        self.page = 0;
        self.selected = 0;
        self.recompute_page_ranges();

        self.base_expr = if self.inline_open {
            Expression::Serious
        } else {
            res.suggested_expr
        };

        if self.inline_open {
            self.refresh_inline_content();
        }
        self.rebuild_cand_layout(snap_slider);
        self.stage_dirty = true;
        self.cand_dirty = true;
    }

    fn rebuild_cand_layout(&mut self, snap_slider: bool) {
        self.layout_gen = self.layout_gen.wrapping_add(1);
        let items = self.page_candidates();
        let inline_items: &[InlineOption] = self
            .inline_snapshot
            .as_ref()
            .map(|s| s.items.as_slice())
            .unwrap_or(&[]);
        let layout = compute_candidate_layout(
            &self.core,
            &self.fonts,
            self.craft,
            &self.display_code,
            items,
            self.show_cat,
            self.inline_open,
            self.inline_action,
            inline_items,
            self.layout_gen,
        );
        if self.selected >= layout.visible_count && layout.visible_count > 0 {
            self.selected = layout.visible_count - 1;
        }
        if let Some(r) = layout.item_rects.get(self.selected) {
            let tx = r.left as f64;
            let tw = (r.right - r.left) as f64;
            if snap_slider {
                self.slider_x.snap(tx);
                self.slider_w.snap(tw);
            } else {
                self.slider_x.retarget(tx);
                self.slider_w.retarget(tw);
            }
        } else {
            self.slider_w.snap(0.0);
        }
        if snap_slider || !self.cand_visible {
            self.card_w_spring.snap(layout.card_w as f64);
            self.card_h_spring.snap(layout.card_h as f64);
        } else {
            self.card_w_spring.retarget(layout.card_w as f64);
            self.card_h_spring.retarget(layout.card_h as f64);
        }
        self.cand_layout = Some(layout);
    }

    fn select_index(&mut self, idx: usize) {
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
        if let Some(layout) = &self.cand_layout {
            if let Some(r) = layout.item_rects.get(self.selected) {
                self.slider_x.retarget(r.left as f64);
                self.slider_w.retarget((r.right - r.left) as f64);
            }
        }
        self.cand_dirty = true;
    }

    fn change_page(&mut self, delta: i32, select_last: bool) {
        let tp = self.total_pages();
        if tp <= 1 {
            return;
        }
        let next = (self.page as i32 + delta).clamp(0, (tp - 1) as i32) as usize;
        if next != self.page {
            self.page = next;
            self.selected = 0;
            self.rebuild_cand_layout(true);
            if select_last {
                let vis = self.cand_layout.as_ref().map(|l| l.visible_count).unwrap_or(1);
                self.selected = vis.saturating_sub(1);
                self.rebuild_cand_layout(true);
            }
            self.kick_physics(delta.signum() as f32, 0.75);
            self.cand_dirty = true;
        }
    }

    fn execute_slash_command(&mut self, cmd: SlashCommand) {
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
            SlashCommand::OpenChat => self.toggle_chat_window(),
            SlashCommand::OpenKaomoji => {
                self.inline_open = true;
                self.inline_action = InlineAction::Kaomoji;
                self.refresh_inline_content();
                self.rebuild_cand_layout(true);
                self.cand_dirty = true;
                self.stage_dirty = true;
            }
        }
    }

    fn commit_candidate(&mut self, idx: usize) {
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
        self.code.drain(..safe_consume);
        self.telemetry.status_line = format!("已上屏「{}」（Ctrl+Z 可撤销）", cand.text);
        self.set_transient_expr(Expression::Wink, 380, 2);
        self.kick_physics(1.0, 1.0);
        self.refresh_query(true);
        self.on_doc_mutated();
    }

    fn commit_raw_code(&mut self) {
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

    fn apply_inline_result(&mut self, idx: usize) {
        let Some(snap) = &self.inline_snapshot else {
            return;
        };
        let cur_range = self.doc.target_inline_range();
        if snap.doc_revision != self.doc.revision || snap.target_range != cur_range {
            self.refresh_inline_content();
            self.rebuild_cand_layout(false);
            self.telemetry.status_line = "正文或光标选区已变更，已自动刷新就地预览，请确认后再点击。".to_string();
            self.set_transient_expr(Expression::Surprise, 420, 2);
            self.stage_dirty = true;
            self.cand_dirty = true;
            return;
        }
        let Some(opt) = snap.items.get(idx).cloned() else {
            return;
        };
        let target_range = snap.target_range.clone();
        match opt.effect {
            InlineEffect::ReplaceTarget(replacement) => {
                if self.doc.replace_range(target_range, &replacement) {
                    // 修复 P1 #14：应用替换结果后自动收起就地润色面板，杜绝连续点击双语并列导致指数膨胀
                    self.inline_open = false;
                    self.inline_snapshot = None;
                    self.telemetry.status_line = format!("已就地应用「{}」（Ctrl+Z 可一键撤销）", opt.title);
                    self.set_transient_expr(Expression::Wink, 400, 2);
                    self.kick_physics(1.0, 0.85);
                    self.on_doc_mutated();
                    self.cand_dirty = true;
                }
            }
            InlineEffect::InsertAtCursor(txt) => {
                self.doc.insert_str(&txt);
                self.telemetry.status_line = format!("已插入「{}」（未抢主窗口焦点）", txt);
                self.set_transient_expr(Expression::Blush, 420, 2);
                self.kick_physics(-1.0, 0.7);
                self.on_doc_mutated();
            }
            InlineEffect::RunCommand(cmd) => self.execute_slash_command(cmd),
        }
    }

    fn toggle_color_mode(&mut self) {
        self.mode = match self.mode {
            ColorMode::Light => ColorMode::Dark,
            ColorMode::Dark => ColorMode::Light,
        };
        let mode_name = match self.mode {
            ColorMode::Light => "日间 · 汽水晴空",
            ColorMode::Dark => "深夜 · 暮海极光",
        };
        self.telemetry.status_line = format!("已切换色板 → {mode_name}");
        self.kick_physics(-1.0, 0.8);
        self.stage_dirty = true;
        self.cand_dirty = true;
        self.chat_dirty = self.chat.is_some();
    }

    fn toggle_peek_cat(&mut self) {
        self.show_cat = !self.show_cat;
        self.telemetry.status_line = if self.show_cat {
            "破框猫猫挂件已开启（亚克力自动融合模切，空白区点击穿透）".to_string()
        } else {
            "破框猫猫挂件已关闭（顶区自动收紧零空白）".to_string()
        };
        self.rebuild_cand_layout(false);
        self.stage_dirty = true;
        self.cand_dirty = true;
        self.chat_dirty = self.chat.is_some();
    }

    fn toggle_lang(&mut self) {
        if !self.code.is_empty() && !self.english_mode {
            self.commit_raw_code();
        }
        self.english_mode = !self.english_mode;
        self.telemetry.status_line = if self.english_mode {
            "已切至英文直输模式（单击 Shift 切回中文拼音）".to_string()
        } else {
            "已切至中文拼音模式（Space 上屏候选无多余空格 · Enter 上屏原码）".to_string()
        };
        self.stage_dirty = true;
    }

    fn toggle_inline(&mut self) {
        self.inline_open = !self.inline_open;
        if self.inline_open {
            self.base_expr = Expression::Serious;
            self.refresh_inline_content();
            self.telemetry.status_line = "已展开模式 1：无焦点就地润色条（按 Esc 收起）".to_string();
        } else {
            self.base_expr = Expression::Smile;
            self.inline_snapshot = None;
            self.telemetry.status_line = "已收起就地润色条".to_string();
        }
        self.rebuild_cand_layout(true);
        self.stage_dirty = true;
        self.cand_dirty = true;
    }

    fn chat_write_back_state(&self) -> WriteBackState {
        let Some(chat) = &self.chat else {
            return WriteBackState::NoTarget;
        };
        let Some(t) = &chat.ticket else {
            return WriteBackState::NoTarget;
        };
        if t.applied {
            WriteBackState::AlreadyApplied
        } else if t.doc_revision == self.doc.revision {
            WriteBackState::Ready
        } else {
            WriteBackState::StaleCopyable
        }
    }

    fn toggle_chat_window(&mut self) {
        if let Some(chat) = self.chat.take() {
            unsafe {
                let _ = DestroyWindow(chat.hwnd);
                let _ = SetFocus(self.stage_hwnd);
            }
            CHAT_HIT_SNAPSHOT.with(|s| *s.borrow_mut() = HitRegionSnapshot::default());
            self.telemetry.status_line = "独立聊天窗已关闭并释放 GPU/窗口内存".to_string();
            self.telemetry.mem_mib = current_memory_mib();
            self.stage_dirty = true;
            return;
        }

        if self.inline_open {
            self.inline_open = false;
            self.inline_snapshot = None;
            self.rebuild_cand_layout(true);
            self.cand_dirty = true;
        }

        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let dpi = GetDpiForWindow(self.stage_hwnd).max(96) as f32;
            let scale = dpi / 96.0;
            let cw_dip = 382.0_f32;
            let ch_dip = 472.0_f32;
            let cw_px = (cw_dip * scale).ceil() as i32;
            let ch_px = (ch_dip * scale).ceil() as i32;

            let mut client_rc = RECT::default();
            let _ = GetClientRect(self.stage_hwnd, &mut client_rc);
            let mut tl = POINT { x: 0, y: 0 };
            let mut br = POINT { x: client_rc.right, y: client_rc.bottom };
            let _ = ClientToScreen(self.stage_hwnd, &mut tl);
            let _ = ClientToScreen(self.stage_hwnd, &mut br);
            let mon = MonitorFromPoint(
                POINT {
                    x: (tl.x + br.x) / 2,
                    y: (tl.y + br.y) / 2,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let work = if GetMonitorInfoW(mon, &mut mi).as_bool() {
                mi.rcWork
            } else {
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                }
            };

            let stage_inner_right = br.x - (8.0 * scale) as i32;
            let mut x = stage_inner_right - cw_px;
            let mut y = (br.y - ch_px - (10.0 * scale) as i32).max(tl.y + (96.0 * scale) as i32);
            if self.cand_visible {
                let cand_right = self.cand_screen_x + self.cand_last_geom.2 as i32 + (4.0 * scale) as i32;
                let cand_bottom = self.cand_screen_y + self.cand_last_geom.3 as i32 + (4.0 * scale) as i32;
                if cand_right + cw_px <= stage_inner_right {
                    x = stage_inner_right - cw_px;
                    y = (tl.y + (104.0 * scale) as i32).min(br.y - ch_px - (10.0 * scale) as i32);
                } else if cand_bottom + ch_px <= br.y - (8.0 * scale) as i32 {
                    x = stage_inner_right - cw_px;
                    y = cand_bottom;
                } else if cand_right + cw_px <= work.right {
                    x = cand_right;
                    y = tl.y + (104.0 * scale) as i32;
                }
            }
            x = x.clamp(work.left + 8, (work.right - cw_px - 8).max(work.left + 8));
            y = y.clamp(work.top + 8, (work.bottom - ch_px - 8).max(work.top + 8));

            let hwnd = match CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                CHAT_CLASS,
                w!("Gemini 伴侣聊天窗"),
                WS_POPUP,
                x,
                y,
                cw_px,
                ch_px,
                self.stage_hwnd,
                None,
                hinst,
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    self.telemetry.status_line = format!("创建聊天窗失败: {e:?}");
                    self.stage_dirty = true;
                    return;
                }
            };

            let surface = match DCompSurface::new(&self.core, hwnd, cw_px as u32, ch_px as u32, dpi) {
                Ok(s) => s,
                Err(e) => {
                    let _ = DestroyWindow(hwnd);
                    self.telemetry.status_line = format!("初始化聊天窗 GPU 表面失败: {e:?}");
                    self.stage_dirty = true;
                    return;
                }
            };
            let sprites = match GpuSprites::upload(&surface.ctx, &self.assets) {
                Ok(sp) => sp,
                Err(e) => {
                    let _ = DestroyWindow(hwnd);
                    self.telemetry.status_line = format!("上传聊天窗贴图失败: {e:?}");
                    self.stage_dirty = true;
                    return;
                }
            };

            self.chat = Some(ChatWindowState {
                hwnd,
                surface,
                sprites,
                geo_cache: FrameGeoCache::new(),
                width: cw_dip,
                height: ch_dip,
                messages: vec![ChatMessage {
                    from_user: false,
                    text: "主人好呀！我已经住进清清透透的「汽水晴空」玻璃立牌里啦，按 F2 还能切到「暮海极光」，再也没有沉闷大黑块了喵 ฅ^•ﻌ•^ฅ"
                        .to_string(),
                    writable: false,
                }],
                next_msg_id: 2,
                draft: String::new(),
                surrogate: SurrogateDecoder::default(),
                expr: Expression::Smile,
                hits: Vec::new(),
                ticket: None,
                feedback_note: String::new(),
                scroll_y: 0.0,
                max_scroll_y: 0.0,
                auto_scroll_bottom: true,
                ime_composing: false,
            });
            self.chat_dirty = true;
            self.kick_physics(1.0, 0.9);
            self.render_chat_if_dirty();
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetFocus(hwnd);
            self.telemetry.status_line = format!(
                "独立聊天窗已实例化（避让候选区，绑定编辑器版本 #{}）",
                self.doc.revision
            );
            self.telemetry.mem_mib = current_memory_mib();
            self.stage_dirty = true;
        }
    }

    fn send_chat_message(&mut self, msg: String, clear_draft: bool) {
        let trimmed = msg.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let (reply, writable, expr) = self.engine.companion_reply(&trimmed);
        let doc_rev = self.doc.revision;
        if let Some(chat) = &mut self.chat {
            chat.next_msg_id += 1;
            chat.messages.push(ChatMessage {
                from_user: true,
                text: trimmed,
                writable: false,
            });
            let rid = chat.next_msg_id;
            chat.next_msg_id += 1;
            chat.messages.push(ChatMessage {
                from_user: false,
                text: reply.clone(),
                writable,
            });
            if writable {
                chat.ticket = Some(WriteBackTicket {
                    reply_id: rid,
                    reply_text: reply,
                    doc_revision: doc_rev,
                    applied: false,
                });
            }
            if clear_draft {
                chat.draft.clear();
            }
            chat.expr = expr;
            chat.feedback_note.clear();
            chat.auto_scroll_bottom = true;
            self.chat_dirty = true;
        }
        self.kick_physics(1.0, 0.85);
    }

    fn write_back_from_chat(&mut self) {
        let state = self.chat_write_back_state();
        match state {
            WriteBackState::NoTarget | WriteBackState::AlreadyApplied => {}
            WriteBackState::Ready => {
                let text = self
                    .chat
                    .as_ref()
                    .and_then(|c| c.ticket.as_ref().map(|t| (t.reply_id, t.reply_text.clone())));
                if let Some((rid, reply)) = text {
                    let insert_str = if self.doc.text.ends_with('\n') || self.doc.text.is_empty() {
                        reply
                    } else {
                        format!("\n{reply}")
                    };
                    self.doc.insert_str(&insert_str);
                    if let Some(chat) = &mut self.chat {
                        if let Some(t) = &mut chat.ticket {
                            if t.reply_id == rid {
                                t.applied = true;
                            }
                        }
                        chat.expr = Expression::Wink;
                        chat.feedback_note = "已校验并写回主编辑器 ✓".to_string();
                    }
                    self.telemetry.status_line = "已通过修订票据校验，将聊天回复写回主编辑器（Ctrl+Z 可撤销）".to_string();
                    self.set_transient_expr(Expression::Wink, 420, 2);
                    self.kick_physics(-1.0, 0.9);
                    self.on_doc_mutated();
                    self.chat_dirty = true;
                }
            }
            WriteBackState::StaleCopyable => {
                let text = self
                    .chat
                    .as_ref()
                    .and_then(|c| c.ticket.as_ref().map(|t| t.reply_text.clone()));
                if let Some(reply) = text {
                    let ok = clipboard_set_text(self.stage_hwnd, &reply);
                    if let Some(chat) = &mut self.chat {
                        chat.expr = if ok { Expression::Smile } else { Expression::Sad };
                        chat.feedback_note = if ok {
                            "正文已变更，回复已复制到剪贴板 ✓".to_string()
                        } else {
                            "复制到剪贴板失败，请重试".to_string()
                        };
                    }
                    self.telemetry.status_line = if ok {
                        "原稿已修改导致写回票据失效，已自动将最新回复复制到系统剪贴板 ✓".to_string()
                    } else {
                        "写回票据已失效且剪贴板忙，请重试".to_string()
                    };
                    self.stage_dirty = true;
                    self.chat_dirty = true;
                }
            }
        }
    }

    fn start_auto_demo(&mut self) {
        self.demo_queue.clear();
        self.english_mode = false;
        self.code.clear();
        self.inline_open = false;
        self.inline_snapshot = None;
        self.refresh_query(true);

        let now = Instant::now();
        let mut t = now + Duration::from_millis(200);
        for ch in "weishenme".chars() {
            self.demo_queue.push_back((t, DemoStep::TypeCode(ch)));
            t += Duration::from_millis(95);
        }
        self.demo_queue.push_back((t + Duration::from_millis(260), DemoStep::MoveNext));
        self.demo_queue.push_back((t + Duration::from_millis(520), DemoStep::MoveNext));
        self.demo_queue.push_back((t + Duration::from_millis(820), DemoStep::Commit));
        self.demo_queue.push_back((t + Duration::from_millis(1450), DemoStep::SetMode(ColorMode::Dark)));
        self.demo_queue.push_back((t + Duration::from_millis(2000), DemoStep::ToggleInline));
        self.telemetry.status_line = "自动演示已启动：汽水晴空打字 → 液态果冻选词 → 切换暮海极光润色（任意按键取消）".to_string();
        self.stage_dirty = true;
    }

    fn append_composing_char(&mut self, ch: char, from_user: bool) {
        if from_user {
            self.demo_queue.clear();
        }
        if self.code.len() >= 32 {
            self.telemetry.status_line = "单次拼音组词已达 32 字符上限，请先按 Space 上屏或 Enter 原码提交".to_string();
            self.set_transient_expr(Expression::Surprise, 400, 1);
            self.stage_dirty = true;
            return;
        }
        self.code.push(ch);
        let dir = if self.code.len() % 2 == 0 { 1.0 } else { -1.0 };
        self.kick_physics(dir, 0.42);
        self.refresh_query(true);
    }

    fn handle_stage_key(&mut self, vk: u16, repeat: bool, ctrl: bool, alt: bool, shift: bool) {
        // 物理按压级空格过滤器（修复 P1 #4）：长按 Space 确认后的 auto-repeat 既不连选下一词也不多出空格！
        if vk == VK_SPACE.0 {
            if self.space_guard.on_space_keydown(repeat) {
                return;
            }
        } else {
            self.space_guard.on_non_space_keydown();
        }

        if vk != VK_SHIFT.0 {
            self.shift_tap_candidate = false;
        } else if !repeat && !ctrl && !alt {
            self.shift_tap_candidate = true;
            return;
        }

        if ctrl && vk == VK_SPACE.0 {
            self.space_guard.mark_space_consumed();
            if !repeat {
                self.toggle_inline();
            }
            return;
        }

        if !repeat {
            if vk == VK_F2.0 {
                self.toggle_color_mode();
                return;
            }
            if vk == VK_F3.0 {
                self.toggle_peek_cat();
                return;
            }
            if vk == VK_F5.0 {
                self.start_auto_demo();
                return;
            }
            if alt && vk == b'Q' as u16 {
                self.toggle_inline();
                return;
            }
            if alt && vk == b'C' as u16 {
                self.toggle_chat_window();
                return;
            }
        }

        if ctrl && !alt && self.code.is_empty() {
            match vk {
                x if x == b'A' as u16 => {
                    self.doc.select_all();
                    if self.inline_open {
                        self.refresh_inline_content();
                        self.rebuild_cand_layout(false);
                        self.cand_dirty = true;
                    }
                    self.stage_dirty = true;
                    return;
                }
                x if x == b'C' as u16 => {
                    let s = self
                        .doc
                        .selected_text()
                        .unwrap_or(&self.doc.text)
                        .to_string();
                    if clipboard_set_text(self.stage_hwnd, &s) {
                        self.telemetry.status_line = "已复制到剪贴板 ✓".to_string();
                        self.stage_dirty = true;
                    }
                    return;
                }
                x if x == b'X' as u16 => {
                    if let Some(sel) = self.doc.selected_text().map(|s| s.to_string()) {
                        if clipboard_set_text(self.stage_hwnd, &sel) {
                            self.doc.backspace();
                            self.telemetry.status_line = "已剪切选中内容 ✓".to_string();
                            self.on_doc_mutated();
                        }
                    }
                    return;
                }
                x if x == b'V' as u16 => {
                    if let Some(txt) = clipboard_get_text(self.stage_hwnd) {
                        if self.doc.insert_str(&txt) {
                            self.telemetry.status_line = "已从剪贴板粘贴 ✓".to_string();
                            self.on_doc_mutated();
                        }
                    }
                    return;
                }
                x if x == b'Z' as u16 => {
                    let ok = if shift { self.doc.redo() } else { self.doc.undo() };
                    if ok {
                        self.telemetry.status_line = if shift { "已重做 ✓" } else { "已撤销 ✓" }.to_string();
                        self.on_doc_mutated();
                    }
                    return;
                }
                x if x == b'Y' as u16 => {
                    if self.doc.redo() {
                        self.telemetry.status_line = "已重做 ✓".to_string();
                        self.on_doc_mutated();
                    }
                    return;
                }
                _ => {}
            }
        }

        if vk == VK_ESCAPE.0 {
            self.demo_queue.clear();
            if !self.code.is_empty() {
                self.code.clear();
                self.set_transient_expr(Expression::Pout, 450, 2);
                self.refresh_query(true);
            } else if self.inline_open {
                self.toggle_inline();
            }
            return;
        }

        if vk == VK_BACK.0 {
            self.demo_queue.clear();
            if !self.code.is_empty() {
                self.code.pop();
                self.set_transient_expr(Expression::Surprise, 320, 1);
                self.kick_physics(-1.0, 0.35);
                self.refresh_query(true);
            } else if self.doc.backspace() {
                self.on_doc_mutated();
            }
            return;
        }

        if vk == VK_DELETE.0 && self.code.is_empty() {
            if self.doc.delete_forward() {
                self.on_doc_mutated();
            }
            return;
        }

        if !self.code.is_empty() {
            if vk == VK_RETURN.0 {
                self.demo_queue.clear();
                self.commit_raw_code();
                return;
            }
            if !self.candidates.is_empty() {
                if vk == VK_NEXT.0 || (!shift && vk == VK_OEM_PLUS.0 && self.total_pages() > 1) {
                    self.change_page(1, false);
                    return;
                }
                if vk == VK_PRIOR.0 || (!shift && vk == VK_OEM_MINUS.0 && self.total_pages() > 1) {
                    self.change_page(-1, false);
                    return;
                }
                let vis = self
                    .cand_layout
                    .as_ref()
                    .map(|l| l.visible_count)
                    .unwrap_or_else(|| self.page_candidates().len());
                if vk == VK_RIGHT.0 || vk == VK_DOWN.0 || (vk == VK_TAB.0 && !shift) {
                    if self.selected + 1 < vis {
                        self.select_index(self.selected + 1);
                    } else if self.page + 1 < self.total_pages() {
                        self.change_page(1, false);
                    } else {
                        self.select_index(0);
                    }
                    return;
                }
                if vk == VK_LEFT.0 || vk == VK_UP.0 || (vk == VK_TAB.0 && shift) {
                    if self.selected > 0 {
                        self.select_index(self.selected - 1);
                    } else if self.page > 0 {
                        self.change_page(-1, true);
                    } else if vis > 0 {
                        self.select_index(vis - 1);
                    }
                    return;
                }
                if vk == VK_SPACE.0 {
                    self.demo_queue.clear();
                    self.commit_candidate(self.selected);
                    // 关键修复：吞掉 TranslateMessage 紧随其后派生的 WM_CHAR(' ')，彻底杜绝多出一个空格！
                    self.space_guard.mark_space_consumed();
                    return;
                }
            }
            return;
        }

        let mut caret_moved = false;
        match vk {
            x if x == VK_LEFT.0 => {
                self.doc.move_left(shift);
                caret_moved = true;
            }
            x if x == VK_RIGHT.0 => {
                self.doc.move_right(shift);
                caret_moved = true;
            }
            x if x == VK_HOME.0 => {
                self.doc.move_home(shift);
                caret_moved = true;
            }
            x if x == VK_END.0 => {
                self.doc.move_end(shift);
                caret_moved = true;
            }
            x if x == VK_RETURN.0 => {
                self.doc.insert_str("\n");
                self.on_doc_mutated();
            }
            _ => {}
        }
        if caret_moved {
            if self.inline_open {
                self.refresh_inline_content();
                self.rebuild_cand_layout(false);
                self.cand_dirty = true;
            }
            self.stage_dirty = true;
        }
    }

    fn handle_stage_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        // 吞掉由 VK_SPACE 上屏候选 / Ctrl+Space 润色派生出的伴生 WM_CHAR(' ')！
        if self.space_guard.should_swallow_char(ch) {
            return;
        }
        self.shift_tap_candidate = false;

        if self.english_mode {
            self.demo_queue.clear();
            let mut s = [0u8; 4];
            self.doc.insert_str(ch.encode_utf8(&mut s));
            self.on_doc_mutated();
            return;
        }

        if self.code.starts_with('/') {
            if ('1'..='5').contains(&ch) {
                let idx = (ch as usize) - ('1' as usize);
                if idx < self.page_candidates().len() {
                    self.commit_candidate(idx);
                    return;
                }
            }
            if ch.is_ascii_alphanumeric() {
                self.append_composing_char(ch.to_ascii_lowercase(), true);
            }
            return;
        }

        if ch == '/' && self.code.is_empty() {
            self.append_composing_char('/', true);
            return;
        }

        if ch.is_ascii_alphabetic() {
            self.append_composing_char(ch, true);
            return;
        }

        if ch == '\'' && !self.code.is_empty() && !self.code.ends_with('\'') {
            self.append_composing_char('\'', true);
            return;
        }

        if !self.code.is_empty() {
            if matches!(ch, '-' | '=') && self.total_pages() > 1 {
                return;
            }
            if ('1'..='5').contains(&ch) {
                let idx = (ch as usize) - ('1' as usize);
                let vis = self
                    .cand_layout
                    .as_ref()
                    .map(|l| l.visible_count)
                    .unwrap_or_else(|| self.page_candidates().len());
                if idx < vis {
                    self.commit_candidate(idx);
                } else {
                    self.telemetry.status_line = format!("当前页只有 {vis} 个候选词，无第 {} 项", idx + 1);
                    self.stage_dirty = true;
                }
                return;
            }
            self.commit_candidate(self.selected);
        }

        let mapped = match ch {
            ',' => '，',
            '.' => '。',
            '?' => '？',
            '!' => '！',
            ';' => '；',
            ':' => '：',
            '(' => '（',
            ')' => '）',
            other => other,
        };
        let mut s = [0u8; 4];
        self.doc.insert_str(mapped.encode_utf8(&mut s));
        self.on_doc_mutated();
    }

    fn handle_stage_click(&mut self, x: f32, y: f32) {
        if let Some(btn) = self.stage_hits.iter().find(|h| h.contains(x, y)).map(|h| h.id) {
            match btn {
                StageBtn::ToggleMode => self.toggle_color_mode(),
                StageBtn::TogglePeekCat => self.toggle_peek_cat(),
                StageBtn::ToggleLang => self.toggle_lang(),
                StageBtn::ToggleInline => self.toggle_inline(),
                StageBtn::ToggleChat => self.toggle_chat_window(),
                StageBtn::DemoType => self.start_auto_demo(),
            }
            return;
        }

        if x >= self.editor_rect.left
            && x <= self.editor_rect.right
            && y >= self.editor_rect.top
            && y <= self.editor_rect.bottom
        {
            if !self.code.is_empty() {
                self.commit_raw_code();
            }
            if let Some(layout) = &self.editor_layout {
                unsafe {
                    let mut trailing = windows::Win32::Foundation::BOOL::default();
                    let mut inside = windows::Win32::Foundation::BOOL::default();
                    let mut hm = windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS::default();
                    if layout
                        .HitTestPoint(
                            x - self.editor_origin.0,
                            y - self.editor_origin.1,
                            &mut trailing,
                            &mut inside,
                            &mut hm,
                        )
                        .is_ok()
                    {
                        let u16_pos = (hm.textPosition + if trailing.as_bool() { hm.length } else { 0 }) as usize;
                        let byte_pos = TextDoc::utf16_offset_to_byte(&self.doc.text, u16_pos);
                        self.doc.set_cursor(byte_pos, is_key_down(VK_SHIFT.0));
                        if self.inline_open {
                            self.refresh_inline_content();
                            self.rebuild_cand_layout(false);
                            self.cand_dirty = true;
                        }
                        self.stage_dirty = true;
                    }
                }
            }
        }
    }

    fn handle_cand_click(&mut self, x_dip: f32, y_dip: f32) {
        // 修复 P1 #2：严格仅命中已提交呈现帧的布局代际，彻底消除未呈现帧/翻页切 tab 后的错点
        let Some(layout) = self.committed_layout.as_ref() else {
            return;
        };
        if layout.query_revision != self.layout_gen {
            return;
        }
        let lx = x_dip - CAND_PAD_L;
        let ly = y_dip - (8.0 + cand_top_margin(layout.show_cat));
        let hit = layout.hits.iter().find(|h| h.contains(lx, ly)).map(|h| h.id);
        if let Some(action) = hit {
            match action {
                CandHit::Candidate(i) => self.commit_candidate(i),
                CandHit::InlineTab(tab) => {
                    self.inline_action = tab;
                    self.refresh_inline_content();
                    self.rebuild_cand_layout(true);
                    self.cand_dirty = true;
                }
                CandHit::InlineResult(i) => self.apply_inline_result(i),
                CandHit::OpenChat => self.toggle_chat_window(),
            }
        }
    }

    fn handle_chat_click(&mut self, x: f32, y: f32) {
        let hit = self
            .chat
            .as_ref()
            .and_then(|c| c.hits.iter().find(|h| h.contains(x, y)).map(|h| h.id));
        if let Some(act) = hit {
            match act {
                ChatHit::Close => self.toggle_chat_window(),
                ChatHit::Send => {
                    // 修复 P1 #7：点击发送按钮与 Enter 共用 IME 组字保护，防止截断未上屏拼音
                    if self.chat.as_ref().map(|c| c.ime_composing).unwrap_or(false) {
                        return;
                    }
                    let msg = self.chat.as_ref().map(|c| c.draft.clone()).unwrap_or_default();
                    self.send_chat_message(msg, true);
                }
                ChatHit::WriteBack => self.write_back_from_chat(),
                ChatHit::QuickPrompt(i) => {
                    let prompt = match i {
                        0 => "请帮我润色刚才那句输入法体验评价",
                        1 => "Gemini猫猫真的超级好看又可爱！",
                        _ => "汇报一下当前原生渲染的速度、延迟和内存吧",
                    };
                    self.send_chat_message(prompt.to_string(), false);
                }
            }
        }
    }

    fn sync_candidate_anchor(&mut self) {
        unsafe {
            let stage_dpi = GetDpiForWindow(self.stage_hwnd).max(96) as f32;
            let stage_scale = stage_dpi / 96.0;
            let cand_dpi = GetDpiForWindow(self.cand_hwnd).max(96) as f32;
            let cand_scale = cand_dpi / 96.0;

            let (card_w, card_h, show_cat) = self
                .cand_layout
                .as_ref()
                .map(|l| (l.card_w, l.card_h, l.show_cat))
                .unwrap_or((420.0, 70.0, self.show_cat));
            let top_m = cand_top_margin(show_cat);
            let total_w_px = ((card_w + CAND_PAD_L + CAND_PAD_R) * cand_scale).ceil() as i32;
            let total_h_px = ((card_h + 8.0 + top_m + CAND_PAD_B) * cand_scale).ceil() as i32;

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
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                }
            };

            let pad_l_px = (CAND_PAD_L * cand_scale).round() as i32;
            let top_m_px = ((top_m + 8.0) * cand_scale).round() as i32;
            let gap_below = (28.0 * cand_scale).round() as i32;
            let card_h_px = (card_h * cand_scale).ceil() as i32;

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

    fn process_events(&mut self) {
        while let Some(ev) = EVENT_QUEUE.with(|q| q.borrow_mut().pop_front()) {
            match ev {
                UiEvent::StageSize { w_px, h_px, dpi, minimized } => {
                    self.stage_minimized = minimized;
                    if minimized {
                        self.hide_candidate_window();
                        continue;
                    }
                    if w_px > 0 && h_px > 0 {
                        self.stage_w = w_px as f32 * 96.0 / dpi;
                        self.stage_h = h_px as f32 * 96.0 / dpi;
                        self.stage_bg_cache.invalidate();
                        if let Err(e) = self.stage_surface.resize(&self.core, w_px, h_px, dpi) {
                            let _ = self.try_recover_graphics(&e);
                        }
                        self.stage_dirty = true;
                        self.cand_dirty = true;
                    }
                }
                UiEvent::StageMove => {
                    self.sync_candidate_anchor();
                    if self.cand_visible {
                        self.cand_dirty = true;
                    }
                }
                UiEvent::StageEnterSizeMove => {
                    self.stage_in_sizemove = true;
                    self.hide_candidate_window();
                }
                UiEvent::StageExitSizeMove => {
                    self.stage_in_sizemove = false;
                    self.sync_candidate_anchor();
                    if !self.stage_minimized && self.app_active && (!self.code.is_empty() || self.inline_open) {
                        self.cand_dirty = true;
                    }
                }
                UiEvent::StageDpiChanged { dpi, suggested } => unsafe {
                    let _ = SetWindowPos(
                        self.stage_hwnd,
                        HWND::default(),
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let mut rc = RECT::default();
                    let _ = GetClientRect(self.stage_hwnd, &mut rc);
                    let w_px = (rc.right - rc.left).max(1) as u32;
                    let h_px = (rc.bottom - rc.top).max(1) as u32;
                    self.stage_w = w_px as f32 * 96.0 / dpi;
                    self.stage_h = h_px as f32 * 96.0 / dpi;
                    self.stage_bg_cache.invalidate();
                    if let Err(e) = self.stage_surface.resize(&self.core, w_px, h_px, dpi) {
                        let _ = self.try_recover_graphics(&e);
                    }
                    self.stage_dirty = true;
                    self.cand_dirty = true;
                },
                UiEvent::StageActivateApp(active) => {
                    self.app_active = active;
                    if !active {
                        self.space_guard.reset();
                        self.shift_tap_candidate = false;
                        self.hide_candidate_window();
                    } else if !self.stage_minimized {
                        self.cand_dirty = true;
                    }
                }
                UiEvent::StageKeyDown { vk, repeat, ctrl, alt, shift } => {
                    self.handle_stage_key(vk, repeat, ctrl, alt, shift);
                }
                UiEvent::StageKeyUp { vk } => {
                    if vk == VK_SPACE.0 {
                        self.space_guard.on_space_keyup();
                    }
                    if vk == VK_SHIFT.0 && self.shift_tap_candidate {
                        self.shift_tap_candidate = false;
                        self.toggle_lang();
                    }
                }
                UiEvent::StageChar { utf16 } => {
                    if let Some(ch) = self.stage_surrogate.push_utf16(utf16) {
                        self.handle_stage_char(ch);
                    }
                }
                UiEvent::StageClick { x_dip, y_dip } => self.handle_stage_click(x_dip, y_dip),
                UiEvent::StageWheel { delta } => {
                    let step = -(delta as f32 / 120.0) * 44.0;
                    self.doc.follow_caret = false;
                    self.doc.scroll_y = (self.doc.scroll_y + step).clamp(0.0, self.editor_max_scroll);
                    self.stage_dirty = true;
                }
                UiEvent::StageClose => {
                    self.running = false;
                    if let Some(chat) = self.chat.take() {
                        unsafe {
                            let _ = DestroyWindow(chat.hwnd);
                        }
                    }
                    unsafe {
                        let _ = DestroyWindow(self.cand_hwnd);
                        let _ = DestroyWindow(self.stage_hwnd);
                    }
                    break;
                }

                UiEvent::CandClick { x_dip, y_dip } => self.handle_cand_click(x_dip, y_dip),
                UiEvent::CandDpiChanged => {
                    self.cand_last_geom = (0, 0, 0, 0);
                    self.sync_candidate_anchor();
                    self.cand_dirty = true;
                }
                UiEvent::ChatClick { hwnd, x_dip, y_dip } => {
                    if self.chat.as_ref().map(|c| c.hwnd.0 as isize == hwnd).unwrap_or(false) {
                        self.handle_chat_click(x_dip, y_dip);
                    }
                }
                UiEvent::ChatImeComposing { hwnd, composing } => {
                    if let Some(chat) = &mut self.chat {
                        if chat.hwnd.0 as isize == hwnd {
                            chat.ime_composing = composing;
                        }
                    }
                }
                UiEvent::ChatKeyDown { hwnd, vk } => {
                    if !self.chat.as_ref().map(|c| c.hwnd.0 as isize == hwnd).unwrap_or(false) {
                        continue;
                    }
                    let composing = self.chat.as_ref().map(|c| c.ime_composing).unwrap_or(false);
                    if composing {
                        continue;
                    }
                    if vk == VK_ESCAPE.0 {
                        self.toggle_chat_window();
                    } else if vk == VK_BACK.0 {
                        if let Some(c) = &mut self.chat {
                            if c.draft.pop().is_some() {
                                self.chat_dirty = true;
                            }
                        }
                    } else if vk == VK_RETURN.0 {
                        let msg = self.chat.as_ref().map(|c| c.draft.clone()).unwrap_or_default();
                        self.send_chat_message(msg, true);
                    }
                }
                UiEvent::ChatChar { hwnd, utf16 } => {
                    if let Some(c) = &mut self.chat {
                        if c.hwnd.0 as isize == hwnd {
                            if let Some(ch) = c.surrogate.push_utf16(utf16) {
                                if !ch.is_control() {
                                    c.draft.push(ch);
                                    self.chat_dirty = true;
                                }
                            }
                        }
                    }
                }
                UiEvent::ChatWheel { hwnd, delta } => {
                    if let Some(c) = &mut self.chat {
                        if c.hwnd.0 as isize == hwnd {
                            let step = -(delta as f32 / 120.0) * 38.0;
                            c.auto_scroll_bottom = false;
                            c.scroll_y = (c.scroll_y + step).clamp(0.0, c.max_scroll_y);
                            self.chat_dirty = true;
                        }
                    }
                }
                UiEvent::ChatDpiChanged { hwnd, dpi, suggested } => {
                    if let Some(c) = &mut self.chat {
                        if c.hwnd.0 as isize == hwnd {
                            unsafe {
                                let _ = SetWindowPos(
                                    c.hwnd,
                                    HWND::default(),
                                    suggested.left,
                                    suggested.top,
                                    suggested.right - suggested.left,
                                    suggested.bottom - suggested.top,
                                    SWP_NOZORDER | SWP_NOACTIVATE,
                                );
                            }
                            let w_px = (suggested.right - suggested.left).max(1) as u32;
                            let h_px = (suggested.bottom - suggested.top).max(1) as u32;
                            c.width = w_px as f32 * 96.0 / dpi;
                            c.height = h_px as f32 * 96.0 / dpi;
                            if let Err(e) = c.surface.resize(&self.core, w_px, h_px, dpi) {
                                let _ = self.try_recover_graphics(&e);
                            }
                            self.chat_dirty = true;
                        }
                    }
                }
                UiEvent::ChatCloseRequest { hwnd } => {
                    if self.chat.as_ref().map(|c| c.hwnd.0 as isize == hwnd).unwrap_or(false) {
                        self.toggle_chat_window();
                    }
                }
                UiEvent::ChatDestroyed { hwnd } => {
                    if self.chat.as_ref().map(|c| c.hwnd.0 as isize == hwnd).unwrap_or(false) {
                        self.chat = None;
                        CHAT_IME_COMPOSING.with(|c| *c.borrow_mut() = false);
                        CHAT_HIT_SNAPSHOT.with(|s| *s.borrow_mut() = HitRegionSnapshot::default());
                        self.stage_dirty = true;
                    }
                }
            }
        }
    }

    fn hide_candidate_window(&mut self) {
        if self.cand_visible {
            unsafe {
                let _ = ShowWindow(self.cand_hwnd, SW_HIDE);
            }
            self.cand_visible = false;
            CAND_HIT_SNAPSHOT.with(|s| *s.borrow_mut() = HitRegionSnapshot::default());
        }
    }

    fn try_recover_graphics(&mut self, err: &windows::core::Error) -> bool {
        if !(is_recreate_target_error(err) || is_device_lost_error(err)) {
            return false;
        }
        let now = Instant::now();
        self.gfx_fail_count = self.gfx_fail_count.saturating_add(1);
        if self.gfx_fail_count > 3 {
            self.gfx_backoff_until = Some(now + Duration::from_secs(5));
            self.telemetry.status_line = "图形设备连续重置失败，已暂停重绘等待恢复".to_string();
            return false;
        }
        self.gfx_backoff_until = Some(now + Duration::from_millis(500));

        let Ok(new_core) = GpuCore::new() else { return false; };
        let Ok(new_fonts) = Fonts::new(&new_core) else { return false; };

        let stage_dpi = unsafe { GetDpiForWindow(self.stage_hwnd).max(96) as f32 };
        let mut rc = RECT::default();
        unsafe { let _ = GetClientRect(self.stage_hwnd, &mut rc); }
        let sw_px = (rc.right - rc.left).max(1) as u32;
        let sh_px = (rc.bottom - rc.top).max(1) as u32;
        let Ok(new_stage) = DCompSurface::new(&new_core, self.stage_hwnd, sw_px, sh_px, stage_dpi) else { return false; };

        let cand_dpi = unsafe { GetDpiForWindow(self.cand_hwnd).max(96) as f32 };
        let cw_px = self.cand_surface.width_px.max(64);
        let ch_px = self.cand_surface.height_px.max(64);
        let Ok(new_cand) = DCompSurface::new(&new_core, self.cand_hwnd, cw_px, ch_px, cand_dpi) else { return false; };
        let Ok(new_cand_sprites) = GpuSprites::upload(&new_cand.ctx, &self.assets) else { return false; };

        let rebuilt_chat = if let Some(chat) = &self.chat {
            let chat_dpi = unsafe { GetDpiForWindow(chat.hwnd).max(96) as f32 };
            let Ok(cs) = DCompSurface::new(&new_core, chat.hwnd, chat.surface.width_px.max(64), chat.surface.height_px.max(64), chat_dpi) else { return false; };
            let Ok(sp) = GpuSprites::upload(&cs.ctx, &self.assets) else { return false; };
            Some((cs, sp))
        } else {
            None
        };

        self.core = new_core;
        self.fonts = new_fonts;
        self.stage_surface = new_stage;
        self.stage_bg_cache.invalidate();
        self.cand_surface = new_cand;
        self.cand_sprites = new_cand_sprites;
        self.cand_geo_cache = FrameGeoCache::new();
        self.cand_last_geom = (0, 0, 0, 0);
        if let (Some(chat), Some((cs, sp))) = (&mut self.chat, rebuilt_chat) {
            chat.surface = cs;
            chat.sprites = sp;
            chat.geo_cache = FrameGeoCache::new();
        }
        self.recompute_page_ranges();
        self.rebuild_cand_layout(false);
        self.stage_dirty = true;
        self.cand_dirty = true;
        self.chat_dirty = self.chat.is_some();
        self.telemetry.status_line = "图形设备已热重建恢复 ✓".to_string();
        true
    }

    fn render_chat_if_dirty(&mut self) {
        if !self.chat_dirty {
            return;
        }
        let wb_state = self.chat_write_back_state();
        let theme = self.theme();
        let show_cat = self.show_cat;
        let mut draw_err: Option<windows::core::Error> = None;
        if let Some(chat) = &mut self.chat {
            if let Err(e) = chat.surface.ensure_bound() {
                draw_err = Some(e);
            } else {
                match draw_chat_window(
                    &chat.surface.ctx,
                    &self.core,
                    &chat.surface.brush,
                    &mut chat.geo_cache,
                    &self.fonts,
                    &chat.sprites,
                    &self.assets.cat_diecut_norm,
                    self.assets.cat_hair_tint,
                    &theme,
                    &self.quicksand,
                    &self.charm,
                    chat.surface.dpi_scale(),
                    chat.width,
                    chat.height,
                    show_cat,
                    &chat.messages,
                    &chat.draft,
                    chat.expr,
                    wb_state,
                    &chat.feedback_note,
                    chat.scroll_y,
                    chat.auto_scroll_bottom,
                ) {
                    Ok(res) => {
                        chat.hits = res.hits;
                        chat.scroll_y = res.scroll_y;
                        chat.max_scroll_y = res.max_scroll_y;
                        chat.auto_scroll_bottom = false;
                        CHAT_HIT_SNAPSHOT.with(|s| *s.borrow_mut() = res.hit_region);
                        match chat.surface.present(&self.core, 0) {
                            Ok(()) => {
                                self.chat_dirty = false;
                                self.gfx_fail_count = 0;
                            }
                            Err(e) => draw_err = Some(e),
                        }
                    }
                    Err(e) => draw_err = Some(e),
                }
            }
        } else {
            self.chat_dirty = false;
        }
        if let Some(e) = draw_err {
            if !self.try_recover_graphics(&e) {
                self.chat_dirty = false;
            }
        }
    }

    fn next_wait_timeout_ms(&self) -> u32 {
        let now = Instant::now();
        let mut earliest: Option<Instant> = None;
        if let Some((_, until, _)) = self.transient_expr {
            if until > now {
                earliest = Some(until);
            }
        }
        if let Some((due, _)) = self.demo_queue.front() {
            earliest = Some(match earliest {
                Some(e) => e.min(*due),
                None => *due,
            });
        }
        if let Some(backoff) = self.gfx_backoff_until {
            if backoff > now {
                earliest = Some(match earliest {
                    Some(e) => e.min(backoff),
                    None => backoff,
                });
            }
        }
        match earliest {
            Some(t) => t.saturating_duration_since(now).as_millis().clamp(1, 5000) as u32,
            None => windows::Win32::System::Threading::INFINITE,
        }
    }

    fn tick_and_render(&mut self, force_dt: Option<f64>) -> bool {
        let now = Instant::now();
        let dt = force_dt.unwrap_or_else(|| (now - self.last_frame).as_secs_f64().clamp(0.001, 0.05));
        self.last_frame = now;

        while let Some((due, _)) = self.demo_queue.front() {
            if now >= *due {
                let (_, step) = self.demo_queue.pop_front().unwrap();
                match step {
                    DemoStep::TypeCode(c) => self.append_composing_char(c, false),
                    DemoStep::MoveNext => self.select_index(self.selected + 1),
                    DemoStep::Commit => self.commit_candidate(self.selected),
                    DemoStep::ToggleInline => self.toggle_inline(),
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

        if self.stage_minimized || (!self.app_active && self.chat.is_none()) {
            return false;
        }
        if self.gfx_backoff_until.map_or(false, |t| now < t) {
            return false;
        }

        let slider_moving = self.slider_x.step(dt) | self.slider_w.step(dt);
        let morph_moving = self.card_w_spring.step(dt) | self.card_h_spring.step(dt);
        let charm_moving = self.charm.step(dt);
        let qs_moving = self.quicksand.step(dt);
        let animating = slider_moving | morph_moving | charm_moving | qs_moving;

        if animating {
            self.cand_dirty = true;
            if self.chat.is_some() && (charm_moving || qs_moving) {
                self.chat_dirty = true;
            }
            self.telemetry.is_idle = false;
            self.telemetry.fps = (1.0 / dt).min(240.0);
        } else if !self.telemetry.is_idle {
            self.telemetry.is_idle = true;
            self.telemetry.fps = 0.0;
            self.telemetry.mem_mib = current_memory_mib();
            self.stage_dirty = true;
            self.cand_dirty = true;
        }

        let draw_start = Instant::now();
        let theme = self.theme();

        if self.stage_dirty {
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
                    self.english_mode,
                    self.show_cat,
                    self.inline_open,
                    self.chat.is_some(),
                    &self.telemetry,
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

        if self.cand_dirty {
            let should_show =
                self.app_active && !self.stage_in_sizemove && (!self.code.is_empty() || self.inline_open);
            if !should_show {
                self.hide_candidate_window();
                self.cand_dirty = false;
            } else if let Some(layout) = self.cand_layout.clone() {
                let dpi = unsafe { GetDpiForWindow(self.cand_hwnd).max(96) as f32 };
                let top_m = cand_top_margin(layout.show_cat);
                let morph_w = self.card_w_spring.pos as f32;
                let morph_h = self.card_h_spring.pos as f32;
                let surface_card_w = layout.card_w.max(morph_w);
                let surface_card_h = layout.card_h.max(morph_h);
                let total_w_dip = surface_card_w + CAND_PAD_L + CAND_PAD_R;
                let total_h_dip = surface_card_h + 8.0 + top_m + CAND_PAD_B;
                let px_w = (total_w_dip * dpi / 96.0).ceil() as u32;
                let px_h = (total_h_dip * dpi / 96.0).ceil() as u32;

                let page_txt = self.page_badge();
                let (p_start, p_end) = self.page_ranges.get(self.page).copied().unwrap_or((0, 0));
                let page_items: &[CandidateItem] = if p_start < p_end && p_end <= self.candidates.len() {
                    &self.candidates[p_start..p_end]
                } else {
                    &[]
                };
                let inline_header = self
                    .inline_snapshot
                    .as_ref()
                    .map(|s| s.header.as_str())
                    .unwrap_or("");
                let inline_items: &[InlineOption] = self
                    .inline_snapshot
                    .as_ref()
                    .map(|s| s.items.as_slice())
                    .unwrap_or(&[]);
                let expr = self.current_expr();

                let cand_res = self
                    .cand_surface
                    .resize(&self.core, px_w, px_h, dpi)
                    .and_then(|()| self.cand_surface.ensure_bound())
                    .and_then(|()| {
                        let hit_reg = draw_candidate_window(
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
                            &self.quicksand,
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
                            self.inline_open,
                            self.inline_action,
                            inline_header,
                            inline_items,
                            expr,
                        )?;
                        self.cand_surface
                            .present(&self.core, if animating { 1 } else { 0 })?;
                        Ok(hit_reg)
                    });
                match cand_res {
                    Ok(hit_reg) => {
                        self.committed_layout = Some(layout);
                        CAND_HIT_SNAPSHOT.with(|s| *s.borrow_mut() = hit_reg);
                        let geom = (self.cand_screen_x, self.cand_screen_y, px_w, px_h);
                        if geom != self.cand_last_geom || !self.cand_visible {
                            let pos_ok = unsafe {
                                SetWindowPos(
                                    self.cand_hwnd,
                                    HWND_TOP,
                                    geom.0,
                                    geom.1,
                                    geom.2 as i32,
                                    geom.3 as i32,
                                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                                )
                                .is_ok()
                            };
                            if pos_ok {
                                if !self.cand_visible {
                                    unsafe {
                                        let _ = ShowWindow(self.cand_hwnd, SW_SHOWNOACTIVATE);
                                    }
                                    self.cand_visible = true;
                                }
                                self.cand_last_geom = geom;
                            }
                        }
                        self.cand_dirty = false;
                        self.gfx_fail_count = 0;
                    }
                    Err(e) => {
                        if !self.try_recover_graphics(&e) {
                            self.cand_dirty = false;
                        }
                        return false;
                    }
                }
            }
        }

        self.render_chat_if_dirty();

        let elapsed_ms = draw_start.elapsed().as_secs_f64() * 1000.0;
        if elapsed_ms > 0.01 {
            self.telemetry.frame_ms = elapsed_ms;
        }
        animating
    }

    fn capture_composite(&mut self, out_path: &PathBuf) -> Result<(), String> {
        for _ in 0..2 {
            self.stage_dirty = true;
            self.cand_dirty = true;
            self.chat_dirty = self.chat.is_some();
            self.tick_and_render(Some(0.016));
        }

        let (sw, sh, mut base) = self
            .stage_surface
            .capture_rgba(&self.core)
            .map_err(|e| format!("capture stage failed: {e:?}"))?;

        let mut origin = POINT { x: 0, y: 0 };
        unsafe {
            let _ = ClientToScreen(self.stage_hwnd, &mut origin);
        }

        if self.cand_visible {
            let (cw, ch, cand_rgba) = self
                .cand_surface
                .capture_rgba(&self.core)
                .map_err(|e| format!("capture candidate failed: {e:?}"))?;
            let ox = self.cand_screen_x - origin.x;
            let oy = self.cand_screen_y - origin.y;
            alpha_composite(&mut base, sw, sh, &cand_rgba, cw, ch, ox, oy);
        }

        if let Some(chat) = &self.chat {
            let mut rc = RECT::default();
            unsafe {
                let _ = GetWindowRect(chat.hwnd, &mut rc);
            }
            let (cw, ch, chat_rgba) = chat
                .surface
                .capture_rgba(&self.core)
                .map_err(|e| format!("capture chat failed: {e:?}"))?;
            alpha_composite(&mut base, sw, sh, &chat_rgba, cw, ch, rc.left - origin.x, rc.top - origin.y);
        }

        save_rgba_png(out_path, sw, sh, &base)
    }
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

unsafe extern "system" fn stage_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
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
        WM_SYSKEYDOWN => {
            let vk = wp.0 as u16;
            let alt = is_key_down(VK_MENU.0);
            if alt && (vk == b'C' as u16 || vk == b'Q' as u16) {
                let repeat = (lp.0 & (1 << 30)) != 0;
                push_event(UiEvent::StageKeyDown {
                    vk,
                    repeat,
                    ctrl: is_key_down(VK_CONTROL.0),
                    alt,
                    shift: is_key_down(VK_SHIFT.0),
                });
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_KEYUP => {
            push_event(UiEvent::StageKeyUp { vk: wp.0 as u16 });
            LRESULT(0)
        }
        WM_CHAR => {
            push_event(UiEvent::StageChar { utf16: wp.0 as u16 });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x_dip = loword_i16(lp.0 as usize) as f32 * 96.0 / dpi;
            let y_dip = hiword_i16(lp.0 as usize) as f32 * 96.0 / dpi;
            push_event(UiEvent::StageClick { x_dip, y_dip });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = hiword_i16(wp.0);
            push_event(UiEvent::StageWheel { delta });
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
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn cand_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: loword_i16(lp.0 as usize) as i32,
                y: hiword_i16(lp.0 as usize) as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x = pt.x as f32 * 96.0 / dpi;
            let y = pt.y as f32 * 96.0 / dpi;
            let opaque = CAND_HIT_SNAPSHOT.with(|s| s.borrow().hits_opaque(x, y));
            if opaque {
                LRESULT(HTCLIENT as isize)
            } else {
                LRESULT(HTTRANSPARENT as isize)
            }
        }
        WM_LBUTTONDOWN => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x_dip = loword_i16(lp.0 as usize) as f32 * 96.0 / dpi;
            let y_dip = hiword_i16(lp.0 as usize) as f32 * 96.0 / dpi;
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

unsafe extern "system" fn chat_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: loword_i16(lp.0 as usize) as i32,
                y: hiword_i16(lp.0 as usize) as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x = pt.x as f32 * 96.0 / dpi;
            let y = pt.y as f32 * 96.0 / dpi;
            let res = CHAT_HIT_SNAPSHOT.with(|s| {
                let r = s.borrow();
                if !r.hits_opaque(x, y) {
                    HTTRANSPARENT as isize
                } else if r.hits_drag_caption(x, y) {
                    HTCAPTION as isize
                } else {
                    HTCLIENT as isize
                }
            });
            LRESULT(res)
        }
        WM_LBUTTONDOWN => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x_dip = loword_i16(lp.0 as usize) as f32 * 96.0 / dpi;
            let y_dip = hiword_i16(lp.0 as usize) as f32 * 96.0 / dpi;
            push_event(UiEvent::ChatClick { hwnd: hwnd.0 as isize, x_dip, y_dip });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = hiword_i16(wp.0);
            push_event(UiEvent::ChatWheel { hwnd: hwnd.0 as isize, delta });
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            CHAT_IME_COMPOSING.with(|c| *c.borrow_mut() = true);
            push_event(UiEvent::ChatImeComposing { hwnd: hwnd.0 as isize, composing: true });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_IME_ENDCOMPOSITION => {
            CHAT_IME_COMPOSING.with(|c| *c.borrow_mut() = false);
            push_event(UiEvent::ChatImeComposing { hwnd: hwnd.0 as isize, composing: false });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_KEYDOWN => {
            let ime_busy = CHAT_IME_COMPOSING.with(|c| *c.borrow());
            if ime_busy {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            let vk = wp.0 as u16;
            if vk == VK_ESCAPE.0 || vk == VK_BACK.0 || vk == VK_RETURN.0 {
                push_event(UiEvent::ChatKeyDown { hwnd: hwnd.0 as isize, vk });
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_CHAR => {
            push_event(UiEvent::ChatChar { hwnd: hwnd.0 as isize, utf16: wp.0 as u16 });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = hiword_u16(wp.0).max(96) as f32;
            let suggested = *(lp.0 as *const RECT);
            push_event(UiEvent::ChatDpiChanged { hwnd: hwnd.0 as isize, dpi, suggested });
            LRESULT(0)
        }
        WM_CLOSE => {
            push_event(UiEvent::ChatCloseRequest { hwnd: hwnd.0 as isize });
            LRESULT(0)
        }
        WM_NCDESTROY => {
            push_event(UiEvent::ChatDestroyed { hwnd: hwnd.0 as isize });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn register_classes() -> Result<(), String> {
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e:?}"))?;
        let cursor = LoadCursorW(None, IDC_ARROW).map_err(|e| format!("LoadCursorW: {e:?}"))?;
        for (name, proc) in [
            (STAGE_CLASS, stage_wnd_proc as unsafe extern "system" fn(_, _, _, _) -> _),
            (CAND_CLASS, cand_wnd_proc as _),
            (CHAT_CLASS, chat_wnd_proc as _),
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

/// 自动化抓拍「汽水晴空 · Soda Sky」主题 4 张官方实机展示图
fn run_screenshot_suite(app: &mut App, dir: PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(&dir).map_err(|e| format!("create screenshot dir: {e}"))?;

    // 1. 日间「汽水晴空 · 晶透流沙立牌」
    app.craft = CraftStyle::CrystalAcrylic;
    app.mode = ColorMode::Light;
    app.show_cat = true;
    app.inline_open = false;
    app.code = "weishenme".to_string();
    app.refresh_query(true);
    app.kick_physics(1.0, 1.1);
    for _ in 0..8 {
        app.tick_and_render(Some(0.012));
    }
    app.capture_composite(&dir.join("soda_sky_light.png"))?;

    // 2. 深夜「暮海极光 · 晶透流沙立牌」（液态胶囊滑动中，零死黑）
    app.mode = ColorMode::Dark;
    app.code = "gemini".to_string();
    app.refresh_query(true);
    app.select_index(1);
    for _ in 0..14 {
        app.tick_and_render(Some(0.010));
    }
    app.capture_composite(&dir.join("twilight_aurora_dark.png"))?;

    // 3. 深夜「暮海极光」+ 就地润色面板展开
    app.code = "wsm".to_string();
    app.inline_open = true;
    app.inline_action = InlineAction::Polish;
    app.refresh_query(true);
    app.kick_physics(1.0, 1.0);
    for _ in 0..8 {
        app.tick_and_render(Some(0.012));
    }
    app.capture_composite(&dir.join("twilight_aurora_inline.png"))?;

    // 4. 日间「汽水晴空」+ 独立破框猫猫聊天窗并排实拍
    app.mode = ColorMode::Light;
    app.inline_open = false;
    app.doc = TextDoc::new("星光输入法 · 汽水晴空 + 独立猫猫聊天窗：\n试打：");
    app.code = "maomao".to_string();
    app.refresh_query(true);
    app.tick_and_render(Some(0.016));
    app.toggle_chat_window();
    app.send_chat_message("清新的渐变配色好惊艳，完全不单调啦！".to_string(), true);
    for _ in 0..6 {
        app.tick_and_render(Some(0.012));
    }
    app.capture_composite(&dir.join("soda_sky_chat.png"))?;

    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let screenshot_dir: Option<PathBuf> = args
        .windows(2)
        .find(|w| w[0] == "--screenshot")
        .map(|w| PathBuf::from(&w[1]));

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    if let Err(e) = register_classes() {
        show_startup_error(&e);
        std::process::exit(1);
    }

    let (stage_hwnd, cand_hwnd) = unsafe {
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

        let cand_hwnd = match CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
            CAND_CLASS,
            w!("StarlightCand"),
            WS_POPUP,
            0,
            0,
            520,
            190,
            stage_hwnd,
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
        (stage_hwnd, cand_hwnd)
    };

    let mut app = match App::new(stage_hwnd, cand_hwnd) {
        Ok(a) => a,
        Err(e) => {
            unsafe {
                let _ = DestroyWindow(cand_hwnd);
                let _ = DestroyWindow(stage_hwnd);
            }
            show_startup_error(&e);
            std::process::exit(1);
        }
    };

    app.tick_and_render(Some(0.016));
    unsafe {
        let _ = ShowWindow(stage_hwnd, SW_SHOW);
        let _ = SetFocus(stage_hwnd);
    }

    if let Some(dir) = screenshot_dir {
        let res = run_screenshot_suite(&mut app, dir);
        if let Some(chat) = app.chat.take() {
            unsafe {
                let _ = DestroyWindow(chat.hwnd);
            }
        }
        unsafe {
            let _ = DestroyWindow(cand_hwnd);
            let _ = DestroyWindow(stage_hwnd);
        }
        if let Err(e) = res {
            eprintln!("screenshot suite failed: {e}");
            std::process::exit(2);
        }
        return;
    }

    unsafe {
        let mut msg = MSG::default();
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
            let moving = app.tick_and_render(None);
            let in_backoff = app.gfx_backoff_until.map_or(false, |t| Instant::now() < t);
            let has_drawable_work = !app.stage_minimized
                && !in_backoff
                && (app.app_active || app.chat.is_some())
                && (moving || app.stage_dirty || app.cand_dirty || app.chat_dirty);
            if !has_drawable_work {
                let timeout = app.next_wait_timeout_ms();
                let _ = MsgWaitForMultipleObjects(None, false, timeout, QS_ALLINPUT);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_commit_never_inserts_trailing_space() {
        let mut guard = SpaceCharGuard::default();
        let mut doc = TextDoc::new("");

        // 模拟组词态按下 Space 上屏「为什么」并标记吞掉随后的 WM_CHAR(' ')
        assert!(!guard.on_space_keydown(false));
        doc.insert_str("为什么");
        guard.mark_space_consumed();

        // 紧随其后 TranslateMessage 派生的 WM_CHAR(' ') 必须被吞掉
        assert!(guard.should_swallow_char(' '));
        assert_eq!(doc.text, "为什么");

        // 长按空格触发 auto-repeat：必须继续抑制 keydown 与伴生 WM_CHAR(' ')
        assert!(guard.on_space_keydown(true));
        assert!(guard.should_swallow_char(' '));
        assert_eq!(doc.text, "为什么");

        // 松开空格后（WM_KEYUP），下一轮空闲态再按 Space，必须正常允许输入空格！
        guard.on_space_keyup();
        assert!(!guard.on_space_keydown(false));
        assert!(!guard.should_swallow_char(' '));
        doc.insert_str(" ");
        assert_eq!(doc.text, "为什么 ");

        // 失焦 reset 也必须清空残留抑制态
        guard.mark_space_consumed();
        guard.reset();
        assert!(!guard.should_swallow_char(' '));
    }
}
