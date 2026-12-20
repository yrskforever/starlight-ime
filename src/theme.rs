//! 「汽水晴空 · Soda Sky」清新高级渐变色板
//!
//! - 日间「汽水晴空」：海盐冰蓝 → 雾白 → 樱花冰粉高明度空气感线性渐变 + 有色深墨字
//! - 夜间「暮海极光」：暮海靛蓝 + 极光薄荷 + 液态滑动胶囊，保持通透明亮度（杜绝沉闷死黑）
//! - 全量通过 WCAG 对比度单测（校验文字相对渐变中最差 stop 对比度与夜间亮度下限）

use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D1_GRADIENT_STOP};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorMode {
    Light,
    Dark,
}

/// 主题标识（当前公开版聚焦「汽水晴空 · Soda Sky」单主题，架构保留后续主题扩展点）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CraftStyle {
    /// 汽水晴空 · 晶透流沙立牌（海盐晴空/暮海极光 + 棱镜微色散倒角 + 液态果冻胶囊 + 薄膜虹彩吊卡）
    CrystalAcrylic,
}

impl CraftStyle {
    pub fn short_tag(self) -> &'static str {
        match self {
            Self::CrystalAcrylic => "SODA SKY · 汽水晴空",
        }
    }
}

pub const fn hex(rgb: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a,
    }
}

pub type Ramp = &'static [D2D1_GRADIENT_STOP];

pub const fn st(position: f32, rgb: u32, a: f32) -> D2D1_GRADIENT_STOP {
    D2D1_GRADIENT_STOP {
        position,
        color: hex(rgb, a),
    }
}

/// 径向空气光晕（cx/cy 为宽高比例，r 为 max(w,h) 比例；渲染时自动按 5 段高斯衰减展开）
#[derive(Clone, Copy, Debug)]
pub struct Glow {
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
    pub color: D2D1_COLOR_F,
}

pub const fn glow(cx: f32, cy: f32, r: f32, rgb: u32, a: f32) -> Glow {
    Glow {
        cx,
        cy,
        r,
        color: hex(rgb, a),
    }
}

// ── 主题 1 · 日「汽水晴空」（晴空 → 海盐薄荷 → 淡丁香 → 樱桃汽水白）──
const SODA_L_STAGE: Ramp = &[
    st(0.00, 0xE6F5FF, 1.0),
    st(0.35, 0xEEF9F7, 1.0),
    st(0.70, 0xF5F3FF, 1.0),
    st(1.00, 0xFFF0F4, 1.0),
];
const SODA_L_WALL: Ramp = &[
    st(0.0, 0xDDF3FF, 0.92),
    st(0.5, 0xE6E4FF, 0.86),
    st(1.0, 0xFFE3EC, 0.88),
];
const SODA_L_RIM: Ramp = &[
    st(0.00, 0xFFFFFF, 0.96),
    st(0.16, 0xD4F4FF, 0.88),
    st(0.30, 0xFFFFFF, 0.62),
    st(0.44, 0xFFD6E6, 0.50),
    st(0.60, 0xFFFFFF, 0.16),
    st(1.00, 0xFFFFFF, 0.0),
];
const SODA_L_SEL: Ramp = &[
    st(0.0, 0xEAF8FF, 1.0),
    st(0.45, 0xCDEBFF, 1.0),
    st(1.0, 0xD6E2FF, 1.0),
];
const SODA_L_SEL_RIM: Ramp = &[
    st(0.0, 0x8FD3F5, 0.95),
    st(0.55, 0xA9BDF5, 0.90),
    st(1.0, 0xF2A9C8, 0.95),
];
const SODA_L_TAB: Ramp = &[
    st(0.0, 0xD3F5EC, 1.0),
    st(0.5, 0xD4ECFF, 1.0),
    st(1.0, 0xE5E0FF, 1.0),
];
const SODA_L_BTN: Ramp = &[
    st(0.0, 0xCDEFFF, 1.0),
    st(0.5, 0xE3DDFF, 1.0),
    st(1.0, 0xFFDCE8, 1.0),
];
const SODA_L_BADGE: Ramp = &[st(0.0, 0xA6E1FA, 1.0), st(1.0, 0xBDC8FA, 1.0)];
const SODA_L_CHARM: Ramp = &[
    st(0.00, 0xD6F4FF, 0.92),
    st(0.25, 0xE9E2FF, 0.90),
    st(0.50, 0xFFE0EC, 0.90),
    st(0.75, 0xE2FBF0, 0.90),
    st(1.00, 0xD6F4FF, 0.92),
];
const SODA_L_TOAST_CN: Ramp = &[st(0.0, 0xFFE4EF, 1.0), st(1.0, 0xFFC9DC, 1.0)];
const SODA_L_TOAST_EN: Ramp = &[st(0.0, 0xD6F2FF, 1.0), st(1.0, 0xC4F1E2, 1.0)];

// ── 主题 1 · 夜「暮海极光」（清透暮海靛蓝 + 极光薄荷 + 冰蓝樱粉微光，告别死黑！）──
const SODA_D_STAGE: Ramp = &[
    st(0.0, 0x1B3556, 1.0),
    st(0.5, 0x17404F, 1.0),
    st(1.0, 0x1F3A5E, 1.0),
];
const SODA_D_WALL: Ramp = &[
    st(0.0, 0x4A7FAE, 0.60),
    st(0.5, 0x3D6C8E, 0.55),
    st(1.0, 0x4A6A92, 0.55),
];
const SODA_D_RIM: Ramp = &[
    st(0.00, 0xE6FFF8, 0.85),
    st(0.18, 0x8FF0D2, 0.70),
    st(0.34, 0xFFFFFF, 0.45),
    st(0.48, 0xFFB3CF, 0.38),
    st(0.64, 0x9CD4FF, 0.14),
    st(1.00, 0x9CD4FF, 0.0),
];
const SODA_D_SEL: Ramp = &[
    st(0.0, 0x2F5880, 1.0),
    st(0.5, 0x2B5178, 1.0),
    st(1.0, 0x265670, 1.0),
];
const SODA_D_SEL_RIM: Ramp = &[
    st(0.0, 0x7FF0D0, 0.95),
    st(0.55, 0x8CCBFF, 0.90),
    st(1.0, 0xFFA8C8, 0.90),
];
const SODA_D_TAB: Ramp = &[st(0.0, 0x2A5070, 1.0), st(1.0, 0x265A68, 1.0)];
const SODA_D_BTN: Ramp = &[st(0.0, 0x2C5A7C, 1.0), st(1.0, 0x2E5070, 1.0)];
const SODA_D_BADGE: Ramp = &[st(0.0, 0x8FE8D2, 1.0), st(1.0, 0x9CD4FF, 1.0)];
const SODA_D_CHARM: Ramp = &[
    st(0.00, 0x9CD4FF, 0.90),
    st(0.25, 0xB9C4FF, 0.88),
    st(0.50, 0xFFB8D4, 0.88),
    st(0.75, 0xA6F0DC, 0.88),
    st(1.00, 0x9CD4FF, 0.90),
];
const SODA_D_TOAST_CN: Ramp = &[st(0.0, 0x3B1E3A, 1.0), st(1.0, 0x55264A, 1.0)];
const SODA_D_TOAST_EN: Ramp = &[st(0.0, 0x143650, 1.0), st(1.0, 0x1C4A62, 1.0)];

#[derive(Clone, Copy, Debug)]
pub struct ThemeTokens {
    pub style: CraftStyle,
    pub mode: ColorMode,

    // 主舞台基础与卡片色
    pub stage_bg: D2D1_COLOR_F,
    pub stage_pattern: D2D1_COLOR_F,
    pub stage_card: D2D1_COLOR_F,
    pub stage_card_edge: D2D1_COLOR_F,
    pub stage_btn_fill: D2D1_COLOR_F,
    pub stage_btn_active_text: D2D1_COLOR_F,

    // 外壳、投影与内芯阅读区
    pub shadow_hard: D2D1_COLOR_F,
    pub frame_outer: D2D1_COLOR_F,
    pub frame_outer_hi: D2D1_COLOR_F,
    pub frame_outer_lo: D2D1_COLOR_F,
    pub frame_ring: D2D1_COLOR_F,
    pub frame_ring_alt: D2D1_COLOR_F,
    pub ink_outline: D2D1_COLOR_F,
    pub card_core: D2D1_COLOR_F,
    pub divider: D2D1_COLOR_F,

    // 选中胶囊与序号徽章
    pub sel_fill_top: D2D1_COLOR_F,
    pub sel_border: D2D1_COLOR_F,
    pub sel_accent_bar: D2D1_COLOR_F,
    pub sel_text: D2D1_COLOR_F,
    pub badge_text: D2D1_COLOR_F,

    // 耳标、五金与猫爪
    pub tab_text: D2D1_COLOR_F,
    pub gem_left: D2D1_COLOR_F,
    pub metal_base: D2D1_COLOR_F,
    pub metal_hi: D2D1_COLOR_F,
    pub metal_lo: D2D1_COLOR_F,
    pub paw_fill: D2D1_COLOR_F,
    pub paw_pad: D2D1_COLOR_F,

    // 高可读性有色深墨文字（彻底告别死黑 #000）
    pub text_primary: D2D1_COLOR_F,
    pub text_secondary: D2D1_COLOR_F,
    pub text_index: D2D1_COLOR_F,
    pub selection_bg: D2D1_COLOR_F,
    pub caret: D2D1_COLOR_F,
    pub composing_text: D2D1_COLOR_F,
    pub chip_fill: D2D1_COLOR_F,
    pub status_idle: D2D1_COLOR_F,
    pub status_active: D2D1_COLOR_F,

    // ── V7 清新高级渐变层 ──
    pub stage_ramp: Ramp,
    pub stage_glows: [Glow; 3],
    pub wall_ramp: Ramp,
    pub rim_ramp: Ramp,
    pub sel_ramp: Ramp,
    pub sel_rim_ramp: Ramp,
    pub sel_caustic: D2D1_COLOR_F,
    pub tab_ramp: Ramp,
    pub btn_active_ramp: Ramp,
    pub badge_ramp: Ramp,
    pub charm_ramp: Ramp,

    // ── 模式浮标（高对比琉璃色板）──
    pub toast_cn_ramp: Ramp,
    pub toast_en_ramp: Ramp,
    pub toast_text: D2D1_COLOR_F,

    // ── 02 Prism Prompt 同款棱镜边框光谱 ──
    pub prism_rim: [D2D1_COLOR_F; 4],
    pub prism_glow_alpha: f32,
    pub prism_ring_alpha: f32,

    // ── 高级光学底部动效底槽与光核色 ──
    pub accent_track: D2D1_COLOR_F,
    pub accent_core: D2D1_COLOR_F,
}

impl ThemeTokens {
    pub fn resolve(style: CraftStyle, mode: ColorMode) -> Self {
        match (style, mode) {
            // ── 主题 1 · 日「汽水晴空」──
            (CraftStyle::CrystalAcrylic, ColorMode::Light) => Self {
                style,
                mode,
                stage_bg: hex(0xEEF9F7, 1.0),
                stage_pattern: hex(0x8CBEE0, 0.22),
                stage_card: hex(0xFFFFFF, 0.72),
                stage_card_edge: hex(0xCFE6F7, 1.0),
                stage_btn_fill: hex(0xFFFFFF, 0.78),
                stage_btn_active_text: hex(0x14325C, 1.0),

                shadow_hard: hex(0x3A78B8, 0.16),
                frame_outer: hex(0xD8EEFF, 0.88),
                frame_outer_hi: hex(0xFFFFFF, 0.96),
                frame_outer_lo: hex(0x7FB0D8, 0.55),
                frame_ring: hex(0xF9FCFF, 0.94),
                frame_ring_alt: hex(0xC9E0F2, 0.85),
                ink_outline: hex(0x2A4A72, 0.80),
                card_core: hex(0xFBFDFF, 0.96),
                divider: hex(0xD6E8F5, 0.90),

                sel_fill_top: hex(0xFFFFFF, 0.85),
                sel_border: hex(0x8CC6F0, 1.0),
                sel_accent_bar: hex(0xF06A9B, 1.0),
                sel_text: hex(0x0F2B52, 1.0),
                badge_text: hex(0x0F2B52, 1.0),

                tab_text: hex(0x0E3A4E, 1.0),
                gem_left: hex(0xF06A9B, 1.0),
                metal_base: hex(0xC6DAEA, 1.0),
                metal_hi: hex(0xFFFFFF, 1.0),
                metal_lo: hex(0x7D9AB8, 1.0),
                paw_fill: hex(0xFFFFFF, 1.0),
                paw_pad: hex(0xFFB3C8, 1.0),

                text_primary: hex(0x14325C, 1.0),
                text_secondary: hex(0x46607F, 1.0),
                text_index: hex(0x557292, 1.0),
                selection_bg: hex(0xBFE3FF, 0.60),
                caret: hex(0xF06A9B, 1.0),
                composing_text: hex(0x1D5FA6, 1.0),
                chip_fill: hex(0xEEF6FC, 1.0),
                status_idle: hex(0x1FA389, 1.0),
                status_active: hex(0xF06A9B, 1.0),

                stage_ramp: SODA_L_STAGE,
                stage_glows: [
                    glow(0.18, 0.12, 0.55, 0xBDE6FF, 0.58),
                    glow(0.86, 0.90, 0.45, 0xFFD0DF, 0.45),
                    glow(0.10, 0.80, 0.40, 0xC6F2E2, 0.40),
                ],
                wall_ramp: SODA_L_WALL,
                rim_ramp: SODA_L_RIM,
                sel_ramp: SODA_L_SEL,
                sel_rim_ramp: SODA_L_SEL_RIM,
                sel_caustic: hex(0xFFFFFF, 0.55),
                tab_ramp: SODA_L_TAB,
                btn_active_ramp: SODA_L_BTN,
                badge_ramp: SODA_L_BADGE,
                charm_ramp: SODA_L_CHARM,
                toast_cn_ramp: SODA_L_TOAST_CN,
                toast_en_ramp: SODA_L_TOAST_EN,
                toast_text: hex(0x0B2A44, 1.0),
                prism_rim: [
                    hex(0x14C8FF, 1.0),
                    hex(0x7458FF, 1.0),
                    hex(0xFF42A8, 1.0),
                    hex(0xFF9632, 1.0),
                ],
                prism_glow_alpha: 0.42,
                prism_ring_alpha: 0.92,
                accent_track: hex(0x6C98C4, 0.22),
                accent_core: hex(0xFFFFFF, 0.98),
            },

            // ── 主题 1 · 夜「暮海极光」──
            (CraftStyle::CrystalAcrylic, ColorMode::Dark) => Self {
                style,
                mode,
                stage_bg: hex(0x17404F, 1.0),
                stage_pattern: hex(0x7FB8E0, 0.15),
                stage_card: hex(0x22405F, 0.74),
                stage_card_edge: hex(0x3A6088, 1.0),
                stage_btn_fill: hex(0x26476A, 0.82),
                stage_btn_active_text: hex(0xFFFFFF, 1.0),

                shadow_hard: hex(0x06182C, 0.40),
                frame_outer: hex(0x3C6A92, 0.55),
                frame_outer_hi: hex(0xBFF6EA, 0.75),
                frame_outer_lo: hex(0x3B5A7E, 0.80),
                frame_ring: hex(0x22405F, 0.94),
                frame_ring_alt: hex(0x16304A, 0.90),
                ink_outline: hex(0x9CC8EA, 0.70),
                card_core: hex(0x1E3A58, 0.96),
                divider: hex(0xBFE6FF, 0.14),

                sel_fill_top: hex(0xE6FFF8, 0.16),
                sel_border: hex(0x6FD9C4, 1.0),
                sel_accent_bar: hex(0xFF8FB8, 1.0),
                sel_text: hex(0xFFFFFF, 1.0),
                badge_text: hex(0x0F2E4A, 1.0),

                tab_text: hex(0xEAFBFF, 1.0),
                gem_left: hex(0xFF8FB8, 1.0),
                metal_base: hex(0x9DB8D2, 1.0),
                metal_hi: hex(0xF0FBFF, 1.0),
                metal_lo: hex(0x4D6A8A, 1.0),
                paw_fill: hex(0xF2F8FF, 1.0),
                paw_pad: hex(0xFF9EC2, 1.0),

                text_primary: hex(0xF1FAFF, 1.0),
                text_secondary: hex(0xA8C4DE, 1.0),
                text_index: hex(0x8FB0CF, 1.0),
                selection_bg: hex(0x3F7AA8, 0.55),
                caret: hex(0x7FF0D0, 1.0),
                composing_text: hex(0xA6F0DC, 1.0),
                chip_fill: hex(0x24476A, 1.0),
                status_idle: hex(0x6FE8C8, 1.0),
                status_active: hex(0xFF8FB8, 1.0),

                stage_ramp: SODA_D_STAGE,
                stage_glows: [
                    glow(0.25, 0.05, 0.65, 0x5FE3C2, 0.22),
                    glow(0.80, 0.20, 0.50, 0x6BB8FF, 0.18),
                    glow(0.88, 0.92, 0.35, 0xFF9EC2, 0.12),
                ],
                wall_ramp: SODA_D_WALL,
                rim_ramp: SODA_D_RIM,
                sel_ramp: SODA_D_SEL,
                sel_rim_ramp: SODA_D_SEL_RIM,
                sel_caustic: hex(0x8FF0D2, 0.24),
                tab_ramp: SODA_D_TAB,
                btn_active_ramp: SODA_D_BTN,
                badge_ramp: SODA_D_BADGE,
                charm_ramp: SODA_D_CHARM,
                toast_cn_ramp: SODA_D_TOAST_CN,
                toast_en_ramp: SODA_D_TOAST_EN,
                toast_text: hex(0xF4FCFF, 1.0),
                prism_rim: [
                    hex(0x57E5FF, 1.0),
                    hex(0x7C6EFF, 1.0),
                    hex(0xFF52B8, 1.0),
                    hex(0xFFAA4C, 1.0),
                ],
                prism_glow_alpha: 0.62,
                prism_ring_alpha: 0.98,
                accent_track: hex(0x98D4FF, 0.16),
                accent_core: hex(0xF6FBFF, 0.98),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lin(c: f32) -> f64 {
        let c = c as f64;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn lum(c: D2D1_COLOR_F) -> f64 {
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    fn contrast(a: D2D1_COLOR_F, b: D2D1_COLOR_F) -> f64 {
        let (l1, l2) = (lum(a), lum(b));
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    fn worst(text: D2D1_COLOR_F, ramp: Ramp) -> f64 {
        ramp.iter()
            .map(|s| contrast(text, s.color))
            .fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn soda_sky_wcag_gradient_and_night_luminance() {
        for style in [CraftStyle::CrystalAcrylic] {
            for mode in [ColorMode::Light, ColorMode::Dark] {
                let t = ThemeTokens::resolve(style, mode);
                assert!(
                    contrast(t.text_primary, t.card_core) >= 7.0,
                    "{:?} {:?} primary contrast too low: {:.2}",
                    style,
                    mode,
                    contrast(t.text_primary, t.card_core)
                );
                assert!(
                    contrast(t.text_secondary, t.card_core) >= 4.5,
                    "{:?} {:?} secondary contrast too low: {:.2}",
                    style,
                    mode,
                    contrast(t.text_secondary, t.card_core)
                );
                assert!(
                    contrast(t.text_index, t.card_core) >= 4.5,
                    "{:?} {:?} index contrast too low: {:.2}",
                    style,
                    mode,
                    contrast(t.text_index, t.card_core)
                );
                assert!(
                    worst(t.sel_text, t.sel_ramp) >= 7.0,
                    "{:?} {:?} sel worst stop contrast too low: {:.2}",
                    style,
                    mode,
                    worst(t.sel_text, t.sel_ramp)
                );
                assert!(
                    worst(t.tab_text, t.tab_ramp) >= 7.0,
                    "{:?} {:?} tab worst stop contrast too low: {:.2}",
                    style,
                    mode,
                    worst(t.tab_text, t.tab_ramp)
                );
                assert!(
                    worst(t.stage_btn_active_text, t.btn_active_ramp) >= 7.0,
                    "{:?} {:?} btn worst stop contrast too low: {:.2}",
                    style,
                    mode,
                    worst(t.stage_btn_active_text, t.btn_active_ramp)
                );
                assert!(
                    worst(t.badge_text, t.badge_ramp) >= 4.5,
                    "{:?} {:?} badge worst stop contrast too low: {:.2}",
                    style,
                    mode,
                    worst(t.badge_text, t.badge_ramp)
                );
                assert!(
                    contrast(t.composing_text, t.stage_card) >= 4.5,
                    "{:?} {:?} composing contrast too low: {:.2}",
                    style,
                    mode,
                    contrast(t.composing_text, t.stage_card)
                );
                assert!(
                    contrast(t.text_secondary, t.chip_fill) >= 4.5,
                    "{:?} {:?} disabled/chip secondary contrast too low: {:.2}",
                    style,
                    mode,
                    contrast(t.text_secondary, t.chip_fill)
                );
                if mode == ColorMode::Dark {
                    assert!(
                        lum(t.card_core) >= 0.03,
                        "{:?} 深夜卡芯过暗（拒绝死黑）: lum={:.4}",
                        style,
                        lum(t.card_core)
                    );
                }
            }
        }
    }

    #[test]
    fn toast_text_has_wcag_aaa_contrast_on_both_mode_ramps() {
        for style in [CraftStyle::CrystalAcrylic] {
            for mode in [ColorMode::Light, ColorMode::Dark] {
                let t = ThemeTokens::resolve(style, mode);
                let cn = worst(t.toast_text, t.toast_cn_ramp);
                assert!(
                    cn >= 7.0,
                    "{:?} {:?} toast_text on toast_cn_ramp contrast too low: {:.2}",
                    style,
                    mode,
                    cn
                );
                let en = worst(t.toast_text, t.toast_en_ramp);
                assert!(
                    en >= 7.0,
                    "{:?} {:?} toast_text on toast_en_ramp contrast too low: {:.2}",
                    style,
                    mode,
                    en
                );
            }
        }
    }
}
