use std::time::Instant;

use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, IDWriteTextLayout, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
    DWRITE_TEXT_RANGE,
};

use crate::assets::Expression;
use crate::charm_physics::{BottomAccentStyle, HaloRimState, OpticalAccentState, PendulumCharm};
use crate::dcomp::{
    draw_bitmap_rect, draw_text, draw_text_tabular, fill_dot, fill_dot_grad, fill_radial_glow,
    fill_rect_b, fill_rect_grad, fill_rrect, fill_rrect_grad, rect, stroke_hairline_line,
    stroke_rrect_grad, stroke_rrect_optical_bevel, stroke_rrect_px, GpuCore, GpuSprites,
    StageBgCache,
};
use crate::editor::TextDoc;
use crate::frame_geo::{
    draw_crystal_acrylic_overlay, draw_crystal_acrylic_underlay, draw_prism_halo_border_ex,
    draw_v7_selected_pill, FrameGeoCache, HitRegionSnapshot, R_OUTER, R_PILL,
};
use crate::ime_engine::CandidateItem;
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
                DWRITE_FONT_WEIGHT_MEDIUM,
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
    DemoType,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CandHit {
    Candidate(usize),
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
    accent_style: BottomAccentStyle,
    display_code: &str,
    candidates: &[CandidateItem],
    show_cat: bool,
    query_revision: u64,
) -> CandidateLayout {
    let fp = fonts.for_style(style);
    let left_pad = 18.0_f32;
    let right_reserve = 62.0_f32;
    let max_card_w: f32 = 596.0;
    let max_cand_right = max_card_w - right_reserve - 6.0;

    let item_top = match style {
        CraftStyle::CrystalAcrylic => 12.0,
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

    let min_w = 296.0;
    let natural_w = if visible_count == 0 {
        min_w
    } else {
        (x + right_reserve).max(min_w)
    };
    let card_w = natural_w.min(max_card_w);

    let tab_text = if display_code.is_empty() {
        "星光输入"
    } else {
        display_code
    };
    let (cw, _) = core.measure_text(tab_text, &fp.code, 220.0, 22.0);
    let tab_w = (cw + 52.0).clamp(120.0, (card_w - 170.0).max(120.0));
    let cat_cx = match style {
        CraftStyle::CrystalAcrylic => card_w - 72.0,
    };

    // 方案 A 保留 14.0 DIP 纤薄光学呼吸带（68.0 DIP）；方案 B Off 上下对称纤薄（5 + 48 + 5 = 58.0 DIP）
    let card_h = match style {
        CraftStyle::CrystalAcrylic => {
            if accent_style == BottomAccentStyle::Off {
                58.0
            } else {
                68.0
            }
        }
    };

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
    accent: &OpticalAccentState,
    accent_style: BottomAccentStyle,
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
    expr: Expression,
    english_mode: bool,
    en_punct_mode: bool,
    cat_bounce_y: f32,
    halo: &HaloRimState,
) -> windows::core::Result<(HitRegionSnapshot, f64, f64)> {
    let draw_start = Instant::now();
    let fp = fonts.for_style(theme.style);
    let top_margin = cand_top_margin(layout.show_cat);
    let ox = CAND_PAD_L;
    let oy = 8.0 + top_margin;
    let draw_w = morph_w.max(240.0);
    let draw_h = morph_h.max(54.0);
    let draw_cat_cx = (layout.cat_cx + (draw_w - layout.card_w)).max(120.0);
    let tab_x0 = 16.0_f32;
    let tab_h = 24.0_f32;

    let cached = geo_cache
        .get_or_build(
            &core.d2d_factory,
            theme.style,
            layout.show_cat,
            draw_w,
            draw_h,
            draw_cat_cx,
            cat_diecut_norm,
        )?
        .clone();

    let tab_r = rect(
        ox + tab_x0,
        oy - tab_h + 1.0,
        ox + tab_x0 + layout.tab_w + 10.0,
        oy + 6.0,
    );
    let mut hit_region = HitRegionSnapshot {
        card_l: ox,
        card_t: oy,
        card_r: ox + draw_w,
        card_b: oy + draw_h,
        card_radius: R_OUTER,
        tab: Some((tab_r.left, tab_r.top, tab_r.right, tab_r.bottom)),
        cat: None,
        cat_poly: Vec::new(),
        charm: None,
        drag_bar: None,
        close_btn: None,
    };
    if layout.show_cat {
        let cat_size = 78.0_f32;
        let bounce = cat_bounce_y.clamp(-24.0, 24.0);
        let cat_left = ox + draw_cat_cx - cat_size * 0.5;
        let cat_top = oy - 54.0 + bounce;
        hit_region.cat = Some((
            cat_left,
            cat_top,
            cat_left + cat_size,
            cat_top + cat_size,
        ));
        if cat_diecut_norm.len() >= 8 {
            hit_region.cat_poly = cat_diecut_norm
                .iter()
                .map(|&(nx, ny)| (cat_left + nx * cat_size, cat_top + ny * cat_size))
                .collect();
        }
    }

    let end_draw_start;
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

        // 1. 顶部清新拼音耳标（左侧嵌入清晰圆角模式微徽章：中 / EN）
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
            }
        }
        let badge_cy = (tab_r.top + oy) * 0.5;
        let badge_r = rect(tab_r.left + 6.0, badge_cy - 8.5, tab_r.left + 28.0, badge_cy + 8.5);
        fill_rrect_grad(
            ctx,
            badge_r,
            5.5,
            scale,
            D2D_POINT_2F { x: badge_r.left, y: badge_r.top },
            D2D_POINT_2F { x: badge_r.left, y: badge_r.bottom },
            theme.badge_ramp,
        );
        stroke_rrect_px(ctx, brush, badge_r, 5.5, scale, 1, theme.frame_outer_hi);
        draw_text(
            ctx,
            brush,
            if english_mode { "EN" } else { "中" },
            &fp.index,
            badge_r,
            theme.badge_text,
        );
        fill_dot(
            ctx,
            brush,
            tab_r.right - 9.0,
            badge_cy,
            2.6,
            if en_punct_mode { theme.status_idle } else { theme.sel_accent_bar },
        );
        let tab_label = if display_code.is_empty() {
            if english_mode {
                "英文直通"
            } else {
                "星光输入"
            }
        } else {
            display_code
        };
        draw_text_tabular(
            ctx,
            core,
            brush,
            tab_label,
            &fp.code,
            rect(badge_r.right + 5.0, tab_r.top + 1.0, tab_r.right - 13.0, oy - 1.0),
            theme.tab_text,
        );

        // 2. 汽水晴空棱镜水晶立牌外壳底层 + 破框猫猫
        match theme.style {
            CraftStyle::CrystalAcrylic => draw_crystal_acrylic_underlay(
                ctx,
                brush,
                &cached,
                geo_cache,
                theme,
                cat_bmp,
                cat_hair_tint,
                ox,
                oy,
                draw_w,
                draw_h,
                draw_cat_cx,
                scale,
                cat_bounce_y,
                halo,
                accent_style,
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

        ctx.PopAxisAlignedClip();

        // 6. 顶层光学装饰与物理挂饰（底部高级光学呼吸带 + 薄膜虹彩猫爪吊卡）
        match theme.style {
            CraftStyle::CrystalAcrylic => draw_crystal_acrylic_overlay(
                ctx,
                &core.d2d_factory,
                brush,
                theme,
                accent,
                accent_style,
                charm,
                ox,
                oy,
                draw_w,
                draw_h,
                draw_cat_cx,
                layout.show_cat,
                scale,
                cat_bounce_y,
                halo,
            ),
        }

        end_draw_start = Instant::now();
        ctx.EndDraw(None, None)?;
        let end_draw_ms = end_draw_start.elapsed().as_secs_f64() * 1000.0;
        let draw_ms = draw_start.elapsed().as_secs_f64() * 1000.0;
        Ok((hit_region, draw_ms, end_draw_ms))
    }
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
    telemetry: &Telemetry,
    en_punct_mode: bool,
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
        let btns: Vec<(String, StageBtn, bool, f32)> = vec![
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
            "D2D + DComp  |  {}  |  查词 {:.1} µs  |  绘制 {:.2} ms  |  内存 {:.1} MiB  |  标点: {}",
            fps_txt,
            telemetry.query_us,
            telemetry.frame_ms,
            telemetry.mem_mib,
            if en_punct_mode { "英文" } else { "中文" }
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

// ══════════════════════════════════════════════════════════════════════════════
// 光标旁模式切换汽水浮标（116 × 34 DIP）：中 · ，。 / EN · ,. / 中 · ,.
// ══════════════════════════════════════════════════════════════════════════════

pub const TOAST_W_DIP: f32 = 116.0;
pub const TOAST_H_DIP: f32 = 34.0;
pub const TOAST_PAD_DIP: f32 = 12.0;

fn snap_toast_text_bounds(ctx: &ID2D1DeviceContext, bounds: D2D_RECT_F) -> D2D_RECT_F {
    let (mut dpi_x, mut dpi_y) = (96.0_f32, 96.0_f32);
    unsafe {
        ctx.GetDpi(&mut dpi_x, &mut dpi_y);
    }
    let sx = (dpi_x / 96.0).max(1.0);
    let sy = (dpi_y / 96.0).max(1.0);
    let left = (bounds.left * sx).round() / sx;
    let top = (bounds.top * sy).round() / sy;
    let w = (bounds.right - bounds.left).max(0.0);
    let h = (bounds.bottom - bounds.top).max(0.0);
    let right = (bounds.right * sx).round() / sx;
    let bottom = (bounds.bottom * sy).round() / sy;
    D2D_RECT_F {
        left,
        top,
        right: right.max(left + w),
        bottom: bottom.max(top + h),
    }
}

/// Toast 淡入淡出专用文字绘制：强制灰度抗锯齿，避免半透明预乘 Alpha 表面上出现 ClearType 彩边/发黑边缘
fn draw_toast_text_grayscale(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    text: &str,
    fmt: &IDWriteTextFormat,
    bounds: D2D_RECT_F,
    color: D2D1_COLOR_F,
) {
    unsafe {
        brush.SetColor(&color);
        let snapped = snap_toast_text_bounds(ctx, bounds);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let prev_aa = ctx.GetTextAntialiasMode();
        let _ = ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        ctx.DrawText(
            &wide,
            fmt,
            &snapped,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
        let _ = ctx.SetTextAntialiasMode(prev_aa);
    }
}

/// 独立光标旁浮标渲染入口（透明底，带 alpha 淡入淡出与 pop_scale 弹入）
#[allow(clippy::too_many_arguments)]
pub fn draw_mode_toast(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    fonts: &Fonts,
    theme: &ThemeTokens,
    center_x: f32,
    center_y: f32,
    scale: f32,
    english_mode: bool,
    en_punct_mode: bool,
    alpha: f32,
    pop_scale: f32,
    halo: &HaloRimState,
    geo_cache: Option<&mut FrameGeoCache>,
) -> windows::core::Result<()> {
    unsafe {
        let prev_aa = ctx.GetTextAntialiasMode();
        let _ = ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        ctx.BeginDraw();
        ctx.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        paint_mode_toast(
            ctx,
            brush,
            fonts,
            theme,
            center_x,
            center_y,
            scale,
            english_mode,
            en_punct_mode,
            alpha,
            pop_scale,
            halo,
            geo_cache,
        );
        let _ = ctx.SetTextAntialiasMode(prev_aa);
        ctx.EndDraw(None, None)?;
    }
    Ok(())
}

/// 在任意设备上下文上绘制浮标（供合成/测试或浮动层复用）
#[allow(clippy::too_many_arguments)]
pub fn paint_mode_toast(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    fonts: &Fonts,
    theme: &ThemeTokens,
    center_x: f32,
    center_y: f32,
    scale: f32,
    english_mode: bool,
    en_punct_mode: bool,
    alpha: f32,
    pop_scale: f32,
    halo: &HaloRimState,
    geo_cache: Option<&mut FrameGeoCache>,
) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.001 {
        return;
    }
    let pop = pop_scale.clamp(0.55, 1.25);
    let fp = fonts.for_style(theme.style);
    let ramp = if english_mode {
        theme.toast_en_ramp
    } else {
        theme.toast_cn_ramp
    };
    let mut stops = [D2D1_GRADIENT_STOP {
        position: 0.0,
        color: D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        },
    }; 4];
    let n_stops = ramp.len().min(stops.len());
    for (dst, st) in stops[..n_stops].iter_mut().zip(ramp.iter()) {
        *dst = D2D1_GRADIENT_STOP {
            position: st.position,
            color: D2D1_COLOR_F {
                a: st.color.a * a,
                ..st.color
            },
        };
    }
    let mut rim_stops = [D2D1_GRADIENT_STOP {
        position: 0.0,
        color: D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        },
    }; 4];
    let n_rim_stops = theme.sel_rim_ramp.len().min(rim_stops.len());
    for (dst, st) in rim_stops[..n_rim_stops]
        .iter_mut()
        .zip(theme.sel_rim_ramp.iter())
    {
        *dst = D2D1_GRADIENT_STOP {
            position: st.position,
            color: D2D1_COLOR_F {
                a: st.color.a * a * 0.92,
                ..st.color
            },
        };
    }
    let text_col = D2D1_COLOR_F {
        a: theme.toast_text.a * a,
        ..theme.toast_text
    };
    let label = if english_mode {
        "EN · ,."
    } else if en_punct_mode {
        "中 · ,."
    } else {
        "中 · ，。"
    };

    let w = TOAST_W_DIP;
    let h = TOAST_H_DIP;
    let r = rect(
        center_x - w * 0.5,
        center_y - h * 0.5,
        center_x + w * 0.5,
        center_y + h * 0.5,
    );
    let rad = h * 0.5;

    let mut prev_xf = Matrix3x2::default();
    unsafe {
        ctx.GetTransform(&mut prev_xf);
    }
    let scale_xf = Matrix3x2 {
        M11: pop,
        M12: 0.0,
        M21: 0.0,
        M22: pop,
        M31: 0.0,
        M32: 0.0,
    };
    let pop_xf = Matrix3x2::translation(-center_x, -center_y)
        * scale_xf
        * Matrix3x2::translation(center_x, center_y);
    unsafe {
        ctx.SetTransform(&(pop_xf * prev_xf));
    }

    // 汽水浮标柔和接触投影
    fill_radial_glow(
        ctx,
        center_x,
        r.bottom + 1.5,
        w * 0.52,
        11.0,
        D2D1_COLOR_F {
            a: 0.22 * a,
            ..theme.shadow_hard
        },
    );
    // 微流光棱镜细边（外移 0.5px，外溢光晕与流光细环完整贴合胶囊外缘，主体内部清透）
    let _ = draw_prism_halo_border_ex(
        ctx,
        brush,
        theme,
        rect(r.left - 0.5, r.top - 0.5, r.right + 0.5, r.bottom + 0.5),
        rad + 0.5,
        halo,
        a * 0.85,
        0.62,
        false,
        geo_cache,
    );
    fill_rrect_grad(
        ctx,
        r,
        rad,
        scale,
        D2D_POINT_2F {
            x: r.left,
            y: r.top,
        },
        D2D_POINT_2F {
            x: r.left,
            y: r.bottom,
        },
        &stops[..n_stops],
    );
    // 顶部微高光条
    fill_rrect(
        ctx,
        brush,
        rect(
            r.left + 10.0,
            r.top + 2.2,
            r.right - 10.0,
            r.top + 4.4,
        ),
        1.1,
        scale,
        D2D1_COLOR_F {
            a: 0.42 * a,
            r: 1.0,
            g: 1.0,
            b: 1.0,
        },
    );
    stroke_rrect_grad(
        ctx,
        r,
        rad,
        scale,
        1.15,
        D2D_POINT_2F {
            x: r.left,
            y: r.top,
        },
        D2D_POINT_2F {
            x: r.right,
            y: r.top,
        },
        &rim_stops[..n_rim_stops],
    );

    // 状态彩点：语言态 + 标点态
    let lang_dot = if english_mode {
        theme.status_idle
    } else {
        theme.status_active
    };
    let punct_dot = if en_punct_mode || english_mode {
        theme.status_idle
    } else {
        theme.sel_accent_bar
    };
    fill_dot(
        ctx,
        brush,
        r.left + 15.0,
        center_y,
        4.1,
        D2D1_COLOR_F {
            a: lang_dot.a * a,
            ..lang_dot
        },
    );
    fill_dot(
        ctx,
        brush,
        r.left + 24.0,
        center_y,
        2.5,
        D2D1_COLOR_F {
            a: punct_dot.a * a,
            ..punct_dot
        },
    );

    let label_bounds = rect(
        r.left + 30.0,
        r.top + 1.0,
        r.right - 8.0,
        r.bottom - 1.0,
    );
    unsafe {
        let prev_aa = ctx.GetTextAntialiasMode();
        let _ = ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        draw_toast_text_grayscale(ctx, brush, label, &fp.button, label_bounds, text_col);
        let _ = ctx.SetTextAntialiasMode(prev_aa);
    }

    unsafe {
        ctx.SetTransform(&prev_xf);
    }
}
