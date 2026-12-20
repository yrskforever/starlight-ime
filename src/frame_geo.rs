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

use std::f32::consts::{FRAC_PI_2, TAU};

use windows::core::{Interface, Result};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1BitmapBrush1, ID2D1DeviceContext, ID2D1Factory1, ID2D1Geometry, ID2D1LinearGradientBrush,
    ID2D1PathGeometry1, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_ARC_SEGMENT,
    D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_BRUSH_PROPERTIES1, D2D1_BITMAP_PROPERTIES1,
    D2D1_COMBINE_MODE, D2D1_COMBINE_MODE_EXCLUDE,
    D2D1_COMBINE_MODE_UNION,
    D2D1_EXTEND_MODE_CLAMP, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_ROUNDED_RECT, D2D1_SWEEP_DIRECTION_CLOCKWISE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::charm_physics::{BottomAccentStyle, HaloRimState, OpticalAccentState, PendulumCharm};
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

/// 底部纤薄光学呼吸带预留高度（DIP）
pub const BOTTOM_RESERVE_DIP: f32 = 14.0;
/// 底部光学渲染左右呼吸留白（DIP）
pub const ACCENT_SIDE_PAD_DIP: f32 = 18.0;

/// 方案 B `Off` 使用与上边距完全对称的 5.0 DIP，其余方案 A 保留 14.0 DIP 光学呼吸带
pub fn bottom_reserve_for(style: BottomAccentStyle) -> f32 {
    match style {
        BottomAccentStyle::Off => PAD_CERAMIC,
        _ => BOTTOM_RESERVE_DIP,
    }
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FrameCacheKey {
    style: CraftStyle,
    w_q: i32,
    h_q: i32,
}

impl FrameCacheKey {
    fn new(style: CraftStyle, w: f32, h: f32) -> Self {
        Self {
            style,
            w_q: (w * 2.0).round() as i32,
            h_q: (h * 2.0).round() as i32,
        }
    }
}

#[derive(Clone)]
pub struct CachedV7Frame {
    key: FrameCacheKey,
}

/// 256×256 连续角向棱镜纹理画刷缓存（按 ColorMode 缓存，随 FrameGeoCache 在设备丢失时整体重建）
pub struct PrismConicCache {
    mode: ColorMode,
    main_brush: ID2D1BitmapBrush1,
    ripple_brush: ID2D1BitmapBrush1,
}

pub struct FrameGeoCache {
    cached: Option<CachedV7Frame>,
    prism: Option<PrismConicCache>,
    cat_top_geo: Option<ID2D1Geometry>,
    cat_top_sig: Option<(bool, Vec<(f32, f32)>)>,
}

impl FrameGeoCache {
    pub fn new() -> Self {
        Self {
            cached: None,
            prism: None,
            cat_top_geo: None,
            cat_top_sig: None,
        }
    }

    pub(crate) fn conic_for(
        &mut self,
        ctx: &ID2D1DeviceContext,
        theme: &ThemeTokens,
    ) -> Result<&PrismConicCache> {
        if self.prism.as_ref().map_or(false, |p| p.mode == theme.mode) {
            return Ok(self.prism.as_ref().unwrap());
        }
        let built = build_prism_conic_cache(ctx, theme)?;
        self.prism = Some(built);
        Ok(self.prism.as_ref().unwrap())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_or_build(
        &mut self,
        f: &ID2D1Factory1,
        style: CraftStyle,
        show_cat: bool,
        _w: f32,
        _h: f32,
        _cat_cx: f32,
        cat_diecut_norm: &[(f32, f32)],
    ) -> Result<&CachedV7Frame> {
        let key = FrameCacheKey::new(style, _w, _h);
        if !self.cached.as_ref().map(|c| c.key == key).unwrap_or(false) {
            let built = match style {
                CraftStyle::CrystalAcrylic => build_crystal_acrylic_geo(key),
            };
            self.cached = Some(built);
        }
        let cat_sig_matches = self
            .cat_top_sig
            .as_ref()
            .map(|(show, norm)| *show == show_cat && norm.as_slice() == cat_diecut_norm)
            .unwrap_or(false);
        if !cat_sig_matches {
            if show_cat && cat_diecut_norm.len() >= 8 {
                self.cat_top_geo = Some(build_cat_top_geo(f, cat_diecut_norm)?);
            } else {
                self.cat_top_geo = None;
            }
            self.cat_top_sig = Some((show_cat, cat_diecut_norm.to_vec()));
        }
        Ok(self.cached.as_ref().unwrap())
    }
}

fn build_crystal_acrylic_geo(key: FrameCacheKey) -> CachedV7Frame {
    CachedV7Frame { key }
}

/// 仅构建一次、与立牌宽度/高度完全解耦的猫猫破框顶部几何体（局部坐标系，严格位于 y <= 0）
fn build_cat_top_geo(f: &ID2D1Factory1, cat_diecut_norm: &[(f32, f32)]) -> Result<ID2D1Geometry> {
    let cat_size = 78.0_f32;
    let cat_left = cat_size * -0.5;
    let cat_top = -54.0_f32;
    let pts: Vec<(f32, f32)> = cat_diecut_norm
        .iter()
        .map(|&(nx, ny)| (cat_left + nx * cat_size, cat_top + ny * cat_size))
        .collect();
    let cat_poly = make_poly_geo(f, &pts)?;
    let neck = make_rrect_geo(f, rect(-32.0, -14.0, 32.0, 4.0), 10.0)?;
    let merged = combine(f, &cat_poly, &neck, D2D1_COMBINE_MODE_UNION)?;
    let below = make_poly_geo(
        f,
        &[
            (-120.0, 0.0),
            (120.0, 0.0),
            (120.0, 120.0),
            (-120.0, 120.0),
        ],
    )?;
    combine(f, &merged, &below, D2D1_COMBINE_MODE_EXCLUDE)
}

// ══════════════════════════════════════════════════════════════════════════════
// `02 Prism Prompt` 同款三层薄膜棱镜流光边框 + 脉冲涟漪（零堆分配栈数组）
// ══════════════════════════════════════════════════════════════════════════════

#[inline]
fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

#[inline]
fn smoothstep_unit(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp_color_smooth(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    lerp_color(a, b, smoothstep_unit(t))
}

const PRISM_TEX_SIZE: u32 = 256;

#[inline]
fn write_premul_bgra(dst: &mut [u8], c: D2D1_COLOR_F) {
    let a = c.a.clamp(0.0, 1.0);
    dst[0] = (c.b.clamp(0.0, 1.0) * a * 255.0).round() as u8;
    dst[1] = (c.g.clamp(0.0, 1.0) * a * 255.0).round() as u8;
    dst[2] = (c.r.clamp(0.0, 1.0) * a * 255.0).round() as u8;
    dst[3] = (a * 255.0).round() as u8;
}

/// 一次性生成 256×256 连续角向棱镜纹理（main + ripple）并创建 CLAMP + LINEAR 位图画刷
fn build_prism_conic_cache(ctx: &ID2D1DeviceContext, theme: &ThemeTokens) -> Result<PrismConicCache> {
    let n = (PRISM_TEX_SIZE * PRISM_TEX_SIZE * 4) as usize;
    let mut main_buf = vec![0u8; n];
    let mut ripple_buf = vec![0u8; n];
    for y in 0..PRISM_TEX_SIZE {
        for x in 0..PRISM_TEX_SIZE {
            let dx = (x as f32 + 0.5) - 128.0;
            let dy = (y as f32 + 0.5) - 128.0;
            let theta = dy.atan2(dx) + FRAC_PI_2;
            let u = theta.rem_euclid(TAU) / TAU;
            let off = ((y * PRISM_TEX_SIZE + x) * 4) as usize;
            write_premul_bgra(&mut main_buf[off..off + 4], sample_prism_spectrum(theme, u));
            write_premul_bgra(
                &mut ripple_buf[off..off + 4],
                sample_prism_ripple_spectrum(theme, u),
            );
        }
    }
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    let brush_props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
        extendModeX: D2D1_EXTEND_MODE_CLAMP,
        extendModeY: D2D1_EXTEND_MODE_CLAMP,
        interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
    };
    unsafe {
        let size = D2D_SIZE_U {
            width: PRISM_TEX_SIZE,
            height: PRISM_TEX_SIZE,
        };
        let main_bmp = ctx.CreateBitmap(
            size,
            Some(main_buf.as_ptr() as *const core::ffi::c_void),
            PRISM_TEX_SIZE * 4,
            &props,
        )?;
        let ripple_bmp = ctx.CreateBitmap(
            size,
            Some(ripple_buf.as_ptr() as *const core::ffi::c_void),
            PRISM_TEX_SIZE * 4,
            &props,
        )?;
        let main_brush = ctx.CreateBitmapBrush(&main_bmp, Some(&brush_props), None)?;
        let ripple_brush = ctx.CreateBitmapBrush(&ripple_bmp, Some(&brush_props), None)?;
        Ok(PrismConicCache {
            mode: theme.mode,
            main_brush,
            ripple_brush,
        })
    }
}

/// 手写行向量 2D 矩阵：纹理中心 (128,128) → 旋转 → 等比缩放 → 平移到 (cx, cy)
fn prism_conic_matrix(cx: f32, cy: f32, angle: f32, scale: f32) -> Matrix3x2 {
    let c = angle.cos() * scale;
    let s = angle.sin() * scale;
    Matrix3x2 {
        M11: c,
        M12: s,
        M21: -s,
        M22: c,
        M31: cx - 128.0 * c + 128.0 * s,
        M32: cy - 128.0 * s - 128.0 * c,
    }
}

/// 按归一化极角 `u ∈ [0, 1)` 采样四色棱镜光谱（青 → 紫 → 粉 → 琥珀金）+ ~28% 优雅留白呼吸弧
#[inline]
fn sample_prism_spectrum(theme: &ThemeTokens, u: f32) -> D2D1_COLOR_F {
    let gap = if theme.mode == ColorMode::Light {
        D2D1_COLOR_F { r: 0.96, g: 0.98, b: 1.0, a: 0.20 }
    } else {
        D2D1_COLOR_F { r: 0.85, g: 0.90, b: 1.0, a: 0.14 }
    };
    let c = &theme.prism_rim;
    let u = u.rem_euclid(1.0);
    if u < 0.200 {
        lerp_color_smooth(c[0], c[1], u / 0.200)
    } else if u < 0.417 {
        lerp_color_smooth(c[1], c[2], (u - 0.200) / (0.417 - 0.200))
    } else if u < 0.644 {
        lerp_color_smooth(c[2], c[3], (u - 0.417) / (0.644 - 0.417))
    } else if u < 0.750 {
        lerp_color_smooth(c[3], gap, (u - 0.644) / (0.750 - 0.644))
    } else if u < 0.900 {
        gap
    } else {
        lerp_color_smooth(gap, c[0], (u - 0.900) / (1.0 - 0.900))
    }
}

/// Ripple 连续三色棱镜环（青 → 粉 → 琥珀金 → 青，无暗段留白）
#[inline]
fn sample_prism_ripple_spectrum(theme: &ThemeTokens, u: f32) -> D2D1_COLOR_F {
    let c = &theme.prism_rim;
    let u = u.rem_euclid(1.0);
    if u < 1.0 / 3.0 {
        lerp_color_smooth(c[0], c[2], u * 3.0)
    } else if u < 2.0 / 3.0 {
        lerp_color_smooth(c[2], c[3], (u - 1.0 / 3.0) * 3.0)
    } else {
        lerp_color_smooth(c[3], c[0], (u - 2.0 / 3.0) * 3.0)
    }
}

/// 内部可缩放版棱镜流光边框（供 toast 浮标绘制纤细淡入淡出微流光边）
/// 真连续 GPU 渲染：256×256 角向棱镜纹理 BitmapBrush + 6 层单笔闭合 DrawRoundedRectangle
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_prism_halo_border_ex(
    ctx: &ID2D1DeviceContext,
    _brush: &ID2D1SolidColorBrush,
    theme: &ThemeTokens,
    r: D2D_RECT_F,
    radius: f32,
    halo: &HaloRimState,
    alpha_mul: f32,
    stroke_scale: f32,
    with_ripple: bool,
    geo_cache: Option<&mut FrameGeoCache>,
) -> Result<()> {
    let am = alpha_mul.clamp(0.0, 1.0);
    if am <= 0.002 || (r.right - r.left) < 4.0 || (r.bottom - r.top) < 4.0 {
        return Ok(());
    }
    let intensity = halo.intensity.clamp(0.35, 1.0);
    let glow_a = theme.prism_glow_alpha * (0.65 + 0.35 * intensity) * am;
    let ring_a = theme.prism_ring_alpha * (0.78 + 0.22 * intensity) * am;

    let temp_cache;
    let conic: &PrismConicCache = if let Some(gc) = geo_cache {
        gc.conic_for(ctx, theme)?
    } else {
        temp_cache = build_prism_conic_cache(ctx, theme)?;
        &temp_cache
    };

    let cx = (r.left + r.right) * 0.5;
    let cy = (r.top + r.bottom) * 0.5;
    let scale = (((r.right - r.left).hypot(r.bottom - r.top)) * 0.54 / 128.0).max(0.1);
    let xf = prism_conic_matrix(cx, cy, halo.angle, scale);
    let rr = D2D1_ROUNDED_RECT {
        rect: r,
        radiusX: radius,
        radiusY: radius,
    };

    unsafe {
        conic.main_brush.SetTransform(&xf);
        conic.main_brush.SetOpacity(1.0);

        // 5 层平滑高斯衰减柔晕 + 1 层锐利薄膜彩环（完整闭合单笔，零接缝零圆帽重叠）
        let layers: [(f32, f32); 6] = [
            (13.0 * stroke_scale, 0.055 * glow_a),
            (9.2 * stroke_scale, 0.090 * glow_a),
            (6.2 * stroke_scale, 0.145 * glow_a),
            (3.8 * stroke_scale, 0.240 * glow_a),
            (2.2 * stroke_scale, 0.360 * glow_a),
            (1.55 * stroke_scale, ring_a),
        ];
        for (sw, la) in layers {
            let op = la.clamp(0.0, 1.0);
            if op <= 0.003 {
                continue;
            }
            conic.main_brush.SetOpacity(op);
            ctx.DrawRoundedRectangle(&rr, &conic.main_brush, sw, None);
        }
        conic.main_brush.SetOpacity(1.0);

        // Prism Ripple 薄膜脉冲涟漪：外扩 p * 11.0 DIP，平滑二次淡出
        if with_ripple {
            if let Some(prog) = halo.ripple {
                let pp = prog.clamp(0.0, 1.0);
                let fade = (1.0 - pp) * (1.0 - pp) * am;
                if fade > 0.008 {
                    let expand = pp * 11.0;
                    let ripple_rr = D2D1_ROUNDED_RECT {
                        rect: rect(
                            r.left - expand,
                            r.top - expand,
                            r.right + expand,
                            r.bottom + expand,
                        ),
                        radiusX: radius + expand,
                        radiusY: radius + expand,
                    };
                    let rsw = (2.1 - 0.8 * pp) * stroke_scale;
                    conic.ripple_brush.SetTransform(&xf);
                    conic.ripple_brush.SetOpacity((fade * 0.30).clamp(0.0, 1.0));
                    ctx.DrawRoundedRectangle(&ripple_rr, &conic.ripple_brush, 4.5 * stroke_scale, None);
                    conic.ripple_brush.SetOpacity((fade * 0.88).clamp(0.0, 1.0));
                    ctx.DrawRoundedRectangle(&ripple_rr, &conic.ripple_brush, rsw, None);
                    conic.ripple_brush.SetOpacity(1.0);
                }
            }
        }
    }
    Ok(())
}

/// `02 Prism Prompt` 同款三层薄膜棱镜流光边框 + 脉冲涟漪
#[allow(clippy::too_many_arguments)]
pub fn draw_prism_halo_border(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    theme: &ThemeTokens,
    r: D2D_RECT_F,
    radius: f32,
    halo: &HaloRimState,
    geo_cache: Option<&mut FrameGeoCache>,
) -> Result<()> {
    draw_prism_halo_border_ex(
        ctx,
        brush,
        theme,
        r,
        radius,
        halo,
        1.0,
        1.0,
        true,
        geo_cache,
    )
}

// ══════════════════════════════════════════════════════════════════════════════
// 高级光学底部渲染（Zero-Alloc：SpectrumRail / Off）
// ══════════════════════════════════════════════════════════════════════════════

/// 四色连续棱镜光谱采样（青 → 紫 → 粉 → 琥珀金 → 青，无暗段留白）
#[inline]
fn sample_prism_continuous(theme: &ThemeTokens, u: f32) -> D2D1_COLOR_F {
    let c = &theme.prism_rim;
    let u = u.rem_euclid(1.0);
    if u < 0.25 {
        lerp_color(c[0], c[1], u * 4.0)
    } else if u < 0.50 {
        lerp_color(c[1], c[2], (u - 0.25) * 4.0)
    } else if u < 0.75 {
        lerp_color(c[2], c[3], (u - 0.50) * 4.0)
    } else {
        lerp_color(c[3], c[0], (u - 0.75) * 4.0)
    }
}

/// 通用连续横向渐变构建器（支持 16~24 个连续色标）
fn make_horizontal_prism_brush(
    ctx: &ID2D1DeviceContext,
    x_l: f32,
    x_r: f32,
    stops: &[D2D1_GRADIENT_STOP],
) -> Option<ID2D1LinearGradientBrush> {
    if x_r - x_l <= 0.001 || stops.is_empty() {
        return None;
    }
    make_optical_grad_brush(ctx, p(x_l, 0.0), p(x_r, 0.0), stops)
}

#[inline]
fn smooth_end_envelope(t: f32) -> f32 {
    let e = (t * 12.0).min(1.0).min((1.0 - t) * 12.0).clamp(0.0, 1.0);
    smoothstep_unit(e)
}

#[inline]
fn zero_stop() -> D2D1_GRADIENT_STOP {
    D2D1_GRADIENT_STOP {
        position: 0.0,
        color: D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        },
    }
}

/// 13-stop 连续脉冲波包渐变（沿横向丝滑扫过滑轨）
#[allow(clippy::too_many_arguments)]
fn build_pulse_brush(
    ctx: &ID2D1DeviceContext,
    theme: &ThemeTokens,
    x_l: f32,
    x_r: f32,
    halo_u0: f32,
    color_freq: f32,
    pulse_x: f32,
    pulse_amp: f32,
    sigma: f32,
    core_mix: f32,
    peak_alpha: f32,
) -> Option<ID2D1LinearGradientBrush> {
    let mut stops = [zero_stop(); 13];
    for (i, stop) in stops.iter_mut().enumerate() {
        let t = i as f32 / 12.0;
        let pd = t - pulse_x;
        let p_env = (-(pd * pd) / (2.0 * sigma * sigma)).exp();
        let env = smooth_end_envelope(t);
        let base = sample_prism_continuous(theme, t * color_freq + halo_u0);
        let col = lerp_color(base, theme.accent_core, core_mix.clamp(0.0, 1.0));
        let a = (col.a * p_env * env * pulse_amp * peak_alpha).clamp(0.0, 1.0);
        *stop = D2D1_GRADIENT_STOP {
            position: t,
            color: D2D1_COLOR_F { a, ..col },
        };
    }
    make_horizontal_prism_brush(ctx, x_l, x_r, &stops)
}

/// 极克制柔润聚焦光晕 + 1.3px 柔白针尖星点（彻底替代死白大圆珠）
#[inline]
fn draw_soft_focus(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    theme: &ThemeTokens,
    fx: f32,
    fy: f32,
    spec_color: D2D1_COLOR_F,
    energy: f32,
    is_light: bool,
) {
    let glow_a = if is_light {
        0.26 + 0.16 * energy
    } else {
        0.34 + 0.20 * energy
    };
    fill_radial_glow(
        ctx,
        fx,
        fy,
        8.0 + 1.6 * energy,
        3.4 + 0.6 * energy,
        D2D1_COLOR_F {
            a: (spec_color.a * glow_a).clamp(0.0, 0.65),
            ..spec_color
        },
    );
    let core = theme.accent_core;
    fill_dot(
        ctx,
        brush,
        fx,
        fy,
        1.3,
        D2D1_COLOR_F {
            a: (core.a * 0.86).clamp(0.0, 1.0),
            ..core
        },
    );
}

/// 统一底部高级光学渲染入口（连续 GPU 渐变 / PathGeometry 单次光栅化，零分段零珠子）
/// - `SpectrumRail`: 液态棱镜光束滑轨 + 彗尾 + 极细柔白针尖星点 + 折射脉冲
/// - `Off`: 纯净无底轨（不绘制）
pub fn draw_bottom_optical_accent(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    theme: &ThemeTokens,
    r: D2D_RECT_F,
    halo: &HaloRimState,
    accent: &OpticalAccentState,
    style: BottomAccentStyle,
) -> Result<()> {
    if style == BottomAccentStyle::Off {
        return Ok(());
    }
    let x_l = r.left;
    let x_r = r.right;
    let track_w = x_r - x_l;
    if track_w < 16.0 {
        return Ok(());
    }
    let cy = (r.top + r.bottom) * 0.5;
    let is_light = theme.mode == ColorMode::Light;
    let focus_nx = accent.focus_nx.clamp(0.06, 0.94);
    let focus_x = x_l + focus_nx * track_w;
    let energy = accent.energy.clamp(0.0, 1.0);
    let pulse_amp = accent.pulse_amp.clamp(0.0, 1.0);
    let pulse_x = accent.pulse_x.clamp(0.0, 1.0);
    let vel_norm = (accent.focus_vel / 3.8).clamp(-1.0, 1.0);
    let halo_u0 = (halo.angle / TAU * 0.65).rem_euclid(1.0);
    let halo_mul = (0.76 + 0.24 * halo.intensity.clamp(0.35, 1.0)).clamp(0.5, 1.15);

    unsafe {
        match style {
            BottomAccentStyle::Off => {}
            BottomAccentStyle::SpectrumRail => {
                // 1. 2.4 DIP 居中超细玻璃微槽 + 极淡上缘高光线（单次 FillRoundedRectangle）
                let track_h = 2.4_f32;
                let track_rr = D2D1_ROUNDED_RECT {
                    rect: rect(x_l, cy - track_h * 0.5, x_r, cy + track_h * 0.5),
                    radiusX: track_h * 0.5,
                    radiusY: track_h * 0.5,
                };
                brush.SetColor(&theme.accent_track);
                ctx.FillRoundedRectangle(&track_rr, brush);
                let hl_h = 0.5_f32;
                let hl_y = cy - track_h * 0.5 + 0.22;
                let hl_rr = D2D1_ROUNDED_RECT {
                    rect: rect(x_l + 2.5, hl_y, x_r - 2.5, hl_y + hl_h),
                    radiusX: hl_h * 0.5,
                    radiusY: hl_h * 0.5,
                };
                brush.SetColor(&hex(0xFFFFFF, if is_light { 0.42 } else { 0.13 }));
                ctx.FillRoundedRectangle(&hl_rr, brush);

                // 2. 17-stop 连续棱镜渐变（非对称高斯彗尾 × 两端平滑归零包络）
                let half_span = (0.15 + 0.065 * energy + 0.045 * vel_norm.abs()).clamp(0.15, 0.24);
                let mut w_arr = [0.0_f32; 17];
                let mut c_arr = [D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }; 17];
                for i in 0..17 {
                    let tm = i as f32 / 16.0;
                    let dx = tm - focus_nx;
                    let behind = dx * vel_norm < 0.0;
                    let sigma = if behind {
                        half_span * (1.0 + 0.65 * vel_norm.abs())
                    } else {
                        half_span * (1.0 - 0.18 * vel_norm.abs())
                    };
                    let gauss = (-(dx * dx) / (2.0 * sigma * sigma * 0.44)).exp();
                    w_arr[i] = gauss * smooth_end_envelope(tm);
                    c_arr[i] = sample_prism_continuous(theme, tm * 0.85 + halo_u0);
                }

                // 三层连续渐变完整圆角胶囊：7.2px 柔晕 + 3.8px 聚焦晕 + 2.0px 核心亮丝
                let boost = (0.80 + 0.28 * energy) * halo_mul;
                let layers: [(f32, f32, f32); 3] = [
                    (7.2, if is_light { 0.28 } else { 0.34 }, 0.0),
                    (3.8, if is_light { 0.58 } else { 0.66 }, 0.14),
                    (2.0, if is_light { 0.94 } else { 0.98 }, 0.36),
                ];
                for (h, base_a, core_mix) in layers {
                    let mut stops = [zero_stop(); 17];
                    for i in 0..17 {
                        let tm = i as f32 / 16.0;
                        let wv = w_arr[i];
                        let col = if core_mix > 0.0 {
                            lerp_color(c_arr[i], theme.accent_core, core_mix * wv)
                        } else {
                            c_arr[i]
                        };
                        let a = (col.a * base_a * wv * boost).clamp(0.0, 1.0);
                        stops[i] = D2D1_GRADIENT_STOP {
                            position: tm,
                            color: D2D1_COLOR_F { a, ..col },
                        };
                    }
                    if let Some(g) = make_horizontal_prism_brush(ctx, x_l, x_r, &stops) {
                        let rr = D2D1_ROUNDED_RECT {
                            rect: rect(x_l, cy - h * 0.5, x_r, cy + h * 0.5),
                            radiusX: h * 0.5,
                            radiusY: h * 0.5,
                        };
                        ctx.FillRoundedRectangle(&rr, &g);
                    }
                }

                // 3. 打字折射脉冲：13-stop 连续渐变单次 FillRoundedRectangle 扫过滑轨
                if pulse_amp > 0.02 {
                    if let Some(pb) = build_pulse_brush(
                        ctx,
                        theme,
                        x_l,
                        x_r,
                        halo_u0,
                        0.85,
                        pulse_x,
                        pulse_amp,
                        0.068,
                        0.68,
                        if is_light { 0.66 } else { 0.76 },
                    ) {
                        let ph = 2.4_f32;
                        let rr = D2D1_ROUNDED_RECT {
                            rect: rect(x_l, cy - ph * 0.5, x_r, cy + ph * 0.5),
                            radiusX: ph * 0.5,
                            radiusY: ph * 0.5,
                        };
                        ctx.FillRoundedRectangle(&rr, &pb);
                    }
                }

                // 4. 柔润径向光晕 + 1.3px 柔白针尖星点（绝无死白大圆珠）
                let core_spec = sample_prism_continuous(theme, focus_nx * 0.85 + halo_u0);
                draw_soft_focus(
                    ctx, brush, theme, focus_x, cy, core_spec, energy, is_light,
                );
            }
        }
    }
    Ok(())
}

// ══════════════════════════════════════════════════════════════════════════════
// 主题 1「汽水晴空 / 暮海极光 · 晶透流沙立牌」底层外壳 & 棱镜色散倒角
// ══════════════════════════════════════════════════════════════════════════════

/// 带破框猫猫微弹跳偏移 `cat_bounce_y` 与 `02 Prism Prompt` 流光边框的水晶立牌底层外壳入口
#[allow(clippy::too_many_arguments)]
pub fn draw_crystal_acrylic_underlay(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    _frame: &CachedV7Frame,
    geo_cache: &mut FrameGeoCache,
    theme: &ThemeTokens,
    cat_bmp: Option<&ID2D1Bitmap1>,
    cat_hair_tint: [f32; 3],
    ox: f32,
    oy: f32,
    w: f32,
    h: f32,
    cat_cx: f32,
    scale: f32,
    cat_bounce_y: f32,
    halo: &HaloRimState,
    accent_style: BottomAccentStyle,
) {
    unsafe {
        let sx = snap_fill(ox, scale);
        let sy = snap_fill(oy, scale);
        let px1 = 1.0 / scale;
        let is_light = theme.mode == ColorMode::Light;
        let mut prev = Matrix3x2::default();
        ctx.GetTransform(&mut prev);
        let base_rr = D2D1_ROUNDED_RECT {
            rect: rect(0.0, 0.0, w, h),
            radiusX: R_OUTER,
            radiusY: R_OUTER,
        };
        let cat_geo = geo_cache.cat_top_geo.as_ref();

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
            ctx.FillRoundedRectangle(&base_rr, brush);
            if let Some(cg) = cat_geo {
                ctx.SetTransform(&Matrix3x2::translation(sx + dx + cat_cx, sy + dy));
                let _ = ctx.FillGeometry(cg, brush, None);
            }
        }

        // L1: 厚切清透渐变水晶侧壁（wall_ramp 晴空→淡丁香→樱粉 / 暮海渐变）
        ctx.SetTransform(&Matrix3x2::translation(sx + 2.2, sy + 2.8));
        let wall_grad = make_optical_grad_brush(ctx, p(0.0, -52.0), p(0.0, h), theme.wall_ramp);
        if let Some(wall_grad) = &wall_grad {
            ctx.FillRoundedRectangle(&base_rr, wall_grad);
        } else {
            brush.SetColor(&theme.frame_outer);
            ctx.FillRoundedRectangle(&base_rr, brush);
        }
        if let Some(cg) = cat_geo {
            ctx.SetTransform(&Matrix3x2::translation(sx + 2.2 + cat_cx, sy + 2.8));
            if let Some(wall_grad) = &wall_grad {
                let _ = ctx.FillGeometry(cg, wall_grad, None);
            } else {
                let _ = ctx.FillGeometry(cg, brush, None);
            }
        }
        ctx.SetTransform(&Matrix3x2::translation(sx + 2.2, sy + 2.8));
        brush.SetColor(&theme.frame_outer_lo);
        ctx.DrawRoundedRectangle(&base_rr, brush, px1, None);
        if let Some(cg) = cat_geo {
            ctx.SetTransform(&Matrix3x2::translation(sx + 2.2 + cat_cx, sy + 2.8));
            let _ = ctx.DrawGeometry(cg, brush, px1, None);
        }

        // L2: 正面透明水晶板 + 定向受光棱镜倒角
        ctx.SetTransform(&Matrix3x2::translation(sx, sy));
        brush.SetColor(&hex(
            if is_light { 0xFFFFFF } else { 0x26486B },
            if is_light { 0.72 } else { 0.48 },
        ));
        ctx.FillRoundedRectangle(&base_rr, brush);
        if let Some(cg) = cat_geo {
            ctx.SetTransform(&Matrix3x2::translation(sx + cat_cx, sy));
            let _ = ctx.FillGeometry(cg, brush, None);
        }
        if let Some(rim_grad) =
            make_optical_grad_brush(ctx, p(0.0, -48.0), p(w * 0.75, h * 0.75), theme.rim_ramp)
        {
            ctx.SetTransform(&Matrix3x2::translation(sx, sy));
            ctx.DrawRoundedRectangle(&base_rr, &rim_grad, 1.8 / scale, None);
            if let Some(cg) = cat_geo {
                ctx.SetTransform(&Matrix3x2::translation(sx + cat_cx, sy));
                if let Some(cat_rim_grad) = make_optical_grad_brush(
                    ctx,
                    p(-cat_cx, -48.0),
                    p(-cat_cx + w * 0.75, h * 0.75),
                    theme.rim_ramp,
                ) {
                    let _ = ctx.DrawGeometry(cg, &cat_rim_grad, 1.8 / scale, None);
                }
            }
        }

        ctx.SetTransform(&prev);

        // L3: 猫猫发色柔和渗光 + 破框立绘（绝招 ⑤：运行时真实发色映在水晶玻璃上！）
        if let Some(bmp) = cat_bmp {
            let cat_size = 78.0_f32;
            let bounce = cat_bounce_y.clamp(-24.0, 24.0);
            let cat_left = sx + cat_cx - cat_size * 0.5;
            let cat_top = sy - 54.0 + bounce;
            let bleed_color = D2D1_COLOR_F {
                r: cat_hair_tint[0],
                g: cat_hair_tint[1],
                b: cat_hair_tint[2],
                a: if is_light { 0.22 } else { 0.14 },
            };
            fill_radial_glow(ctx, sx + cat_cx, sy - 6.0 + bounce * 0.6, 48.0, 26.0, bleed_color);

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

        // 02 Prism Prompt 连续棱镜流光边框 + 脉冲涟漪（真连续角向纹理，零分段零圆帽）
        let _ = draw_prism_halo_border(
            ctx,
            brush,
            theme,
            ceramic_r,
            R_OUTER - 1.0,
            halo,
            Some(geo_cache),
        );

        // 内芯高对比空气洁净阅读区（严格同心圆角 R_inner = 11.0；Off 自动对称填满底部）
        let bottom_reserve = bottom_reserve_for(accent_style);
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

/// 带破框猫猫微弹跳偏移 `cat_bounce_y` 的顶层光学装饰入口（底部高级光学渲染 + 双爪轻拍 + 二级吊卡甩尾）
#[allow(clippy::too_many_arguments)]
pub fn draw_crystal_acrylic_overlay(
    ctx: &ID2D1DeviceContext,
    f: &ID2D1Factory1,
    brush: &ID2D1SolidColorBrush,
    theme: &ThemeTokens,
    accent: &OpticalAccentState,
    accent_style: BottomAccentStyle,
    charm: &PendulumCharm,
    ox: f32,
    oy: f32,
    w: f32,
    h: f32,
    cat_cx: f32,
    show_cat: bool,
    scale: f32,
    cat_bounce_y: f32,
    halo: &HaloRimState,
) {
    let bounce = cat_bounce_y.clamp(-24.0, 24.0);
    unsafe {
        let sx = snap_fill(ox, scale);
        let sy = snap_fill(oy, scale);
        let is_light = theme.mode == ColorMode::Light;

        // L5: 底部 14.0 DIP 纤薄高级光学呼吸带（Off 方案 B 纯净无底轨直接跳过）
        if accent_style != BottomAccentStyle::Off {
            let accent_r = rect(
                sx + ACCENT_SIDE_PAD_DIP,
                sy + h - BOTTOM_RESERVE_DIP,
                sx + w - ACCENT_SIDE_PAD_DIP,
                sy + h,
            );
            let _ = draw_bottom_optical_accent(ctx, brush, theme, accent_r, halo, accent, accent_style);
        }

        // L6: 极克制斜切水晶反光带（安全区间内直接四顶点 FillGeometry，零 CreateLayer/PushLayer/离屏纹理）
        let mut prev = Matrix3x2::default();
        ctx.GetTransform(&mut prev);
        ctx.SetTransform(&Matrix3x2::translation(sx, sy));
        let cat_top_y = if show_cat { -68.0 } else { -8.0 };
        let y_top = 1.0_f32;
        let y_bot = (h - 1.0).max(y_top);
        let x_min = R_OUTER;
        let x_max = (w - R_OUTER).max(x_min);
        let s1_x = (w * 0.62).max(165.0);
        let s2_x = s1_x + 34.0;
        let bands: [(f32, f32, f32); 2] = [
            (s1_x, 24.0, if is_light { 0.24 } else { 0.08 }),
            (s2_x, 9.0, if is_light { 0.14 } else { 0.05 }),
        ];
        for (x0, band_w, alpha) in bands {
            let xl_top = (x0 - (y_top - cat_top_y) * 0.52).clamp(x_min, x_max);
            let xr_top = (x0 + band_w - (y_top - cat_top_y) * 0.52).clamp(x_min, x_max);
            let xl_bot = (x0 - (y_bot - cat_top_y) * 0.52).clamp(x_min, x_max);
            let xr_bot = (x0 + band_w - (y_bot - cat_top_y) * 0.52).clamp(x_min, x_max);
            if xr_top > xl_top || xr_bot > xl_bot {
                let pts = [
                    (xl_top, y_top),
                    (xr_top, y_top),
                    (xr_bot, y_bot),
                    (xl_bot, y_bot),
                ];
                if let Ok(geo) = make_poly_geo(f, &pts) {
                    brush.SetColor(&hex(0xFFFFFF, alpha));
                    let _ = ctx.FillGeometry(&geo, brush, None);
                }
            }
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
            charm.sub_angle as f32,
            scale,
        );

        // L8: 搭在立牌顶缘的干净软萌猫爪 + 绝招 ⑤ 彩色肉垫接触投影（随猫猫微弹跳轻拍）
        if show_cat {
            draw_pressed_acrylic_paws(ctx, f, brush, theme, sx + cat_cx, sy + 3.0 + bounce * 0.55, scale);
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
    // 液态果冻体积守恒 SQUASH 18%：更灵敏的速度响应 + 轻柔选中微弹跳
    let speed_norm = (vel_x.abs() / 780.0).clamp(0.0, 1.0);
    let sx_fac = 1.0 + 0.18 * speed_norm;
    let sy_fac = 1.0 / sx_fac;
    let cx = (raw_r.left + raw_r.right) * 0.5;
    let cy = (raw_r.top + raw_r.bottom) * 0.5;
    let hw = (raw_r.right - raw_r.left).max(12.0) * 0.5 * sx_fac;
    let hh = (raw_r.bottom - raw_r.top).max(12.0) * 0.5 * sy_fac;
    // 选中切换瞬间的轻盈上浮微弹跳（随速度平滑归零）
    let bounce_lift = -1.1 * speed_norm * (1.0 - speed_norm * 0.35);
    let r = rect(cx - hw, cy - hh + bounce_lift, cx + hw, cy + hh + bounce_lift);
    let rw = r.right - r.left;
    let rh = r.bottom - r.top;

    // 液态滞后高光偏移（柔和顶高光滑动）与反向焦散偏移
    let lag_hi = (-vel_x * 0.016).clamp(-4.0, 4.0);
    let lag_caustic = (vel_x * 0.010).clamp(-2.8, 2.8);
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
    sub_angle: f32,
    scale: f32,
) {
    unsafe {
        let mut prev = Matrix3x2::default();
        ctx.GetTransform(&mut prev);

        // 主单摆：球链绕顶部挂点旋转
        let rot_main = Matrix3x2::rotation(angle.to_degrees(), anchor_x, anchor_y);
        ctx.SetTransform(&rot_main);
        for i in 0..4 {
            let by = anchor_y + 2.5 + i as f32 * 4.3;
            fill_dot(ctx, brush, anchor_x, by, 1.8, theme.metal_base);
            fill_dot(ctx, brush, anchor_x - 0.5, by - 0.5, 0.65, theme.metal_hi);
            stroke_ellipse_b(ctx, brush, anchor_x, by, 1.8, 1.8, 0.7 / scale, theme.metal_lo);
        }

        // 二级滞后关节：下方猫爪吊卡绕球链末端枢轴再甩出 sub_angle
        let pivot_y = anchor_y + 16.4;
        let rot_sub = Matrix3x2::rotation(sub_angle.to_degrees(), anchor_x, pivot_y);
        let combined = rot_sub * rot_main;
        ctx.SetTransform(&combined);

        // 底部薄膜虹彩猫爪小吊卡（15.6×15.6px）：渐变轴角随主摆+二级甩尾动态变色！
        let cy = anchor_y + 24.8;
        let card = rect(anchor_x - 7.8, cy - 7.8, anchor_x + 7.8, cy + 7.8);
        fill_rrect(
            ctx,
            brush,
            rect(card.left + 1.0, card.top + 1.5, card.right + 1.0, card.bottom + 1.5),
            4.8,
            scale,
            theme.frame_outer,
        );

        let phi = 35.0_f32.to_radians() + 2.2 * angle + 1.4 * sub_angle;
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

        // 窄窗扫光带随主摆与二级甩尾共同掠过吊卡
        let sweep_off = (angle + sub_angle * 0.75).sin() * 12.0;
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

/// 猫猫剪影命中外扩容差（DIP）：在真实模切剪影外再放宽一点，避免边缘抖动漏点
pub const CAT_HIT_PAD_DIP: f32 = 2.0;

#[derive(Clone, Debug, Default)]
pub struct HitRegionSnapshot {
    pub card_l: f32,
    pub card_t: f32,
    pub card_r: f32,
    pub card_b: f32,
    pub card_radius: f32,
    pub tab: Option<(f32, f32, f32, f32)>,
    pub cat: Option<(f32, f32, f32, f32)>,
    /// 猫猫真实模切剪影绝对坐标闭合多边形（DIP）；非空时优先于 `cat` 外接矩形
    pub cat_poly: Vec<(f32, f32)>,
    /// 右上单摆猫爪吊卡（球链 + 吊卡）窄实体边界（DIP）
    pub charm: Option<(f32, f32, f32, f32)>,
    pub drag_bar: Option<(f32, f32, f32, f32)>,
    pub close_btn: Option<(f32, f32, f32, f32)>,
}

impl HitRegionSnapshot {
    fn in_rect(x: f32, y: f32, r: (f32, f32, f32, f32)) -> bool {
        x >= r.0 && x <= r.2 && y >= r.1 && y <= r.3
    }

    /// 真圆角矩形命中：剔除圆角外透明三角空白
    pub fn in_rounded_rect(
        x: f32,
        y: f32,
        l: f32,
        t: f32,
        r: f32,
        b: f32,
        radius: f32,
    ) -> bool {
        if x < l || x > r || y < t || y > b {
            return false;
        }
        let rad = radius.clamp(0.0, ((r - l).min(b - t) * 0.5).max(0.0));
        if rad <= 0.0 {
            return true;
        }
        let cx = x.clamp(l + rad, r - rad);
        let cy = y.clamp(t + rad, b - rad);
        let dx = x - cx;
        let dy = y - cy;
        dx * dx + dy * dy <= rad * rad
    }

    fn dist_sq_to_segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
        let vx = b.0 - a.0;
        let vy = b.1 - a.1;
        let wx = px - a.0;
        let wy = py - a.1;
        let len2 = vx * vx + vy * vy;
        let t = if len2 > 1e-9 {
            ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dx = wx - vx * t;
        let dy = wy - vy * t;
        dx * dx + dy * dy
    }

    /// 点在闭合多边形内，或距多边形边界不超过 `pad`（外扩容差）
    pub fn in_polygon_or_near(px: f32, py: f32, poly: &[(f32, f32)], pad: f32) -> bool {
        let n = poly.len();
        if n < 3 {
            return false;
        }
        let mut inside = false;
        let mut prev = poly[n - 1];
        for &cur in poly.iter() {
            let (xi, yi) = cur;
            let (xj, yj) = prev;
            if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
                inside = !inside;
            }
            prev = cur;
        }
        if inside {
            return true;
        }
        if pad > 0.0 {
            let pad2 = pad * pad;
            let mut prev = poly[n - 1];
            for &cur in poly.iter() {
                if Self::dist_sq_to_segment(px, py, prev, cur) <= pad2 {
                    return true;
                }
                prev = cur;
            }
        }
        false
    }

    /// 是否包含任何可交互实体；空快照代表纯展示（Toast）应整体点击穿透
    pub fn has_interactive(&self) -> bool {
        (self.card_r > self.card_l && self.card_b > self.card_t)
            || self.tab.is_some()
            || self.cat.is_some()
            || self.charm.is_some()
            || self.cat_poly.len() >= 3
    }

    pub fn hits_card(&self, x: f32, y: f32) -> bool {
        Self::in_rounded_rect(
            x,
            y,
            self.card_l,
            self.card_t,
            self.card_r,
            self.card_b,
            self.card_radius,
        )
    }

    pub fn hits_cat(&self, x: f32, y: f32) -> bool {
        if self.cat_poly.len() >= 3 {
            return Self::in_polygon_or_near(x, y, &self.cat_poly, CAT_HIT_PAD_DIP);
        }
        self.cat.map_or(false, |c| Self::in_rect(x, y, c))
    }

    pub fn hits_opaque(&self, x: f32, y: f32) -> bool {
        if self.hits_card(x, y) {
            return true;
        }
        if let Some(t) = self.tab {
            if Self::in_rounded_rect(x, y, t.0, t.1, t.2, t.3, 9.0) {
                return true;
            }
        }
        if let Some(c) = self.charm {
            if Self::in_rect(x, y, c) {
                return true;
            }
        }
        if self.hits_cat(x, y) {
            return true;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_card_rejects_transparent_corners_and_accepts_interior() {
        let snap = HitRegionSnapshot {
            card_l: 10.0,
            card_t: 20.0,
            card_r: 210.0,
            card_b: 88.0,
            card_radius: R_OUTER,
            ..Default::default()
        };
        // 圆角矩形外接框四角（透明三角空白）全部剔除
        assert!(!snap.hits_opaque(10.0, 20.0));
        assert!(!snap.hits_opaque(210.0, 20.0));
        assert!(!snap.hits_opaque(10.0, 88.0));
        assert!(!snap.hits_opaque(210.0, 88.0));
        // 靠近角点但仍落在圆角弧外
        assert!(!snap.hits_opaque(12.0, 22.0));
        assert!(!snap.hits_opaque(26.0 - 13.0, 36.0 - 13.0));
        // 圆角内部与弧内实体命中
        assert!(snap.hits_opaque(110.0, 50.0));
        assert!(snap.hits_opaque(26.0, 36.0));
        assert!(snap.hits_opaque(26.0 - 11.0, 36.0 - 11.0));
        // 卡外透明边距不命中
        assert!(!snap.hits_opaque(5.0, 50.0));
        assert!(!snap.hits_opaque(215.0, 50.0));
    }

    #[test]
    fn bottom_accent_off_settings_reserve_and_prism_matrix_center() {
        let settings = crate::settings::Settings {
            bottom_accent_style: BottomAccentStyle::Off,
            ..Default::default()
        };
        let text = settings.serialize_ini();
        assert!(text.contains("bottom_accent=off"));
        assert_eq!(
            crate::settings::parse_ini(&text).bottom_accent_style,
            BottomAccentStyle::Off
        );
        assert_eq!(bottom_reserve_for(BottomAccentStyle::Off), PAD_CERAMIC);
        assert_eq!(
            bottom_reserve_for(BottomAccentStyle::SpectrumRail),
            BOTTOM_RESERVE_DIP
        );

        let m = prism_conic_matrix(212.5, 77.25, 0.73, 1.65);
        let (x, y) = (128.0_f32, 128.0_f32);
        let tx = x * m.M11 + y * m.M21 + m.M31;
        let ty = x * m.M12 + y * m.M22 + m.M32;
        assert!((tx - 212.5).abs() < 1e-3, "center x drifted: {tx}");
        assert!((ty - 77.25).abs() < 1e-3, "center y drifted: {ty}");
    }

    #[test]
    fn hit_snapshot_interactive_and_polygon_hit() {
        assert!(!HitRegionSnapshot::default().has_interactive());
        let poly = vec![(0.0, 0.0), (20.0, 0.0), (20.0, 20.0), (0.0, 20.0)];
        let snap = HitRegionSnapshot {
            card_l: 0.0,
            card_t: 0.0,
            card_r: 10.0,
            card_b: 10.0,
            cat: Some((100.0, 100.0, 120.0, 120.0)),
            cat_poly: poly,
            ..Default::default()
        };
        assert!(snap.has_interactive());
        assert!(snap.hits_opaque(10.0, 10.0));
        assert!(snap.hits_opaque(-1.0, 10.0));
        assert!(!snap.hits_opaque(-4.0, 10.0));
    }

    #[test]
    fn tab_hit_rejects_rounded_corner_transparent_pixel() {
        let snap = HitRegionSnapshot {
            tab: Some((10.0, 10.0, 60.0, 34.0)),
            ..Default::default()
        };
        assert!(snap.has_interactive());
        // 标签左上角圆角 (9 DIP) 之外的透明像素必须拒绝命中
        assert!(!snap.hits_opaque(11.0, 11.0));
        assert!(!snap.hits_opaque(10.5, 10.5));
        // 圆角内侧实体与直边中点正常命中
        assert!(snap.hits_opaque(35.0, 20.0));
        assert!(snap.hits_opaque(35.0, 10.0));
    }
}
