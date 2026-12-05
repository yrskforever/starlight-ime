//! V7 清新高级渐变双绝几何与光学渲染引擎（Opus 5.5 联合设计落地）
//!
//! 1. 「汽水晴空 / 暮海极光 · 晶透流沙立牌」（CrystalAcrylic）
//!    - 棱镜色散倒角：左上 60% 主倒角 + 外移 #9FE8FF / 内缩 #FFB3D1 0.75px 微色散弧 + 右下柔和海蓝背光
//!    - 6 层液态果冻胶囊：彩色接触影 + 海盐苏打渐变 + 底部凸透镜焦散 + 顶高光弧 + 闪点 + 虹彩细边 + SQUASH 15% 体积守恒
//!    - 角度驱动薄膜虹彩单摆吊卡 + 窄窗扫光带 + 猫猫发色柔和渗光 + 彩色肉垫接触阴影
//! 2. 「风铃花笺 / 夏夜竹影 · 晴窗水彩」（FurinWatercolor）
//!    - 晴窗和纸渐变侧沿 + 水彩湿边 + 两端 4 齿锯齿撕边和纸胶带耳标/按钮
//!    - 哑光水蜜桃/夜樱水彩晕染选中胶囊（1px 湿边 + 左缘颜料沉积 + 5px 押花瓣）
//!    - 右上角二级滞后摆「透明玻璃风铃 + 短册纸条」+ 底部樱贝砂/夏夜萤火微粒槽

use windows::core::{Interface, Result};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_GRADIENT_STOP,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1Geometry, ID2D1PathGeometry1,
    ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL,
    D2D1_COMBINE_MODE, D2D1_COMBINE_MODE_EXCLUDE, D2D1_COMBINE_MODE_INTERSECT,
    D2D1_COMBINE_MODE_UNION, D2D1_ELLIPSE, D2D1_ROUNDED_RECT, D2D1_SWEEP_DIRECTION_CLOCKWISE,
};

use crate::charm_physics::{PendulumCharm, QuicksandChamber, SequinShape};
use crate::dcomp::{
    draw_bitmap_rect, fill_dot, fill_ellipse_b, fill_radial_glow, fill_rrect, fill_rrect_grad,
    make_optical_grad_brush, rect, snap_fill, stroke_ellipse_b, stroke_rrect_grad,
    stroke_rrect_optical_bevel, stroke_rrect_px,
};
use crate::theme::{hex, ColorMode, CraftStyle, ThemeTokens};

/// 严格同心圆角常量：R_inner = R_outer - P
pub const R_OUTER: f32 = 16.0;
pub const PAD_CERAMIC: f32 = 5.0;
pub const R_INNER: f32 = R_OUTER - PAD_CERAMIC; // 11.0
pub const R_PILL: f32 = 8.0; // 内芯再缩 3px → 11.0 - 3.0 = 8.0

#[inline]
fn p(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}

fn make_rrect_geo(f: &ID2D1Factory1, r: D2D_RECT_F, radius: f32) -> Result<ID2D1Geometry> {
    let rr = D2D1_ROUNDED_RECT {
        rect: r,
        radiusX: radius,
        radiusY: radius,
    };
    let g = unsafe { f.CreateRoundedRectangleGeometry(&rr)? };
    g.cast()
}

fn combine(
    f: &ID2D1Factory1,
    a: &ID2D1Geometry,
    b: &ID2D1Geometry,
    mode: D2D1_COMBINE_MODE,
) -> Result<ID2D1Geometry> {
    let out: ID2D1PathGeometry1 = unsafe { f.CreatePathGeometry()? };
    let sink = unsafe { out.Open()? };
    unsafe {
        a.CombineWithGeometry(b, mode, None, 0.25, &sink)?;
        sink.Close()?;
    }
    out.cast()
}

fn make_poly_geo(f: &ID2D1Factory1, pts: &[(f32, f32)]) -> Result<ID2D1Geometry> {
    let g: ID2D1PathGeometry1 = unsafe { f.CreatePathGeometry()? };
    let sink = unsafe { g.Open()? };
    unsafe {
        if let Some(&(x0, y0)) = pts.first() {
            sink.BeginFigure(p(x0, y0), D2D1_FIGURE_BEGIN_FILLED);
            for &(x, y) in pts.iter().skip(1) {
                sink.AddLine(p(x, y));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        sink.Close()?;
    }
    g.cast()
}

fn make_circle_geo(f: &ID2D1Factory1, cx: f32, cy: f32, r: f32) -> Result<ID2D1Geometry> {
    let g = unsafe {
        f.CreateEllipseGeometry(&D2D1_ELLIPSE {
            point: p(cx, cy),
            radiusX: r,
            radiusY: r,
        })?
    };
    g.cast()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FrameCacheKey {
    style: CraftStyle,
    show_cat: bool,
    is_chat: bool,
    w_q: i32,
    h_q: i32,
    cat_cx_q: i32,
}

impl FrameCacheKey {
    fn new(style: CraftStyle, show_cat: bool, is_chat: bool, w: f32, h: f32, cat_cx: f32) -> Self {
        Self {
            style,
            show_cat,
            is_chat,
            w_q: (w * 2.0).round() as i32,
            h_q: (h * 2.0).round() as i32,
            cat_cx_q: (cat_cx * 2.0).round() as i32,
        }
    }
}

pub struct CachedV7Frame {
    key: FrameCacheKey,
    pub acrylic_shell: Option<ID2D1Geometry>,
    pub acrylic_outline: Option<ID2D1Geometry>,
    pub acrylic_shine1: Option<ID2D1Geometry>,
    pub acrylic_shine2: Option<ID2D1Geometry>,
}

pub struct FrameGeoCache {
    cached: Option<CachedV7Frame>,
}

impl FrameGeoCache {
    pub fn new() -> Self {
        Self { cached: None }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_or_build(
        &mut self,
        f: &ID2D1Factory1,
        style: CraftStyle,
        show_cat: bool,
        is_chat: bool,
        w: f32,
        h: f32,
        cat_cx: f32,
        cat_diecut_norm: &[(f32, f32)],
    ) -> Result<&CachedV7Frame> {
        let key = FrameCacheKey::new(style, show_cat, is_chat, w, h, cat_cx);
        if self.cached.as_ref().map(|c| c.key == key).unwrap_or(false) {
            return Ok(self.cached.as_ref().unwrap());
        }
        let built = match style {
            CraftStyle::CrystalAcrylic => {
                build_crystal_acrylic_geo(f, key, show_cat, w, h, cat_cx, cat_diecut_norm)?
            }
        };
        self.cached = Some(built);
        Ok(self.cached.as_ref().unwrap())
    }
}

fn build_crystal_acrylic_geo(
    f: &ID2D1Factory1,
    key: FrameCacheKey,
    show_cat: bool,
    w: f32,
    h: f32,
    cat_cx: f32,
    cat_diecut_norm: &[(f32, f32)],
) -> Result<CachedV7Frame> {
    let base_rect = make_rrect_geo(f, rect(0.0, 0.0, w, h), R_OUTER)?;

    let merged = if show_cat && cat_diecut_norm.len() >= 8 {
        let cat_size = 78.0_f32;
        let cat_left = cat_cx - cat_size * 0.5;
        let cat_top = -54.0_f32;
        let pts: Vec<(f32, f32)> = cat_diecut_norm
            .iter()
            .map(|&(nx, ny)| (cat_left + nx * cat_size, cat_top + ny * cat_size))
            .collect();
        let cat_poly = make_poly_geo(f, &pts)?;
        let neck = make_rrect_geo(f, rect(cat_cx - 32.0, -14.0, cat_cx + 32.0, 14.0), 10.0)?;
        let u1 = combine(f, &base_rect, &cat_poly, D2D1_COMBINE_MODE_UNION)?;
        combine(f, &u1, &neck, D2D1_COMBINE_MODE_UNION)?
    } else {
        base_rect
    };

    let hole_x = w - 11.5;
    let hole_y = 11.5;
    let hole = make_circle_geo(f, hole_x, hole_y, 3.3)?;
    let shell = combine(f, &merged, &hole, D2D1_COMBINE_MODE_EXCLUDE)?;

    let top_y = if show_cat { -68.0 } else { -8.0 };
    let bot_y = h + 10.0;
    let slant = (bot_y - top_y) * 0.52;

    let s1_x = (w * 0.62).max(165.0);
    let band1 = make_poly_geo(
        f,
        &[
            (s1_x, top_y),
            (s1_x + 24.0, top_y),
            (s1_x + 24.0 - slant, bot_y),
            (s1_x - slant, bot_y),
        ],
    )?;
    let s2_x = s1_x + 34.0;
    let band2 = make_poly_geo(
        f,
        &[
            (s2_x, top_y),
            (s2_x + 9.0, top_y),
            (s2_x + 9.0 - slant, bot_y),
            (s2_x - slant, bot_y),
        ],
    )?;
    let shine1 = combine(f, &shell, &band1, D2D1_COMBINE_MODE_INTERSECT)?;
    let shine2 = combine(f, &shell, &band2, D2D1_COMBINE_MODE_INTERSECT)?;

    Ok(CachedV7Frame {
        key,
        acrylic_shell: Some(shell.clone()),
        acrylic_outline: Some(shell),
        acrylic_shine1: Some(shine1),
        acrylic_shine2: Some(shine2),
    })
}

// ══════════════════════════════════════════════════════════════════════════════
// 主题 1「汽水晴空 / 暮海极光 · 晶透流沙立牌」底层外壳 & 棱镜色散倒角
// ══════════════════════════════════════════════════════════════════════════════

#[allow(clippy::too_many_arguments)]
pub fn draw_crystal_acrylic_underlay(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    frame: &CachedV7Frame,
    theme: &ThemeTokens,
    cat_bmp: Option<&ID2D1Bitmap1>,
    cat_hair_tint: [f32; 3],
    ox: f32,
    oy: f32,
    w: f32,
    h: f32,
    cat_cx: f32,
    scale: f32,
    is_chat: bool,
) {
    unsafe {
        let sx = snap_fill(ox, scale);
        let sy = snap_fill(oy, scale);
        let px1 = 1.0 / scale;
        let is_light = theme.mode == ColorMode::Light;
        let mut prev = Matrix3x2::default();
        ctx.GetTransform(&mut prev);

        if let (Some(shell), Some(outline)) = (&frame.acrylic_shell, &frame.acrylic_outline) {
            // L0: 彩色空气投影（晴空蓝/深海蓝，绝不用死灰/死黑）
            let shadow_layers: [(f32, f32, f32); 3] = if is_light {
                [(0.0, 2.5, 0.08), (0.0, 5.5, 0.06), (0.0, 10.0, 0.035)]
            } else {
                [(0.0, 2.5, 0.22), (0.0, 6.0, 0.14), (0.0, 11.0, 0.08)]
            };
            for (dx, dy, a) in shadow_layers {
                ctx.SetTransform(&Matrix3x2::translation(sx + dx, sy + dy));
                brush.SetColor(&D2D1_COLOR_F {
                    a,
                    ..theme.shadow_hard
                });
                ctx.FillGeometry(shell, brush, None);
            }

            // L1: 厚切清透渐变水晶侧壁（wall_ramp 晴空→淡丁香→樱粉 / 暮海渐变）
            ctx.SetTransform(&Matrix3x2::translation(sx + 2.2, sy + 2.8));
            if let Some(wall_grad) =
                make_optical_grad_brush(ctx, p(0.0, -52.0), p(0.0, h), theme.wall_ramp)
            {
                ctx.FillGeometry(shell, &wall_grad, None);
            } else {
                brush.SetColor(&theme.frame_outer);
                ctx.FillGeometry(shell, brush, None);
            }
            brush.SetColor(&theme.frame_outer_lo);
            ctx.DrawGeometry(outline, brush, px1, None);

            // L2: 正面透明水晶板 + 定向受光棱镜倒角
            ctx.SetTransform(&Matrix3x2::translation(sx, sy));
            brush.SetColor(&hex(
                if is_light { 0xFFFFFF } else { 0x26486B },
                if is_light { 0.72 } else { 0.48 },
            ));
            ctx.FillGeometry(shell, brush, None);
            if let Some(rim_grad) =
                make_optical_grad_brush(ctx, p(0.0, -48.0), p(w * 0.75, h * 0.75), theme.rim_ramp)
            {
                ctx.DrawGeometry(outline, &rim_grad, 1.8 / scale, None);
            }
        }

        ctx.SetTransform(&prev);

        // L3: 猫猫发色柔和渗光 + 破框立绘（绝招 ⑤：运行时真实发色映在水晶玻璃上！）
        if let Some(bmp) = cat_bmp {
            let cat_size = 78.0_f32;
            let cat_left = sx + cat_cx - cat_size * 0.5;
            let cat_top = sy - 54.0;
            let bleed_color = D2D1_COLOR_F {
                r: cat_hair_tint[0],
                g: cat_hair_tint[1],
                b: cat_hair_tint[2],
                a: if is_light { 0.22 } else { 0.14 },
            };
            fill_radial_glow(ctx, sx + cat_cx, sy - 6.0, 48.0, 26.0, bleed_color);

            draw_bitmap_rect(
                ctx,
                bmp,
                rect(
                    cat_left + 1.2,
                    cat_top + 1.0,
                    cat_left + cat_size + 1.2,
                    cat_top + cat_size + 1.0,
                ),
                0.14,
            );
            draw_bitmap_rect(
                ctx,
                bmp,
                rect(cat_left, cat_top, cat_left + cat_size, cat_top + cat_size),
                1.0,
            );
        }

        // L4: 陶瓷晶透圆角包边 + 绝招 ① 棱镜色散倒角（只在左上 35% 出现一丝冷暖玻璃折射！）
        let ceramic_r = rect(sx + 1.0, sy + 1.0, sx + w - 1.0, sy + h - 1.0);
        fill_rrect(ctx, brush, ceramic_r, R_OUTER - 1.0, scale, theme.frame_ring);

        // 绝招 ① 色散冷边（外移 -0.5, -0.5，#9FE8FF，仅左上 0..0.35 段可见）
        let disp_cool = [
            D2D1_GRADIENT_STOP { position: 0.00, color: hex(0x9FE8FF, if is_light { 0.58 } else { 0.45 }) },
            D2D1_GRADIENT_STOP { position: 0.35, color: hex(0x9FE8FF, 0.0) },
            D2D1_GRADIENT_STOP { position: 1.00, color: hex(0x9FE8FF, 0.0) },
        ];
        stroke_rrect_grad(
            ctx,
            rect(ceramic_r.left - 0.5, ceramic_r.top - 0.5, ceramic_r.right - 0.5, ceramic_r.bottom - 0.5),
            R_OUTER - 1.0,
            scale,
            0.85,
            p(ceramic_r.left, ceramic_r.top),
            p(ceramic_r.right, ceramic_r.bottom),
            &disp_cool,
        );
        // 绝招 ① 色散暖边（内缩 1px，#FFB3D1，仅左上 0..0.35 段可见）
        let disp_warm = [
            D2D1_GRADIENT_STOP { position: 0.00, color: hex(0xFFB3D1, if is_light { 0.52 } else { 0.38 }) },
            D2D1_GRADIENT_STOP { position: 0.35, color: hex(0xFFB3D1, 0.0) },
            D2D1_GRADIENT_STOP { position: 1.00, color: hex(0xFFB3D1, 0.0) },
        ];
        stroke_rrect_grad(
            ctx,
            rect(ceramic_r.left + 1.0, ceramic_r.top + 1.0, ceramic_r.right - 1.0, ceramic_r.bottom - 1.0),
            (R_OUTER - 2.0).max(4.0),
            scale,
            0.85,
            p(ceramic_r.left, ceramic_r.top),
            p(ceramic_r.right, ceramic_r.bottom),
            &disp_warm,
        );
        // 绝招 ① 主受光倒角（左上 60% 亮 → 后段淡出到 0，严禁整圈均亮）
        stroke_rrect_grad(
            ctx,
            ceramic_r,
            R_OUTER - 1.0,
            scale,
            1.35,
            p(ceramic_r.left, ceramic_r.top),
            p(ceramic_r.left + w * 0.62, ceramic_r.top + h * 0.62),
            theme.rim_ramp,
        );
        // 绝招 ① 右下背光柔和海蓝收边（0.5→1.0 淡入）
        let back_rim = [
            D2D1_GRADIENT_STOP { position: 0.00, color: D2D1_COLOR_F { a: 0.0, ..theme.frame_outer_lo } },
            D2D1_GRADIENT_STOP { position: 0.50, color: D2D1_COLOR_F { a: 0.0, ..theme.frame_outer_lo } },
            D2D1_GRADIENT_STOP { position: 1.00, color: theme.frame_outer_lo },
        ];
        stroke_rrect_grad(
            ctx,
            ceramic_r,
            R_OUTER - 1.0,
            scale,
            1.0,
            p(ceramic_r.left, ceramic_r.top),
            p(ceramic_r.right, ceramic_r.bottom),
            &back_rim,
        );

        // 内芯高对比空气洁净阅读区（严格同心圆角 R_inner = 11.0）
        let bottom_reserve = if is_chat { 15.0 } else { 15.5 };
        let core_r = rect(
            sx + PAD_CERAMIC,
            sy + PAD_CERAMIC,
            sx + w - PAD_CERAMIC,
            sy + h - bottom_reserve,
        );
        fill_rrect(ctx, brush, core_r, R_INNER, scale, theme.card_core);
        stroke_rrect_optical_bevel(
            ctx,
            core_r,
            R_INNER,
            scale,
            1.0,
            theme.frame_ring_alt,
            theme.divider,
            D2D1_COLOR_F {
                a: if is_light { 0.85 } else { 0.25 },
                ..theme.frame_outer_hi
            },
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_crystal_acrylic_overlay(
    ctx: &ID2D1DeviceContext,
    f: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    frame: &CachedV7Frame,
    theme: &ThemeTokens,
    quicksand: &QuicksandChamber,
    charm: &PendulumCharm,
    ox: f32,
    oy: f32,
    w: f32,
    h: f32,
    cat_cx: f32,
    show_cat: bool,
    scale: f32,
) {
    unsafe {
        let sx = snap_fill(ox, scale);
        let sy = snap_fill(oy, scale);
        let is_light = theme.mode == ColorMode::Light;

        // L5: 底部 10px 汽水水晶流沙槽（5 色清新流沙 + 顶部折射高光条）
        let qs_r = rect(sx + 10.0, sy + h - 12.5, sx + w - 10.0, sy + h - 3.5);
        fill_rrect(ctx, brush, qs_r, 4.5, scale, theme.card_sub);
        ctx.PushAxisAlignedClip(&qs_r, D2D1_ANTIALIAS_MODE_ALIASED);
        let qw = qs_r.right - qs_r.left;
        let qh = qs_r.bottom - qs_r.top;
        for seq in &quicksand.sequins {
            let px = qs_r.left + seq.nx * qw;
            let py = qs_r.top + seq.ny * qh;
            let col = theme.sand[seq.palette_idx % theme.sand.len()];
            match seq.shape {
                SequinShape::Dot => fill_dot(ctx, brush, px, py, seq.size * 0.92, col),
                SequinShape::Heart => {
                    draw_mini_heart(ctx, f, brush, px, py, seq.size * 0.90, seq.rot, col)
                }
                SequinShape::MiniPaw => {
                    draw_mini_paw(ctx, brush, px, py, seq.size * 0.80, col)
                }
            }
        }
        fill_rrect(
            ctx,
            brush,
            rect(qs_r.left + 4.0, qs_r.top + 1.0, qs_r.right - 4.0, qs_r.top + 3.2),
            1.2,
            scale,
            hex(0xFFFFFF, if is_light { 0.62 } else { 0.18 }),
        );
        ctx.PopAxisAlignedClip();
        stroke_rrect_optical_bevel(
            ctx,
            qs_r,
            4.5,
            scale,
            1.0,
            theme.frame_ring_alt,
            theme.divider,
            D2D1_COLOR_F {
                a: if is_light { 0.88 } else { 0.30 },
                ..theme.frame_outer_hi
            },
        );

        // L6: 极克制斜切水晶反光带
        let mut prev = Matrix3x2::default();
        ctx.GetTransform(&mut prev);
        ctx.SetTransform(&Matrix3x2::translation(sx, sy));
        if let Some(s1) = &frame.acrylic_shine1 {
            brush.SetColor(&hex(0xFFFFFF, if is_light { 0.24 } else { 0.08 }));
            ctx.FillGeometry(s1, brush, None);
        }
        if let Some(s2) = &frame.acrylic_shine2 {
            brush.SetColor(&hex(0xFFFFFF, if is_light { 0.14 } else { 0.05 }));
            ctx.FillGeometry(s2, brush, None);
        }
        ctx.SetTransform(&prev);

        // L7: 右上打孔 + 冰晶银外垂球链 + 绝招 ④ 角度驱动薄膜虹彩猫爪吊卡（随单摆角变色扫光！）
        let hole_x = sx + w - 11.5;
        let hole_y = sy + 11.5;
        stroke_ellipse_b(ctx, brush, hole_x, hole_y, 3.4, 3.4, 1.1 / scale, theme.metal_lo);
        stroke_ellipse_b(ctx, brush, hole_x + 4.5, hole_y + 1.0, 3.8, 2.4, 1.1 / scale, theme.metal_base);
        draw_iridescent_paw_charm(
            ctx,
            f,
            brush,
            theme,
            hole_x + 8.5,
            hole_y + 2.0,
            charm.angle as f32,
            scale,
        );

        // L8: 搭在立牌顶缘的干净软萌猫爪 + 绝招 ⑤ 彩色肉垫接触投影
        if show_cat {
            draw_pressed_acrylic_paws(ctx, f, brush, theme, sx + cat_cx, sy + 3.0, scale);
        }
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// 汽水晴空 · 6 层液态果冻胶囊（彩色接触投影 + 海盐苏打渐变 + 底部焦散 + 顶高光弧 + 闪点 + 虹彩细边 + SQUASH 15%）
// ══════════════════════════════════════════════════════════════════════════════

#[allow(clippy::too_many_arguments)]
pub fn draw_v7_selected_pill(
    ctx: &ID2D1DeviceContext,
    f: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    theme: &ThemeTokens,
    raw_r: D2D_RECT_F,
    vel_x: f32,
    scale: f32,
) {
    // 体积守恒 SQUASH 15%：sx = 1 + 0.15 * clamp(|v|/v_max), sy = 1 / sx
    let speed_norm = (vel_x.abs() / 1400.0).clamp(0.0, 1.0);
    let sx_fac = 1.0 + 0.15 * speed_norm;
    let sy_fac = 1.0 / sx_fac;
    let cx = (raw_r.left + raw_r.right) * 0.5;
    let cy = (raw_r.top + raw_r.bottom) * 0.5;
    let hw = (raw_r.right - raw_r.left).max(12.0) * 0.5 * sx_fac;
    let hh = (raw_r.bottom - raw_r.top).max(12.0) * 0.5 * sy_fac;
    let r = rect(cx - hw, cy - hh, cx + hw, cy + hh);
    let rw = r.right - r.left;
    let rh = r.bottom - r.top;

    // 液态滞后高光偏移（-v*0.012 限幅 ±3px）与反向焦散偏移（+v*0.008）
    let lag_hi = (-vel_x * 0.012).clamp(-3.0, 3.0);
    let lag_caustic = (vel_x * 0.008).clamp(-2.4, 2.4);
    let is_light = theme.mode == ColorMode::Light;

    match theme.style {
        CraftStyle::CrystalAcrylic => {
            // L0: 彩色接触投影（sel_border@0.22 → 0，绝不用黑色或 GaussianBlur）
            fill_radial_glow(
                ctx,
                cx,
                r.bottom + 2.5,
                rw * 0.54,
                rh * 0.32,
                D2D1_COLOR_F {
                    a: if is_light { 0.24 } else { 0.30 },
                    ..theme.sel_border
                },
            );

            // L1: 海盐苏打 / 暮海玻璃竖向渐变主体（同心圆角 R_PILL = 8.0）
            fill_rrect_grad(
                ctx,
                r,
                R_PILL,
                scale,
                p(r.left, r.top),
                p(r.left, r.bottom),
                theme.sel_ramp,
            );

            // 裁切内部光学层
            unsafe {
                ctx.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            // L2: 底部焦散（凸透镜聚光，夜间严守文字保护区 0.90h / ry 0.20h）
            let caustic_cy = r.top + rh * if is_light { 0.82 } else { 0.90 };
            let caustic_ry = rh * if is_light { 0.30 } else { 0.20 };
            fill_radial_glow(
                ctx,
                cx + lag_caustic,
                caustic_cy,
                rw * 0.42,
                caustic_ry,
                theme.sel_caustic,
            );

            // L3: 顶部高光弧（内缩 1.5px，高度日间 46% / 夜间 30%，滞后晃动模拟液体！）
            let hi_h = rh * if is_light { 0.46 } else { 0.30 };
            let hi_r = rect(
                r.left + 1.5 + lag_hi,
                r.top + 1.2,
                r.right - 1.5 + lag_hi,
                r.top + 1.2 + hi_h,
            );
            let hi_stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: theme.sel_fill_top },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: D2D1_COLOR_F { a: 0.0, ..theme.sel_fill_top },
                },
            ];
            fill_rrect_grad(
                ctx,
                hi_r,
                (R_PILL - 1.5).max(3.0),
                scale,
                p(hi_r.left, hi_r.top),
                p(hi_r.left, hi_r.bottom),
                &hi_stops,
            );

            // L4: 左上 3×1.6px 晶亮闪点（旋转 -12°）
            let sx_pt = r.left + R_PILL * 0.95 + lag_hi;
            let sy_pt = r.top + 3.2;
            unsafe {
                let mut prev = Matrix3x2::default();
                ctx.GetTransform(&mut prev);
                ctx.SetTransform(&Matrix3x2::rotation(-12.0, sx_pt, sy_pt));
                fill_ellipse_b(
                    ctx,
                    brush,
                    sx_pt,
                    sy_pt,
                    2.6,
                    1.2,
                    hex(0xFFFFFF, if is_light { 0.90 } else { 0.62 }),
                );
                ctx.SetTransform(&prev);
                ctx.PopAxisAlignedClip();
            }

            // L5: 1px 横向虹彩渐变描边（冷蓝 → 丁香 → 樱粉）
            stroke_rrect_grad(
                ctx,
                r,
                R_PILL,
                scale,
                1.2,
                p(r.left, r.top),
                p(r.right, r.top),
                theme.sel_rim_ramp,
            );

            // 左侧 2.5px 精致莓红/薄荷微光竖条
            let bar_h = (rh * 0.50).max(12.0);
            let bar_y = cy - bar_h * 0.5;
            fill_rrect(
                ctx,
                brush,
                rect(r.left + 3.0, bar_y, r.left + 5.5, bar_y + bar_h),
                1.25,
                scale,
                theme.sel_accent_bar,
            );
            let _ = f;
        }
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// 角度驱动薄膜虹彩猫爪吊卡（渐变轴角随摆角动态变色）
// ══════════════════════════════════════════════════════════════════════════════

#[allow(clippy::too_many_arguments)]
fn draw_iridescent_paw_charm(
    ctx: &ID2D1DeviceContext,
    f: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    theme: &ThemeTokens,
    anchor_x: f32,
    anchor_y: f32,
    angle: f32,
    scale: f32,
) {
    unsafe {
        let mut prev = Matrix3x2::default();
        ctx.GetTransform(&mut prev);
        let rot = Matrix3x2::rotation(angle.to_degrees(), anchor_x, anchor_y);
        ctx.SetTransform(&rot);

        // 4 颗冰晶银微珠球链
        for i in 0..4 {
            let by = anchor_y + 2.5 + i as f32 * 4.3;
            fill_dot(ctx, brush, anchor_x, by, 1.8, theme.metal_base);
            fill_dot(ctx, brush, anchor_x - 0.5, by - 0.5, 0.65, theme.metal_hi);
            stroke_ellipse_b(ctx, brush, anchor_x, by, 1.8, 1.8, 0.7 / scale, theme.metal_lo);
        }

        // 底部薄膜虹彩猫爪小吊卡（15.5×15.5px）：渐变轴角 φ = 35° + 2.2·θ 随摆动变色！
        let cy = anchor_y + 24.5;
        let card = rect(anchor_x - 7.8, cy - 7.8, anchor_x + 7.8, cy + 7.8);
        fill_rrect(
            ctx,
            brush,
            rect(card.left + 1.0, card.top + 1.5, card.right + 1.0, card.bottom + 1.5),
            4.8,
            scale,
            theme.frame_outer,
        );

        let phi = 35.0_f32.to_radians() + 2.2 * angle;
        let dx = phi.cos() * 11.0;
        let dy = phi.sin() * 11.0;
        fill_rrect_grad(
            ctx,
            card,
            4.8,
            scale,
            p(anchor_x - dx, cy - dy),
            p(anchor_x + dx, cy + dy),
            theme.charm_ramp,
        );

        // 窄窗扫光带随 sin(θ) 掠过吊卡
        let sweep_off = angle.sin() * 12.0;
        let sweep_stops = [
            D2D1_GRADIENT_STOP { position: 0.00, color: hex(0xFFFFFF, 0.0) },
            D2D1_GRADIENT_STOP { position: 0.42, color: hex(0xFFFFFF, 0.0) },
            D2D1_GRADIENT_STOP { position: 0.50, color: hex(0xFFFFFF, 0.62) },
            D2D1_GRADIENT_STOP { position: 0.58, color: hex(0xFFFFFF, 0.0) },
            D2D1_GRADIENT_STOP { position: 1.00, color: hex(0xFFFFFF, 0.0) },
        ];
        fill_rrect_grad(
            ctx,
            card,
            4.8,
            scale,
            p(card.left - 4.0 + sweep_off, card.top),
            p(card.right + 4.0 + sweep_off, card.bottom),
            &sweep_stops,
        );

        stroke_rrect_px(ctx, brush, card, 4.8, scale, 1, theme.metal_lo);
        draw_mini_paw(ctx, brush, anchor_x, cy + 0.5, 3.6, theme.gem_left);

        let _ = f;
        ctx.SetTransform(&prev);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_mini_heart(
    ctx: &ID2D1DeviceContext,
    f: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    cx: f32,
    cy: f32,
    size: f32,
    rot_deg: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        let mut prev = Matrix3x2::default();
        ctx.GetTransform(&mut prev);
        ctx.SetTransform(&Matrix3x2::rotation(rot_deg, cx, cy));
        if let Ok(poly) = make_poly_geo(
            f,
            &[
                (cx, cy + size * 0.95),
                (cx - size * 0.95, cy - size * 0.05),
                (cx - size * 0.52, cy - size * 0.80),
                (cx, cy - size * 0.25),
                (cx + size * 0.52, cy - size * 0.80),
                (cx + size * 0.95, cy - size * 0.05),
            ],
        ) {
            brush.SetColor(&color);
            ctx.FillGeometry(&poly, brush, None);
        }
        ctx.SetTransform(&prev);
    }
}

fn draw_mini_paw(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    cx: f32,
    cy: f32,
    s: f32,
    color: D2D1_COLOR_F,
) {
    fill_ellipse_b(ctx, brush, cx, cy + s * 0.25, s * 0.62, s * 0.46, color);
    fill_dot(ctx, brush, cx - s * 0.62, cy - s * 0.35, s * 0.26, color);
    fill_dot(ctx, brush, cx, cy - s * 0.58, s * 0.28, color);
    fill_dot(ctx, brush, cx + s * 0.62, cy - s * 0.35, s * 0.26, color);
}

fn draw_pressed_acrylic_paws(
    ctx: &ID2D1DeviceContext,
    f: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    theme: &ThemeTokens,
    cat_cx: f32,
    edge_y: f32,
    scale: f32,
) {
    draw_single_paw(ctx, f, brush, theme, cat_cx - 21.0, edge_y, scale);
    draw_single_paw(ctx, f, brush, theme, cat_cx + 21.0, edge_y, scale);
}

#[allow(clippy::too_many_arguments)]
fn draw_single_paw(
    ctx: &ID2D1DeviceContext,
    f: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    theme: &ThemeTokens,
    cx: f32,
    edge_y: f32,
    scale: f32,
) {
    unsafe {
        // 绝招 ⑤：彩色肉垫接触阴影（7×2.5px，用 shadow_hard 色相，绝不用黑色！）
        fill_radial_glow(
            ctx,
            cx,
            edge_y + 4.8,
            8.5,
            3.0,
            D2D1_COLOR_F {
                a: 0.24,
                ..theme.shadow_hard
            },
        );

        let g: Result<ID2D1PathGeometry1> = f.CreatePathGeometry();
        let Ok(geo) = g else {
            return;
        };
        let Ok(sink) = geo.Open() else {
            return;
        };
        let rx = 8.2_f32;
        let ry = 5.4_f32;
        sink.BeginFigure(p(cx - rx, edge_y), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p(cx + rx, edge_y),
            size: D2D_SIZE_F {
                width: rx,
                height: ry,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.AddLine(p(cx + rx * 0.78, edge_y + 4.4));
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p(cx - rx * 0.78, edge_y + 4.4),
            size: D2D_SIZE_F {
                width: rx * 0.78,
                height: 3.4,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        let _ = sink.Close();

        brush.SetColor(&theme.paw_fill);
        ctx.FillGeometry(&geo, brush, None);
        brush.SetColor(&theme.ink_outline);
        ctx.DrawGeometry(&geo, brush, 1.1 / scale, None);

        // 轻压淡粉小肉垫
        fill_ellipse_b(ctx, brush, cx, edge_y + 2.5, 3.2, 1.65, theme.paw_pad);
        fill_ellipse_b(ctx, brush, cx - 3.6, edge_y - 0.1, 1.15, 0.9, theme.paw_pad);
        fill_ellipse_b(ctx, brush, cx, edge_y - 0.9, 1.2, 0.9, theme.paw_pad);
        fill_ellipse_b(ctx, brush, cx + 3.6, edge_y - 0.1, 1.15, 0.9, theme.paw_pad);
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// 不透明命中快照：供 WM_NCHITTEST 做透明区域穿透 & 聊天窗顶栏拖拽
// ══════════════════════════════════════════════════════════════════════════════

#[derive(Clone, Debug, Default)]
pub struct HitRegionSnapshot {
    pub card_l: f32,
    pub card_t: f32,
    pub card_r: f32,
    pub card_b: f32,
    pub tab: Option<(f32, f32, f32, f32)>,
    pub cat: Option<(f32, f32, f32, f32)>,
    pub drag_bar: Option<(f32, f32, f32, f32)>,
    pub close_btn: Option<(f32, f32, f32, f32)>,
}

impl HitRegionSnapshot {
    fn in_rect(x: f32, y: f32, r: (f32, f32, f32, f32)) -> bool {
        x >= r.0 && x <= r.2 && y >= r.1 && y <= r.3
    }

    pub fn hits_opaque(&self, x: f32, y: f32) -> bool {
        if x >= self.card_l && x <= self.card_r && y >= self.card_t && y <= self.card_b {
            return true;
        }
        if let Some(t) = self.tab {
            if Self::in_rect(x, y, t) {
                return true;
            }
        }
        if let Some(c) = self.cat {
            if Self::in_rect(x, y, c) {
                return true;
            }
        }
        false
    }

    pub fn hits_drag_caption(&self, x: f32, y: f32) -> bool {
        if let Some(close) = self.close_btn {
            if Self::in_rect(x, y, close) {
                return false;
            }
        }
        if let Some(t) = self.tab {
            if Self::in_rect(x, y, t) {
                return true;
            }
        }
        if let Some(bar) = self.drag_bar {
            if Self::in_rect(x, y, bar) {
                return true;
            }
        }
        false
    }
}
