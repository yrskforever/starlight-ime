use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_ALIASED,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, IDWriteTextLayout, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE,
};

use crate::assets::Expression;
use crate::charm_physics::{PendulumCharm, QuicksandChamber};
use crate::dcomp::{
    draw_bitmap_rect, draw_text, draw_text_tabular, fill_dot, fill_dot_grad, fill_radial_glow,
    fill_rect_b, fill_rect_grad, fill_rrect, fill_rrect_grad, rect, stroke_hairline_line,
    stroke_rrect_grad, stroke_rrect_optical_bevel, stroke_rrect_px, GpuCore, GpuSprites,
    StageBgCache,
};
use crate::editor::TextDoc;
use crate::frame_geo::{
    draw_crystal_acrylic_overlay, draw_crystal_acrylic_underlay, draw_v7_selected_pill,
    FrameGeoCache, HitRegionSnapshot, R_PILL,
};
use crate::ime_engine::{CandidateItem, InlineAction, InlineOption};
use crate::theme::{ColorMode, CraftStyle, ThemeTokens};

pub const TOP_PEEK_DIP: f32 = 66.0;
pub const TOP_TAB_DIP: f32 = 30.0;
pub const CAND_PAD_L: f32 = 14.0;
pub const CAND_PAD_R: f32 = 34.0; // 给右侧摆动猫爪吊卡 / 蝴蝶结飘带 / 金铃留足空间
pub const CAND_PAD_B: f32 = 44.0; // 给底部摆动金铃丝穗 / 吊卡留足空间

pub fn cand_top_margin(show_cat: bool) -> f32 {
    if show_cat {
        TOP_PEEK_DIP
    } else {
        TOP_TAB_DIP
    }
}

pub struct FontPack {
    pub display_title: IDWriteTextFormat,
    pub editor: IDWriteTextFormat,
    pub hud: IDWriteTextFormat,
    pub button: IDWriteTextFormat,
    pub candidate: IDWriteTextFormat,
    pub candidate_sel: IDWriteTextFormat,
    pub index: IDWriteTextFormat,
    pub code: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    pub small_bold: IDWriteTextFormat,
    pub chat_body: IDWriteTextFormat,
    pub active_font_label: String,
}

/// 端正清雅现代字体体系：思源黑体（Noto Sans SC）+ Cascadia Mono (tnum)
pub struct Fonts {
    pub crystal: FontPack,
}

impl Fonts {
    pub fn for_style(&self, style: CraftStyle) -> &FontPack {
        match style {
            CraftStyle::CrystalAcrylic => &self.crystal,
        }
    }

    pub fn new(core: &GpuCore) -> windows::core::Result<Self> {
        let crystal = FontPack::build(
            core,
            "Noto Sans SC",
            false,
            "Noto Sans SC",
            false,
            "Cascadia Mono",
            "Noto Sans SC 思源黑体 + tnum",
        )?;
        Ok(Self { crystal })
    }
}

impl FontPack {
    fn build(
        core: &GpuCore,
        disp: &str,
        disp_priv: bool,
        body: &str,
        body_priv: bool,
        mono: &str,
        label: &str,
    ) -> windows::core::Result<Self> {
        Ok(Self {
            display_title: core.make_text_format(
                disp,
                disp_priv,
                16.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                true,
            )?,
            editor: core.make_text_format(
                body,
                body_priv,
                19.0,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                true,
                false,
            )?,
            hud: core.make_text_format(
                mono,
                false,
                11.5,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                true,
            )?,
            button: core.make_text_format(
                body,
                body_priv,
                12.5,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                true,
            )?,
            candidate: core.make_text_format(
                body,
                body_priv,
                16.5,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                true,
            )?,
            candidate_sel: core.make_text_format(
                body,
                body_priv,
                16.8,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                true,
            )?,
            index: core.make_text_format(
                mono,
                false,
                11.0,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                false,
            )?,
            code: core.make_text_format(
                mono,
                false,
                12.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                true,
            )?,
            small: core.make_text_format(
                body,
                body_priv,
                12.0,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                true,
            )?,
            small_bold: core.make_text_format(
                body,
                body_priv,
                12.0,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                true,
            )?,
            chat_body: core.make_text_format(
                body,
                body_priv,
                13.5,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                true,
                false,
            )?,
            active_font_label: label.to_string(),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct HitRect<T: Copy> {
    pub r: D2D_RECT_F,
    pub id: T,
}

impl<T: Copy> HitRect<T> {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.r.left && x <= self.r.right && y >= self.r.top && y <= self.r.bottom
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StageBtn {
    ToggleMode,
    TogglePeekCat,
    ToggleLang,
    ToggleInline,
    ToggleChat,
    DemoType,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CandHit {
    Candidate(usize),
    InlineTab(InlineAction),
    InlineResult(usize),
    OpenChat,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChatHit {
    Close,
    Send,
    WriteBack,
    QuickPrompt(usize),
}

#[derive(Clone, Debug)]
pub struct Telemetry {
    pub query_us: f64,
    pub frame_ms: f64,
    pub fps: f64,
    pub is_idle: bool,
    pub mem_mib: f64,
    pub status_line: String,
    pub query_revision: u64,
}

#[derive(Clone, Debug)]
pub struct CandidateLayout {
    pub card_w: f32,
    pub card_h: f32,
    pub show_cat: bool,
    pub tab_w: f32,
    pub cat_cx: f32,
    pub visible_count: usize,
    pub item_rects: Vec<D2D_RECT_F>,
    pub hits: Vec<HitRect<CandHit>>,
    pub query_revision: u64,
}

/// 动态宽度感知分页（修复 P1 #1：按真实排版宽度生成每页 [start, end)，每页最多 max_per_page 项，永不跳词！）
pub fn compute_candidate_pages(
    core: &GpuCore,
    fonts: &Fonts,
    style: CraftStyle,
    candidates: &[CandidateItem],
    max_per_page: usize,
) -> Vec<(usize, usize)> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let fp = fonts.for_style(style);
    let left_pad = 18.0_f32;
    let right_reserve = 68.0_f32;
    let max_card_w: f32 = 596.0;
    let max_cand_right = max_card_w - right_reserve - 6.0;

    let mut pages = Vec::new();
    let mut start = 0usize;
    while start < candidates.len() {
        let mut x = left_pad;
        let mut count = 0usize;
        let end_limit = (start + max_per_page).min(candidates.len());
        let page_len = end_limit - start;
        for cand in &candidates[start..end_limit] {
            let (tw, _) = core.measure_text(&cand.text, &fp.candidate_sel, 210.0, 32.0);
            let max_item_w = if page_len <= 2 { 250.0 } else { 180.0 };
            let w = (tw.min(max_item_w) + 40.0).max(64.0);
            let w = (w / 4.0).ceil() * 4.0;
            if count > 0 && x + w > max_cand_right {
                break;
            }
            let clamped_w = w.min((max_cand_right - x).max(60.0));
            x += clamped_w + 5.0;
            count += 1;
        }
        let step = count.max(1);
        pages.push((start, start + step));
        start += step;
    }
    pages
}

pub fn compute_candidate_layout(
    core: &GpuCore,
    fonts: &Fonts,
    style: CraftStyle,
    display_code: &str,
    candidates: &[CandidateItem],
    show_cat: bool,
    inline_open: bool,
    inline_action: InlineAction,
    inline_items: &[InlineOption],
    query_revision: u64,
) -> CandidateLayout {
    let fp = fonts.for_style(style);
    let left_pad = 18.0_f32;
    let right_reserve = 62.0_f32;
    let max_card_w: f32 = 596.0;
    let max_cand_right = max_card_w - right_reserve - 6.0;

    let item_top = match style {
        CraftStyle::CrystalAcrylic => 11.5,
    };
    let item_bot = item_top + 34.0;

    let mut item_rects = Vec::with_capacity(candidates.len());
    let mut hits = Vec::new();
    let mut x = left_pad;
    let mut visible_count = 0usize;

    for (i, cand) in candidates.iter().enumerate() {
        let (tw, _) = core.measure_text(&cand.text, &fp.candidate_sel, 210.0, 32.0);
        let max_item_w = if candidates.len() <= 2 { 250.0 } else { 180.0 };
        let w = (tw.min(max_item_w) + 40.0).max(64.0);
        let w = (w / 4.0).ceil() * 4.0;
        if i > 0 && x + w > max_cand_right {
            break;
        }
        let clamped_w = w.min((max_cand_right - x).max(60.0));
        let r = rect(x, item_top, x + clamped_w, item_bot);
        item_rects.push(r);
        hits.push(HitRect {
            r,
            id: CandHit::Candidate(i),
        });
        x += clamped_w + 5.0;
        visible_count += 1;
    }

    let min_w = if inline_open { 520.0 } else { 408.0 };
    let natural_w = if visible_count == 0 {
        min_w
    } else {
        (x + right_reserve).max(min_w)
    };
    let card_w = natural_w.min(max_card_w);

    let tab_text = if display_code.is_empty() {
        "就地润色"
    } else {
        display_code
    };
    let (cw, _) = core.measure_text(tab_text, &fp.code, 220.0, 22.0);
    let tab_w = (cw + 28.0).clamp(96.0, (card_w - 170.0).max(110.0));
    let cat_cx = match style {
        CraftStyle::CrystalAcrylic => card_w - 72.0,
    };

    // 底部给水晶流沙槽留足呼吸空间
    let mut card_h = match style {
        CraftStyle::CrystalAcrylic => 69.0,
    };
    if inline_open {
        let inline_right = card_w - 20.0;
        card_h += 128.0;

        let tab_y = 66.0;
        let mut tx = 20.0;
        for tab in InlineAction::ALL {
            let tw = 56.0;
            hits.push(HitRect {
                r: rect(tx, tab_y, tx + tw, tab_y + 24.0),
                id: CandHit::InlineTab(tab),
            });
            tx += tw + 6.0;
        }
        hits.push(HitRect {
            r: rect(inline_right - 80.0, tab_y, inline_right, tab_y + 24.0),
            id: CandHit::OpenChat,
        });

        let list_y = 114.0;
        let content_w = (inline_right - 20.0).max(240.0);
        if inline_action == InlineAction::Kaomoji {
            let cols = 3;
            let cell_w = (content_w - (cols as f32 - 1.0) * 6.0) / cols as f32;
            for (idx, _) in inline_items.iter().take(6).enumerate() {
                let col = (idx % cols) as f32;
                let row = (idx / cols) as f32;
                let rx = 20.0 + col * (cell_w + 6.0);
                let ry = list_y + row * 31.0;
                hits.push(HitRect {
                    r: rect(rx, ry, rx + cell_w, ry + 26.0),
                    id: CandHit::InlineResult(idx),
                });
            }
        } else if inline_action == InlineAction::Command {
            let cell_w = (content_w - 6.0) / 2.0;
            for (idx, _) in inline_items.iter().take(4).enumerate() {
                let col = (idx % 2) as f32;
                let row = (idx / 2) as f32;
                let rx = 20.0 + col * (cell_w + 6.0);
                let ry = list_y + row * 32.0;
                hits.push(HitRect {
                    r: rect(rx, ry, rx + cell_w, ry + 27.0),
                    id: CandHit::InlineResult(idx),
                });
            }
        } else {
            for (idx, _) in inline_items.iter().take(2).enumerate() {
                let ry = list_y + (idx as f32) * 32.0;
                hits.push(HitRect {
                    r: rect(20.0, ry, inline_right, ry + 27.0),
                    id: CandHit::InlineResult(idx),
                });
            }
        }
    }

    CandidateLayout {
        card_w,
        card_h,
        show_cat,
        tab_w,
        cat_cx,
        visible_count,
        item_rects,
        hits,
        query_revision,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_candidate_window(
    ctx: &ID2D1DeviceContext,
    core: &GpuCore,
    brush: &ID2D1SolidColorBrush,
    geo_cache: &mut FrameGeoCache,
    fonts: &Fonts,
    sprites: &GpuSprites,
    cat_diecut_norm: &[(f32, f32)],
    cat_hair_tint: [f32; 3],
    theme: &ThemeTokens,
    layout: &CandidateLayout,
    quicksand: &QuicksandChamber,
    charm: &PendulumCharm,
    scale: f32,
    display_code: &str,
    page_text: &str,
    candidates: &[CandidateItem],
    slider_x: f32,
    slider_w: f32,
    slider_vel_x: f32,
    morph_w: f32,
    morph_h: f32,
    inline_open: bool,
    inline_action: InlineAction,
    inline_header: &str,
    inline_items: &[InlineOption],
    expr: Expression,
) -> windows::core::Result<HitRegionSnapshot> {
    let fp = fonts.for_style(theme.style);
    let top_margin = cand_top_margin(layout.show_cat);
    let ox = CAND_PAD_L;
    let oy = 8.0 + top_margin;
    let draw_w = morph_w.max(240.0);
    let draw_h = morph_h.max(54.0);
    let draw_cat_cx = (layout.cat_cx + (draw_w - layout.card_w)).max(120.0);
    let tab_x0 = 16.0_f32;
    let tab_h = 24.0_f32;

    let cached = geo_cache.get_or_build(
        &core.d2d_factory,
        theme.style,
        layout.show_cat,
        false,
        draw_w,
        draw_h,
        draw_cat_cx,
        cat_diecut_norm,
    )?;

    let mut hit_region = HitRegionSnapshot {
        card_l: ox,
        card_t: oy,
        card_r: ox + draw_w + 8.0,
        card_b: oy + draw_h + 6.0,
        tab: Some((ox + tab_x0, oy - tab_h, ox + tab_x0 + layout.tab_w, oy + 4.0)),
        cat: None,
        drag_bar: None,
        close_btn: None,
    };
    if layout.show_cat {
        let cat_left = ox + draw_cat_cx - 42.0;
        let cat_top = oy - 58.0;
        hit_region.cat = Some((cat_left, cat_top, cat_left + 84.0, oy + 6.0));
    }

    unsafe {
        ctx.BeginDraw();
        ctx.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));

        let cat_bmp = if layout.show_cat {
            Some(&sprites.expressions[expr as usize])
        } else {
            None
        };

        // 1. 顶部清新拼音耳标（彻底淘汰死黑块：主题 1 汽水薄荷晴空渐变条 / 主题 2 鼠尾草锯齿和纸胶带！）
        let tab_r = rect(ox + tab_x0, oy - tab_h + 1.0, ox + tab_x0 + layout.tab_w + 10.0, oy + 6.0);
        match theme.style {
            CraftStyle::CrystalAcrylic => {
                fill_rrect_grad(
                    ctx,
                    tab_r,
                    9.0,
                    scale,
                    D2D_POINT_2F { x: tab_r.left, y: tab_r.top },
                    D2D_POINT_2F { x: tab_r.right, y: tab_r.bottom },
                    theme.tab_ramp,
                );
                stroke_rrect_grad(
                    ctx,
                    tab_r,
                    9.0,
                    scale,
                    1.1,
                    D2D_POINT_2F { x: tab_r.left, y: tab_r.top },
                    D2D_POINT_2F { x: tab_r.right, y: tab_r.top },
                    theme.sel_rim_ramp,
                );
                fill_dot(ctx, brush, tab_r.left + 12.0, tab_r.top + 11.5, 3.1, theme.sel_accent_bar);
            }
        }
        let tab_label = if display_code.is_empty() {
            "就地润色"
        } else {
            display_code
        };
        draw_text_tabular(
            ctx,
            core,
            brush,
            tab_label,
            &fp.code,
            rect(tab_r.left + 19.0, tab_r.top + 1.0, tab_r.right - 8.0, oy - 1.0),
            theme.tab_text,
        );

        // 2. 汽水晴空棱镜水晶立牌外壳底层 + 破框猫猫
        match theme.style {
            CraftStyle::CrystalAcrylic => draw_crystal_acrylic_underlay(
                ctx,
                brush,
                cached,
                theme,
                cat_bmp,
                cat_hair_tint,
                ox,
                oy,
                draw_w,
                draw_h,
                draw_cat_cx,
                scale,
                false,
            ),
        }

        // Morph 期间裁切内容区域防止尺寸平滑变化时文字溢出
        ctx.PushAxisAlignedClip(
            &rect(ox + 6.0, oy + 6.0, ox + draw_w - 6.0, oy + draw_h - 6.0),
            D2D1_ANTIALIAS_MODE_ALIASED,
        );

        // 3. V7 单一共享弹性胶囊（6 层海盐苏打液态果冻 / 水蜜桃水彩晕染 + 体积守恒 SQUASH 15%）
        let slider_l = ox + slider_x;
        let slider_r = slider_l + slider_w;
        if let Some(first_r) = layout.item_rects.first() {
            if slider_w > 10.0 {
                let sr = rect(slider_l, oy + first_r.top, slider_r, oy + first_r.bottom);
                draw_v7_selected_pill(ctx, &core.d2d_factory, brush, theme, sr, slider_vel_x, scale);
            }
        }

        // 4. 端正现代候选词 + 渐变色序号圆点（彻底告别死黑圆点！）
        for (i, item_r) in layout.item_rects.iter().enumerate() {
            if i >= candidates.len() {
                break;
            }
            let r = rect(ox + item_r.left, oy + item_r.top, ox + item_r.right, oy + item_r.bottom);
            let center_x = (r.left + r.right) * 0.5;
            let covered = center_x >= slider_l && center_x <= slider_r;

            let badge_cx = r.left + 16.0;
            let badge_cy = (r.top + r.bottom) * 0.5;
            if covered {
                fill_dot_grad(ctx, badge_cx, badge_cy, 7.6, theme.badge_ramp);
            }
            let num = (i + 1).to_string();
            draw_text_tabular(
                ctx,
                core,
                brush,
                &num,
                &fp.index,
                rect(badge_cx - 8.5, badge_cy - 8.5, badge_cx + 8.5, badge_cy + 8.5),
                if covered { theme.badge_text } else { theme.text_index },
            );
            draw_text(
                ctx,
                brush,
                &candidates[i].text,
                if covered { &fp.candidate_sel } else { &fp.candidate },
                rect(r.left + 27.0, r.top - 0.5, r.right - 6.0, r.bottom),
                if covered { theme.sel_text } else { theme.text_primary },
            );
        }

        // 右侧精致等宽页码徽章（留足与右上吊卡/书签丝带的干净呼吸间距）
        if !page_text.is_empty() {
            let pr = rect(ox + draw_w - 62.0, oy + 19.0, ox + draw_w - 26.0, oy + 38.0);
            fill_rrect(ctx, brush, pr, 6.0, scale, theme.chip_fill);
            stroke_rrect_px(ctx, brush, pr, 6.0, scale, 1, theme.divider);
            draw_text_tabular(ctx, core, brush, page_text, &fp.index, pr, theme.text_secondary);
        }

        // 5. 模式 1：无焦点就地润色展开区
        if inline_open {
            let inline_right = ox + layout.card_w - 20.0;
            stroke_hairline_line(ctx, brush, ox + 20.0, oy + 58.0, inline_right, oy + 58.0, scale, theme.divider);

            let tab_y = oy + 66.0;
            let mut tx = ox + 20.0;
            for tab in InlineAction::ALL {
                let active = tab == inline_action;
                let tr = rect(tx, tab_y, tx + 56.0, tab_y + 24.0);
                fill_rrect(
                    ctx,
                    brush,
                    tr,
                    6.0,
                    scale,
                    if active { theme.sel_fill } else { theme.chip_fill },
                );
                if active {
                    stroke_rrect_px(ctx, brush, tr, 6.0, scale, 1, theme.sel_border);
                }
                draw_text(
                    ctx,
                    brush,
                    tab.label(),
                    &fp.small_bold,
                    tr,
                    if active { theme.sel_text } else { theme.text_secondary },
                );
                tx += 62.0;
            }

            let chat_r = rect(inline_right - 80.0, tab_y, inline_right, tab_y + 24.0);
            fill_rrect(ctx, brush, chat_r, 6.0, scale, theme.badge_fill);
            draw_text(ctx, brush, "猫猫聊天", &fp.small_bold, chat_r, theme.badge_text);

            draw_text(
                ctx,
                brush,
                inline_header,
                &fp.small,
                rect(ox + 22.0, oy + 94.0, inline_right - 2.0, oy + 110.0),
                theme.text_secondary,
            );

            let list_y = oy + 114.0;
            let content_w = (inline_right - (ox + 20.0)).max(240.0);
            if inline_action == InlineAction::Kaomoji {
                let cols = 3;
                let cell_w = (content_w - (cols as f32 - 1.0) * 6.0) / cols as f32;
                for (idx, item) in inline_items.iter().take(6).enumerate() {
                    let col = (idx % cols) as f32;
                    let row = (idx / cols) as f32;
                    let rx = ox + 20.0 + col * (cell_w + 6.0);
                    let ry = list_y + row * 31.0;
                    let cr = rect(rx, ry, rx + cell_w, ry + 26.0);
                    fill_rrect(ctx, brush, cr, 6.0, scale, theme.card_sub);
                    stroke_rrect_px(ctx, brush, cr, 6.0, scale, 1, theme.divider);
                    draw_text(ctx, brush, &item.preview, &fp.small_bold, cr, theme.text_primary);
                }
            } else if inline_action == InlineAction::Command {
                let cell_w = (content_w - 6.0) / 2.0;
                for (idx, item) in inline_items.iter().take(4).enumerate() {
                    let col = (idx % 2) as f32;
                    let row = (idx / 2) as f32;
                    let rx = ox + 20.0 + col * (cell_w + 6.0);
                    let ry = list_y + row * 32.0;
                    let cr = rect(rx, ry, rx + cell_w, ry + 27.0);
                    fill_rrect(ctx, brush, cr, 6.0, scale, theme.card_sub);
                    stroke_rrect_px(ctx, brush, cr, 6.0, scale, 1, theme.divider);
                    draw_text(
                        ctx,
                        brush,
                        &format!("{}  {}", item.title, item.preview),
                        &fp.small,
                        rect(cr.left + 8.0, cr.top, cr.right - 8.0, cr.bottom),
                        theme.text_primary,
                    );
                }
            } else {
                for (idx, item) in inline_items.iter().take(2).enumerate() {
                    let ry = list_y + (idx as f32) * 32.0;
                    let rr = rect(ox + 20.0, ry, inline_right, ry + 27.0);
                    fill_rrect(ctx, brush, rr, 6.0, scale, theme.card_sub);
                    stroke_rrect_px(ctx, brush, rr, 6.0, scale, 1, theme.divider);
                    let badge = rect(rr.left + 6.0, rr.top + 4.0, rr.left + 64.0, rr.bottom - 4.0);
                    fill_rrect(ctx, brush, badge, 4.0, scale, theme.badge_fill);
                    draw_text(ctx, brush, &item.title, &fp.small_bold, badge, theme.badge_text);
                    draw_text(
                        ctx,
                        brush,
                        &item.preview,
                        &fp.small,
                        rect(badge.right + 8.0, rr.top, rr.right - 8.0, rr.bottom),
                        theme.text_primary,
                    );
                }
            }
        }

        ctx.PopAxisAlignedClip();

        // 6. 顶层光学装饰与物理挂饰（流沙槽 + 薄膜虹彩猫爪吊卡）
        match theme.style {
            CraftStyle::CrystalAcrylic => draw_crystal_acrylic_overlay(
                ctx,
                &core.d2d_factory,
                brush,
                cached,
                theme,
                quicksand,
                charm,
                ox,
                oy,
                draw_w,
                draw_h,
                draw_cat_cx,
                layout.show_cat,
                scale,
            ),
        }

        ctx.EndDraw(None, None)?;
    }

    Ok(hit_region)
}

pub struct StageDrawResult {
    pub hits: Vec<HitRect<StageBtn>>,
    pub caret_anchor: (f32, f32),
    pub editor_origin: (f32, f32),
    pub editor_rect: D2D_RECT_F,
    pub editor_layout: Option<IDWriteTextLayout>,
    pub scroll_y: f32,
    pub max_scroll_y: f32,
}

/// 华丽不素的主舞台：
/// - 流沙亚克力模式：草莓格纹桌布 + 亚克力钥匙扣标题牌 + 58mm 马口铁痛包吧唧按钮 + 透明 A4 文件夹编辑器
/// - 七宝宝石匣模式：香槟金七宝交叠圆暗纹桌面 + 压印金箔铭牌标题 + 珐琅徽章按钮 + 象牙信笺 + 右下角红火漆印章
#[allow(clippy::too_many_arguments)]
pub fn draw_stage_window(
    ctx: &ID2D1DeviceContext,
    core: &GpuCore,
    brush: &ID2D1SolidColorBrush,
    bg_cache: &mut StageBgCache,
    fonts: &Fonts,
    theme: &ThemeTokens,
    scale: f32,
    w: f32,
    h: f32,
    doc: &TextDoc,
    composing: &str,
    english_mode: bool,
    show_cat: bool,
    inline_open: bool,
    chat_open: bool,
    telemetry: &Telemetry,
) -> windows::core::Result<StageDrawResult> {
    let fp = fonts.for_style(theme.style);
    let mut hits = Vec::new();
    let mut caret_anchor = (44.0_f32, 230.0_f32);
    let mut editor_layout: Option<IDWriteTextLayout> = None;
    let mut scroll_y = doc.scroll_y;
    let mut max_scroll_y = 0.0_f32;

    // P1 #11：在 BeginDraw 前先确保静态空气水彩背景位图已缓存（984 点阵 + 3 大径向光晕 + 线性底合并为 1 次 DrawBitmap！）
    let dpi = scale * 96.0;
    let px_w = (w * scale).ceil().max(1.0) as u32;
    let px_h = (h * scale).ceil().max(1.0) as u32;
    let style_tag = match theme.style {
        CraftStyle::CrystalAcrylic => 0u8,
    };
    let mode_tag = match theme.mode {
        ColorMode::Light => 0u8,
        ColorMode::Dark => 1u8,
    };
    let cached_bg = bg_cache
        .get_or_render(ctx, px_w, px_h, dpi, style_tag, mode_tag, |c| {
            let (g_start, g_end) = match theme.mode {
                ColorMode::Light => {
                    (D2D_POINT_2F { x: 0.0, y: 0.0 }, D2D_POINT_2F { x: w, y: h })
                }
                ColorMode::Dark => (
                    D2D_POINT_2F { x: w * 0.2, y: 0.0 },
                    D2D_POINT_2F { x: w * 0.85, y: h },
                ),
            };
            fill_rect_grad(c, rect(0.0, 0.0, w, h), g_start, g_end, theme.stage_ramp);
            let max_dim = w.max(h);
            for g in &theme.stage_glows {
                let rad = g.r * max_dim;
                fill_radial_glow(c, g.cx * w, g.cy * h, rad, rad * 0.82, g.color);
            }
            let step = 28.0_f32;
            let mut gy = 16.0;
            while gy < h {
                let mut gx = 16.0;
                while gx < w {
                    fill_dot(c, brush, gx, gy, 0.85, theme.stage_pattern);
                    gx += step;
                }
                gy += step;
            }
        })
        .cloned();

    unsafe {
        ctx.BeginDraw();
        if let Some(bg) = &cached_bg {
            draw_bitmap_rect(ctx, bg, rect(0.0, 0.0, w, h), 1.0);
        } else {
            ctx.Clear(Some(&theme.stage_bg));
        }

        // 2. 顶部清新工艺标牌（彻底消灭黑色标牌：汽水三色清新渐变 / 水蜜桃和纸锯齿胶带！）
        let tag_r = rect(24.0, 14.0, 198.0, 40.0);
        match theme.style {
            CraftStyle::CrystalAcrylic => {
                fill_rrect_grad(
                    ctx,
                    tag_r,
                    9.0,
                    scale,
                    D2D_POINT_2F { x: tag_r.left, y: tag_r.top },
                    D2D_POINT_2F { x: tag_r.right, y: tag_r.bottom },
                    theme.btn_active_ramp,
                );
                stroke_rrect_grad(
                    ctx,
                    tag_r,
                    9.0,
                    scale,
                    1.15,
                    D2D_POINT_2F { x: tag_r.left, y: tag_r.top },
                    D2D_POINT_2F { x: tag_r.right, y: tag_r.top },
                    theme.sel_rim_ramp,
                );
                fill_dot(ctx, brush, tag_r.left + 13.0, 27.0, 3.2, theme.sel_accent_bar);
                draw_text(
                    ctx,
                    brush,
                    theme.style.short_tag(),
                    &fp.small_bold,
                    rect(tag_r.left + 21.0, tag_r.top, tag_r.right - 6.0, tag_r.bottom),
                    theme.stage_btn_active_text,
                );
            }
        }

        draw_text(
            ctx,
            brush,
            &format!("星光输入法 · 汽水晴空（Soda Sky） · 字体：{}", fp.active_font_label),
            &fp.display_title,
            rect(210.0, 12.0, (w - 24.0).max(240.0), 42.0),
            theme.text_primary,
        );

        // 3. 清新空气感按钮栏（激活态为汽水三色渐变，0% 沉闷大黑块）
        let mode_btn_label = match theme.mode {
            ColorMode::Light => "日间 · 汽水晴空 (F2)".to_string(),
            ColorMode::Dark => "深夜 · 暮海极光 (F2)".to_string(),
        };
        let btns = [
            (mode_btn_label, StageBtn::ToggleMode, true, 168.0),
            (
                format!("猫猫:{} (F3)", if show_cat { "开" } else { "关" }),
                StageBtn::TogglePeekCat,
                show_cat,
                92.0,
            ),
            (
                format!("{} (Shift)", if english_mode { "英" } else { "中" }),
                StageBtn::ToggleLang,
                english_mode,
                80.0,
            ),
            ("润色 (Ctrl+Space)".to_string(), StageBtn::ToggleInline, inline_open, 130.0),
            ("猫猫聊天 (Alt+C)".to_string(), StageBtn::ToggleChat, chat_open, 120.0),
            ("演示 (F5)".to_string(), StageBtn::DemoType, false, 80.0),
        ];

        let mut bx = 24.0;
        let mut by = 52.0;
        for (label, id, active, bw) in btns {
            if bx + bw > w - 24.0 && bx > 24.0 {
                bx = 24.0;
                by += 38.0;
            }
            let r = rect(bx, by, bx + bw, by + 30.0);
            fill_rrect(ctx, brush, rect(r.left, r.top + 2.0, r.right, r.bottom + 2.0), R_PILL, scale, theme.shadow_hard);
            if active {
                fill_rrect_grad(
                    ctx,
                    r,
                    R_PILL,
                    scale,
                    D2D_POINT_2F { x: r.left, y: r.top },
                    D2D_POINT_2F { x: r.right, y: r.bottom },
                    theme.btn_active_ramp,
                );
                stroke_rrect_grad(
                    ctx,
                    r,
                    R_PILL,
                    scale,
                    1.15,
                    D2D_POINT_2F { x: r.left, y: r.top },
                    D2D_POINT_2F { x: r.right, y: r.top },
                    theme.sel_rim_ramp,
                );
            } else {
                fill_rrect(ctx, brush, r, R_PILL, scale, theme.stage_btn_fill);
                stroke_rrect_optical_bevel(
                    ctx,
                    r,
                    R_PILL,
                    scale,
                    1.0,
                    theme.frame_outer_hi,
                    theme.stage_card_edge,
                    theme.frame_outer_lo,
                );
            }
            draw_text(
                ctx,
                brush,
                &label,
                &fp.button,
                r,
                if active { theme.stage_btn_active_text } else { theme.text_primary },
            );
            hits.push(HitRect { r, id });
            bx += bw + 8.0;
        }

        // 4. 等宽数字性能遥测条（tnum 零抖动）
        let hud_y = by + 39.0;
        let hud_r = rect(24.0, hud_y, (w - 24.0).max(200.0), hud_y + 28.0);
        fill_rrect(ctx, brush, hud_r, 8.0, scale, theme.stage_card);
        stroke_rrect_px(ctx, brush, hud_r, 8.0, scale, 1, theme.stage_card_edge);

        let dot_c = if telemetry.is_idle {
            theme.status_idle
        } else {
            theme.status_active
        };
        fill_dot(ctx, brush, 38.0, hud_y + 14.0, 3.8, dot_c);
        let fps_txt = if telemetry.is_idle {
            "IDLE 0 FPS (睡眠唤醒)".to_string()
        } else {
            format!("ACTIVE {:.0} FPS", telemetry.fps)
        };
        let hud_text = format!(
            "D2D + DComp  |  {}  |  查词 {:.1} µs  |  绘制 {:.2} ms  |  内存 {:.1} MiB  |  聊天: {}",
            fps_txt,
            telemetry.query_us,
            telemetry.frame_ms,
            telemetry.mem_mib,
            if chat_open { "已按需实例" } else { "未分配" }
        );
        draw_text_tabular(
            ctx,
            core,
            brush,
            &hud_text,
            &fp.hud,
            rect(50.0, hud_y, hud_r.right - 12.0, hud_y + 28.0),
            theme.text_secondary,
        );

        // 5. 通透主编辑面板（晶透玻璃框 / 晴窗水彩和纸卡片）
        let ed_top = hud_y + 38.0;
        let ed_r = rect(24.0, ed_top, (w - 24.0).max(220.0), (h - 38.0).max(ed_top + 120.0));

        match theme.style {
            CraftStyle::CrystalAcrylic => {
                fill_rrect(
                    ctx,
                    brush,
                    rect(ed_r.left, ed_r.top + 4.0, ed_r.right, ed_r.bottom + 4.0),
                    14.0,
                    scale,
                    theme.shadow_hard,
                );
                fill_rrect(
                    ctx,
                    brush,
                    rect(ed_r.left - 3.0, ed_r.top - 3.0, ed_r.right + 3.0, ed_r.bottom + 3.0),
                    14.0,
                    scale,
                    theme.frame_ring,
                );
                stroke_rrect_grad(
                    ctx,
                    rect(ed_r.left - 3.0, ed_r.top - 3.0, ed_r.right + 3.0, ed_r.bottom + 3.0),
                    14.0,
                    scale,
                    1.2,
                    D2D_POINT_2F { x: ed_r.left, y: ed_r.top },
                    D2D_POINT_2F { x: ed_r.right, y: ed_r.bottom },
                    theme.rim_ramp,
                );
                fill_rrect(ctx, brush, ed_r, 11.0, scale, theme.stage_card);
                stroke_rrect_px(ctx, brush, ed_r, 11.0, scale, 1, theme.stage_card_edge);
            }
        }

        draw_text(
            ctx,
            brush,
            "完整编辑器 · 鼠标定位 / 选区 / Ctrl+A/C/V/Z/Y / 滚轮 · Space 确认上屏（零多余空格）· Enter 上屏原码 · Shift 切中英",
            &fp.small,
            rect(ed_r.left + 18.0, ed_r.top + 8.0, ed_r.right - 18.0, ed_r.top + 28.0),
            theme.text_secondary,
        );
        stroke_hairline_line(
            ctx,
            brush,
            ed_r.left + 14.0,
            ed_r.top + 32.0,
            ed_r.right - 14.0,
            ed_r.top + 32.0,
            scale,
            theme.divider,
        );

        let view_r = rect(ed_r.left + 20.0, ed_r.top + 44.0, ed_r.right - 24.0, ed_r.bottom - 16.0);
        let view_w = (view_r.right - view_r.left).max(80.0);
        let view_h = (view_r.bottom - view_r.top).max(48.0);

        let cur = doc.clamp_boundary(doc.cursor);
        let mut combined = String::with_capacity(doc.text.len() + composing.len());
        combined.push_str(&doc.text[..cur]);
        let comp_start_byte = combined.len();
        combined.push_str(composing);
        let comp_end_byte = combined.len();
        combined.push_str(&doc.text[cur..]);

        if let Ok(layout) = core.create_text_layout(&combined, &fp.editor, view_w, 10_000.0) {
            if !composing.is_empty() {
                let comp_u16_start = TextDoc::byte_to_utf16_offset(&combined, comp_start_byte) as u32;
                let comp_u16_len = (TextDoc::byte_to_utf16_offset(&combined, comp_end_byte)
                    - comp_u16_start as usize) as u32;
                let range = DWRITE_TEXT_RANGE {
                    startPosition: comp_u16_start,
                    length: comp_u16_len,
                };
                let _ = layout.SetUnderline(true, range);
                if let Ok(comp_brush) = ctx.CreateSolidColorBrush(&theme.composing_text, None) {
                    let _ = layout.SetDrawingEffect(&comp_brush, range);
                }
            }

            let mut metrics = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut metrics);
            max_scroll_y = (metrics.height - view_h + 12.0).max(0.0);

            let caret_u16 = TextDoc::byte_to_utf16_offset(&combined, comp_end_byte) as u32;
            let mut cx = 0.0_f32;
            let mut cy = 0.0_f32;
            let mut hm = DWRITE_HIT_TEST_METRICS::default();
            let _ = layout.HitTestTextPosition(caret_u16, false, &mut cx, &mut cy, &mut hm);

            let line_h = hm.height.max(26.0);
            // P1 #8：仅当 doc.follow_caret 请求跟随时才拉回视口，允许滚轮自由浏览长文！
            if doc.follow_caret {
                if cy < scroll_y {
                    scroll_y = cy;
                } else if cy + line_h > scroll_y + view_h {
                    scroll_y = (cy + line_h - view_h).max(0.0);
                }
            }
            scroll_y = scroll_y.clamp(0.0, max_scroll_y);

            ctx.PushAxisAlignedClip(&view_r, D2D1_ANTIALIAS_MODE_ALIASED);

            if composing.is_empty() {
                if let Some(sel) = doc.selection() {
                    let u16_s = TextDoc::byte_to_utf16_offset(&doc.text, sel.start) as u32;
                    let u16_e = TextDoc::byte_to_utf16_offset(&doc.text, sel.end) as u32;
                    if u16_e > u16_s {
                        let mut count = 0u32;
                        let _ = layout.HitTestTextRange(u16_s, u16_e - u16_s, 0.0, 0.0, None, &mut count);
                        if count > 0 {
                            let mut buf = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
                            if layout
                                .HitTestTextRange(u16_s, u16_e - u16_s, 0.0, 0.0, Some(&mut buf), &mut count)
                                .is_ok()
                            {
                                for m in &buf[..count as usize] {
                                    fill_rect_b(
                                        ctx,
                                        brush,
                                        rect(
                                            view_r.left + m.left,
                                            view_r.top - scroll_y + m.top,
                                            view_r.left + m.left + m.width,
                                            view_r.top - scroll_y + m.top + m.height,
                                        ),
                                        scale,
                                        theme.selection_bg,
                                    );
                                }
                            }
                        }
                    }
                }
            }

            brush.SetColor(&theme.text_primary);
            ctx.DrawTextLayout(
                D2D_POINT_2F {
                    x: view_r.left,
                    y: view_r.top - scroll_y,
                },
                &layout,
                brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
            );

            let caret_screen_x = view_r.left + cx;
            let caret_screen_y = view_r.top - scroll_y + cy;
            fill_rect_b(
                ctx,
                brush,
                rect(caret_screen_x, caret_screen_y + 2.0, caret_screen_x + 2.2, caret_screen_y + line_h - 2.0),
                scale,
                theme.caret,
            );

            ctx.PopAxisAlignedClip();

            if max_scroll_y > 1.0 {
                let thumb_h = ((view_h / (metrics.height + 12.0)) * view_h).clamp(24.0, view_h);
                let thumb_y = view_r.top + (scroll_y / max_scroll_y) * (view_h - thumb_h);
                fill_rrect(
                    ctx,
                    brush,
                    rect(ed_r.right - 9.0, thumb_y, ed_r.right - 4.0, thumb_y + thumb_h),
                    2.5,
                    scale,
                    theme.divider,
                );
            }

            let anchor_u16 = TextDoc::byte_to_utf16_offset(&combined, comp_start_byte) as u32;
            let mut ax = cx;
            let mut ay = cy;
            let mut ahm = DWRITE_HIT_TEST_METRICS::default();
            let _ = layout.HitTestTextPosition(anchor_u16, false, &mut ax, &mut ay, &mut ahm);
            caret_anchor = (
                view_r.left + ax,
                (view_r.top - scroll_y + ay + line_h).clamp(view_r.top + 20.0, view_r.bottom),
            );
            editor_layout = Some(layout);
        }

        // 6. 底部状态栏
        draw_text(
            ctx,
            brush,
            &telemetry.status_line,
            &fp.small,
            rect(26.0, h - 30.0, (w - 26.0).max(100.0), h - 8.0),
            theme.text_secondary,
        );

        ctx.EndDraw(None, None)?;

        Ok(StageDrawResult {
            hits,
            caret_anchor,
            editor_origin: (view_r.left, view_r.top - scroll_y),
            editor_rect: view_r,
            editor_layout,
            scroll_y,
            max_scroll_y,
        })
    }
}

#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub from_user: bool,
    pub text: String,
    pub writable: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WriteBackState {
    NoTarget,
    Ready,
    AlreadyApplied,
    StaleCopyable,
}

pub struct ChatDrawResult {
    pub hits: Vec<HitRect<ChatHit>>,
    pub hit_region: HitRegionSnapshot,
    pub scroll_y: f32,
    pub max_scroll_y: f32,
}

/// 独立可激活破框猫猫聊天窗（同步适配 V5 王牌双绝竖版华丽外壳 + 物理流沙/摆动挂饰！）
#[allow(clippy::too_many_arguments)]
pub fn draw_chat_window(
    ctx: &ID2D1DeviceContext,
    core: &GpuCore,
    brush: &ID2D1SolidColorBrush,
    geo_cache: &mut FrameGeoCache,
    fonts: &Fonts,
    sprites: &GpuSprites,
    cat_diecut_norm: &[(f32, f32)],
    cat_hair_tint: [f32; 3],
    theme: &ThemeTokens,
    quicksand: &QuicksandChamber,
    charm: &PendulumCharm,
    scale: f32,
    total_w: f32,
    total_h: f32,
    show_cat: bool,
    messages: &[ChatMessage],
    draft: &str,
    expr: Expression,
    wb_state: WriteBackState,
    feedback_note: &str,
    scroll_y_in: f32,
    auto_scroll_bottom: bool,
) -> windows::core::Result<ChatDrawResult> {
    let fp = fonts.for_style(theme.style);
    let top_off = cand_top_margin(show_cat);
    let ox = CAND_PAD_L;
    let oy = 8.0 + top_off;
    let cw = (total_w - CAND_PAD_L - CAND_PAD_R).max(280.0);
    let ch = (total_h - 8.0 - top_off - CAND_PAD_B).max(260.0);
    let tab_x0 = 20.0_f32;
    let tab_w = 158.0_f32;
    let tab_h = 24.0_f32;
    let cat_cx = cw - 68.0;

    let cached = geo_cache.get_or_build(
        &core.d2d_factory,
        theme.style,
        show_cat,
        true,
        cw,
        ch,
        cat_cx,
        cat_diecut_norm,
    )?;

    let mut hits = Vec::new();
    let close_r = rect(ox + cw - 42.0, oy + 14.0, ox + cw - 20.0, oy + 36.0);
    let mut hit_region = HitRegionSnapshot {
        card_l: ox,
        card_t: oy,
        card_r: ox + cw + 8.0,
        card_b: oy + ch + 8.0,
        tab: Some((ox + tab_x0, oy - tab_h, ox + tab_x0 + tab_w, oy + 4.0)),
        cat: None,
        drag_bar: Some((ox, oy, ox + cw, oy + 40.0)),
        close_btn: Some((close_r.left, close_r.top, close_r.right, close_r.bottom)),
    };
    if show_cat {
        hit_region.cat = Some((ox + cat_cx - 42.0, oy - 58.0, ox + cat_cx + 42.0, oy + 6.0));
    }

    let mut scroll_y = scroll_y_in;
    let max_scroll_y;

    unsafe {
        ctx.BeginDraw();
        ctx.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));

        let cat_bmp = if show_cat {
            Some(&sprites.expressions[expr as usize])
        } else {
            None
        };

        // 顶部清新标题耳标（汽水薄荷渐变条 / 鼠尾草和纸胶带，可拖着走！）
        let tab_r = rect(ox + tab_x0, oy - tab_h + 1.0, ox + tab_x0 + tab_w, oy + 6.0);
        match theme.style {
            CraftStyle::CrystalAcrylic => {
                fill_rrect_grad(
                    ctx,
                    tab_r,
                    9.0,
                    scale,
                    D2D_POINT_2F { x: tab_r.left, y: tab_r.top },
                    D2D_POINT_2F { x: tab_r.right, y: tab_r.bottom },
                    theme.tab_ramp,
                );
                stroke_rrect_grad(
                    ctx,
                    tab_r,
                    9.0,
                    scale,
                    1.1,
                    D2D_POINT_2F { x: tab_r.left, y: tab_r.top },
                    D2D_POINT_2F { x: tab_r.right, y: tab_r.top },
                    theme.sel_rim_ramp,
                );
                fill_dot(ctx, brush, tab_r.left + 12.0, tab_r.top + 11.5, 3.1, theme.sel_accent_bar);
            }
        }
        draw_text(
            ctx,
            brush,
            &format!("Gemini 伴侣 · {}", expr.label()),
            &fp.small_bold,
            rect(tab_r.left + 18.0, tab_r.top + 1.0, tab_r.right - 6.0, oy - 1.0),
            theme.tab_text,
        );

        // 竖版清新渐变外壳底层
        match theme.style {
            CraftStyle::CrystalAcrylic => draw_crystal_acrylic_underlay(
                ctx,
                brush,
                cached,
                theme,
                cat_bmp,
                cat_hair_tint,
                ox,
                oy,
                cw,
                ch,
                cat_cx,
                scale,
                true,
            ),
        }

        // 顶栏拖动提示与关闭按钮
        draw_text(
            ctx,
            brush,
            "拖顶栏移动 · 滚轮翻看历史 · Esc 关闭",
            &fp.small,
            rect(ox + 20.0, oy + 14.0, close_r.left - 8.0, oy + 34.0),
            theme.text_secondary,
        );
        fill_rrect(ctx, brush, close_r, 6.0, scale, theme.chip_fill);
        stroke_rrect_px(ctx, brush, close_r, 6.0, scale, 1, theme.divider);
        draw_text(ctx, brush, "×", &fp.small_bold, close_r, theme.text_primary);
        hits.push(HitRect { r: close_r, id: ChatHit::Close });

        // 滚轮历史消息视口
        let footer_y = ch - 60.0;
        let msg_top = oy + 42.0;
        let msg_bottom = oy + footer_y - 34.0;
        let msg_view = rect(ox + 18.0, msg_top, ox + cw - 18.0, msg_bottom);
        let msg_view_h = (msg_view.bottom - msg_view.top).max(40.0);
        let max_bubble_w = (cw - 72.0).max(150.0);

        let mut measured: Vec<(&ChatMessage, f32, f32)> = Vec::with_capacity(messages.len());
        let mut total_content_h = 4.0_f32;
        for m in messages {
            let (tw, th) = core.measure_text(&m.text, &fp.chat_body, max_bubble_w - 22.0, 2000.0);
            let bw = (tw + 24.0).clamp(84.0, max_bubble_w);
            let bh = (th + 16.0).max(32.0);
            measured.push((m, bw, bh));
            total_content_h += bh + 8.0;
        }
        max_scroll_y = (total_content_h - msg_view_h).max(0.0);
        if auto_scroll_bottom {
            scroll_y = max_scroll_y;
        } else {
            scroll_y = scroll_y.clamp(0.0, max_scroll_y);
        }

        ctx.PushAxisAlignedClip(&msg_view, D2D1_ANTIALIAS_MODE_ALIASED);
        let mut my = msg_view.top + 4.0 - scroll_y;
        for (m, bw, bh) in &measured {
            if my + *bh >= msg_view.top && my <= msg_view.bottom {
                let br = if m.from_user {
                    rect(msg_view.right - *bw - 6.0, my, msg_view.right - 6.0, my + *bh)
                } else {
                    rect(msg_view.left + 2.0, my, msg_view.left + 2.0 + *bw, my + *bh)
                };
                let fill_c = if m.from_user {
                    theme.sel_fill
                } else {
                    theme.chip_fill
                };
                fill_rrect(ctx, brush, br, 8.0, scale, fill_c);
                stroke_rrect_px(
                    ctx,
                    brush,
                    br,
                    8.0,
                    scale,
                    1,
                    if m.from_user { theme.sel_border } else { theme.divider },
                );
                draw_text(
                    ctx,
                    brush,
                    &m.text,
                    &fp.chat_body,
                    rect(br.left + 11.0, br.top + 8.0, br.right - 11.0, br.bottom - 6.0),
                    if m.from_user { theme.sel_text } else { theme.text_primary },
                );
                if m.writable {
                    fill_dot(ctx, brush, br.right - 6.0, br.top + 6.0, 2.4, theme.status_idle);
                }
            }
            my += *bh + 8.0;
        }
        ctx.PopAxisAlignedClip();

        // 快捷提示 + 写回/真复制按钮（按宽度紧凑排布，绝不互相重叠）
        let qy = oy + footer_y - 28.0;
        let quicks = ["润色", "夸夸猫", "自检"];
        let mut qx = ox + 18.0;
        for (i, q) in quicks.iter().enumerate() {
            let qr = rect(qx, qy, qx + 52.0, qy + 22.0);
            fill_rrect(ctx, brush, qr, 6.0, scale, theme.chip_fill);
            stroke_rrect_px(ctx, brush, qr, 6.0, scale, 1, theme.divider);
            draw_text(ctx, brush, q, &fp.small_bold, qr, theme.text_primary);
            hits.push(HitRect { r: qr, id: ChatHit::QuickPrompt(i) });
            qx += 56.0;
        }

        let (wb_label, wb_fill, wb_txt, wb_clickable) = match wb_state {
            WriteBackState::NoTarget => ("先发消息再写回", theme.chip_fill, theme.text_secondary, false),
            WriteBackState::Ready => ("校验并写回编辑区", theme.badge_fill, theme.badge_text, true),
            WriteBackState::AlreadyApplied => ("已写回编辑区 ✓", theme.chip_fill, theme.text_secondary, false),
            WriteBackState::StaleCopyable => ("正文已改 · 复制回复", theme.sel_fill, theme.sel_text, true),
        };
        let wb_r = rect(ox + cw - 132.0, qy, ox + cw - 18.0, qy + 22.0);
        if wb_clickable {
            fill_rrect_grad(
                ctx,
                wb_r,
                6.0,
                scale,
                D2D_POINT_2F { x: wb_r.left, y: wb_r.top },
                D2D_POINT_2F { x: wb_r.right, y: wb_r.bottom },
                theme.btn_active_ramp,
            );
            stroke_rrect_grad(
                ctx,
                wb_r,
                6.0,
                scale,
                1.0,
                D2D_POINT_2F { x: wb_r.left, y: wb_r.top },
                D2D_POINT_2F { x: wb_r.right, y: wb_r.top },
                theme.sel_rim_ramp,
            );
        } else {
            fill_rrect(ctx, brush, wb_r, 6.0, scale, wb_fill);
            stroke_rrect_px(ctx, brush, wb_r, 6.0, scale, 1, theme.divider);
        }
        draw_text(
            ctx,
            brush,
            wb_label,
            &fp.small_bold,
            wb_r,
            if wb_clickable { theme.stage_btn_active_text } else { wb_txt },
        );
        if wb_clickable {
            hits.push(HitRect { r: wb_r, id: ChatHit::WriteBack });
        }

        // 底部输入条（流沙仓上方留足空间）
        let iy = oy + footer_y + 4.0;
        let input_r = rect(ox + 18.0, iy, ox + cw - 78.0, iy + 32.0);
        fill_rrect(ctx, brush, input_r, 7.0, scale, theme.card_core);
        stroke_rrect_px(ctx, brush, input_r, 7.0, scale, 1, theme.divider);
        let placeholder = if !feedback_note.is_empty() && draft.is_empty() {
            feedback_note
        } else if draft.is_empty() {
            "输入任意中英文按 Enter 发送"
        } else {
            draft
        };
        draw_text(
            ctx,
            brush,
            placeholder,
            &fp.small,
            rect(input_r.left + 10.0, input_r.top, input_r.right - 10.0, input_r.bottom),
            if draft.is_empty() { theme.text_secondary } else { theme.text_primary },
        );

        let send_r = rect(ox + cw - 70.0, iy, ox + cw - 18.0, iy + 32.0);
        fill_rrect_grad(
            ctx,
            send_r,
            7.0,
            scale,
            D2D_POINT_2F { x: send_r.left, y: send_r.top },
            D2D_POINT_2F { x: send_r.right, y: send_r.bottom },
            theme.btn_active_ramp,
        );
        stroke_rrect_grad(
            ctx,
            send_r,
            7.0,
            scale,
            1.15,
            D2D_POINT_2F { x: send_r.left, y: send_r.top },
            D2D_POINT_2F { x: send_r.right, y: send_r.top },
            theme.sel_rim_ramp,
        );
        draw_text(ctx, brush, "发送", &fp.small_bold, send_r, theme.stage_btn_active_text);
        hits.push(HitRect { r: send_r, id: ChatHit::Send });

        // 顶层光学装饰与物理挂饰
        match theme.style {
            CraftStyle::CrystalAcrylic => draw_crystal_acrylic_overlay(
                ctx,
                &core.d2d_factory,
                brush,
                cached,
                theme,
                quicksand,
                charm,
                ox,
                oy,
                cw,
                ch,
                cat_cx,
                show_cat,
                scale,
            ),
        }

        ctx.EndDraw(None, None)?;
    }

    Ok(ChatDrawResult {
        hits,
        hit_region,
        scroll_y,
        max_scroll_y,
    })
}
