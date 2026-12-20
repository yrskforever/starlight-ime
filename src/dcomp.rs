use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;
use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    ID2D1LinearGradientBrush, ID2D1RadialGradientBrush, ID2D1SolidColorBrush,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
    D2D1_COLOR_SPACE_SRGB,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory2, IDWriteFactory5, IDWriteFontCollection,
    IDWriteFontCollection1, IDWriteFontFallback, IDWriteRenderingParams, IDWriteTextFormat,
    IDWriteTextFormat1, IDWriteTextLayout, IDWriteTypography, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_PARAGRAPH_ALIGNMENT,
    DWRITE_PIXEL_GEOMETRY_FLAT, DWRITE_PIXEL_GEOMETRY_RGB,
    DWRITE_RENDERING_MODE_CLEARTYPE_NATURAL_SYMMETRIC, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_UNICODE_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
    DXGI_CREATE_FACTORY_FLAGS, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use crate::assets::{DecodedImage, SpriteAssets};

pub struct GpuCore {
    pub adapter_name: String,
    pub d3d_device: ID3D11Device,
    pub d3d_ctx: ID3D11DeviceContext,
    pub dxgi_factory: IDXGIFactory2,
    pub d2d_factory: ID2D1Factory1,
    pub d2d_device: ID2D1Device,
    pub dcomp_device: IDCompositionDevice,
    pub dwrite: IDWriteFactory,
    pub private_fonts: Option<IDWriteFontCollection>,
    pub tabular_typo: Option<IDWriteTypography>,
    pub text_params: Option<IDWriteRenderingParams>,
}

fn find_fonts_dir() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("fonts");
            if p.is_dir() {
                return Some(p);
            }
            // 开发期 target\release -> 项目根 fonts/
            if let Some(root) = dir.parent().and_then(|p| p.parent()) {
                let p2 = root.join("fonts");
                if p2.is_dir() {
                    return Some(p2);
                }
            }
        }
    }
    let cwd = PathBuf::from("fonts");
    if cwd.is_dir() {
        return Some(cwd);
    }
    None
}

fn load_private_font_collection(dwrite: &IDWriteFactory) -> (Option<IDWriteFontCollection>, bool, bool, bool) {
    let Some(dir) = find_fonts_dir() else {
        return (None, false, false, false);
    };
    let Ok(factory5) = dwrite.cast::<IDWriteFactory5>() else {
        return (None, false, false, false);
    };
    unsafe {
        let Ok(builder) = factory5.CreateFontSetBuilder() else {
            return (None, false, false, false);
        };
        let mut added = 0usize;
        let mut has_chill = false;
        let mut has_wenkai = false;
        let mut has_marker = false;

        if let Ok(entries) = std::fs::read_dir(&dir) {
            for ent in entries.flatten() {
                let path = ent.path();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if ext != "ttf" && ext != "otf" {
                    continue;
                }
                let fname = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let hpath = HSTRING::from(path.as_os_str());
                if let Ok(ff) = factory5.CreateFontFileReference(PCWSTR(hpath.as_ptr()), None) {
                    if builder.AddFontFile(&ff).is_ok() {
                        added += 1;
                        if fname.contains("chillround") {
                            has_chill = true;
                        } else if fname.contains("wenkai") {
                            has_wenkai = true;
                        } else if fname.contains("marker") {
                            has_marker = true;
                        }
                    }
                }
            }
        }
        if added == 0 {
            return (None, false, false, false);
        }
        let Ok(font_set) = builder.CreateFontSet() else {
            return (None, false, false, false);
        };
        let Ok(coll1): windows::core::Result<IDWriteFontCollection1> =
            factory5.CreateFontCollectionFromFontSet(&font_set)
        else {
            return (None, false, false, false);
        };
        let coll: Option<IDWriteFontCollection> = coll1.cast().ok();
        (coll, has_chill, has_wenkai, has_marker)
    }
}

/// 构造带系统回退链的 IDWriteFontFallback：私有高颜值字体 → Noto Sans SC → Microsoft YaHei UI → Segoe UI Emoji
fn build_font_fallback(
    dwrite: &IDWriteFactory,
    primary_family: &str,
    primary_coll: Option<&IDWriteFontCollection>,
) -> Option<IDWriteFontFallback> {
    let factory2 = dwrite.cast::<IDWriteFactory2>().ok()?;
    unsafe {
        let builder = factory2.CreateFontFallbackBuilder().ok()?;
        let full_range = [DWRITE_UNICODE_RANGE {
            first: 0x0000,
            last: 0x10FFFF,
        }];
        let locale = HSTRING::from("zh-CN");

        // 1. 优先查私有高颜值主字体
        if let Some(coll) = primary_coll {
            let fam = HSTRING::from(primary_family);
            let fams = [fam.as_ptr()];
            let _ = builder.AddMapping(
                &full_range,
                &fams,
                coll,
                PCWSTR(locale.as_ptr()),
                PCWSTR::null(),
                1.0,
            );
        }
        // 2. 系统高质量回退链（零豆腐块！）
        let f1 = HSTRING::from("Noto Sans SC");
        let f2 = HSTRING::from("Microsoft YaHei UI");
        let f3 = HSTRING::from("Segoe UI Emoji");
        let f4 = HSTRING::from("Segoe UI Symbol");
        let sys_fams = [f1.as_ptr(), f2.as_ptr(), f3.as_ptr(), f4.as_ptr()];
        let _ = builder.AddMapping(
            &full_range,
            &sys_fams,
            None,
            PCWSTR(locale.as_ptr()),
            PCWSTR::null(),
            1.0,
        );
        builder.CreateFontFallback().ok()
    }
}

impl GpuCore {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let mut d3d_device: Option<ID3D11Device> = None;
            let mut d3d_ctx: Option<ID3D11DeviceContext> = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            let hr = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_ctx),
            );
            if hr.is_err() {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    None,
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    None,
                    Some(&mut d3d_ctx),
                )?;
            }
            let d3d_device = d3d_device.unwrap();
            let d3d_ctx = d3d_ctx.unwrap();
            let dxgi_device: IDXGIDevice = d3d_device.cast()?;
            let adapter_name = dxgi_device
                .GetAdapter()
                .and_then(|a| a.GetDesc())
                .map(|desc| {
                    let end = desc
                        .Description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(desc.Description.len());
                    String::from_utf16_lossy(&desc.Description[..end])
                })
                .unwrap_or_else(|_| "Unknown Adapter".to_string());
            let dxgi_factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = d2d_factory.CreateDevice(&dxgi_device)?;
            let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let (private_fonts, _has_chill, _has_wenkai, _has_marker) =
                load_private_font_collection(&dwrite);

            // 开启等宽数字特性（TABULAR_FIGURES / tnum），彻底杜绝序号/页码/HUD 数值横向抖动
            let tabular_typo = dwrite.CreateTypography().ok().and_then(|typo| {
                typo.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                })
                .ok()?;
                Some(typo)
            });

            // 清晰锐利的 ClearType 子像素渲染参数：提高伽马对比度、强制满强度子像素覆盖、自然对称抗锯齿
            let text_params = match dwrite.CreateRenderingParams() {
                Ok(base) => {
                    let gamma = match base.GetGamma() {
                        g if g > 0.0 => g,
                        _ => 1.8,
                    };
                    let raw_contrast = base.GetEnhancedContrast();
                    let enhanced_contrast = if raw_contrast < 0.65 {
                        0.75
                    } else {
                        raw_contrast
                    };
                    let clear_type_level = base.GetClearTypeLevel().max(1.0);
                    let pixel_geometry = match base.GetPixelGeometry() {
                        DWRITE_PIXEL_GEOMETRY_FLAT => DWRITE_PIXEL_GEOMETRY_RGB,
                        g => g,
                    };
                    match dwrite.CreateCustomRenderingParams(
                        gamma,
                        enhanced_contrast,
                        clear_type_level,
                        pixel_geometry,
                        DWRITE_RENDERING_MODE_CLEARTYPE_NATURAL_SYMMETRIC,
                    ) {
                        Ok(p) => Some(p),
                        Err(_) => Some(base),
                    }
                }
                Err(_) => None,
            };

            Ok(Self {
                adapter_name,
                d3d_device,
                d3d_ctx,
                dxgi_factory,
                d2d_factory,
                d2d_device,
                dcomp_device,
                dwrite,
                private_fonts,
                tabular_typo,
                text_params,
            })
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn make_text_format(
        &self,
        family: &str,
        use_private: bool,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        h_align: DWRITE_TEXT_ALIGNMENT,
        v_align: DWRITE_PARAGRAPH_ALIGNMENT,
        wrap: bool,
        ellipsis: bool,
    ) -> windows::core::Result<IDWriteTextFormat> {
        unsafe {
            let fam = HSTRING::from(family);
            let loc = HSTRING::from("zh-CN");
            let coll = if use_private {
                self.private_fonts.as_ref()
            } else {
                None
            };
            let fmt = self.dwrite.CreateTextFormat(
                PCWSTR(fam.as_ptr()),
                coll,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                PCWSTR(loc.as_ptr()),
            )?;
            fmt.SetTextAlignment(h_align)?;
            fmt.SetParagraphAlignment(v_align)?;
            fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            if ellipsis && !wrap {
                if let Ok(sign) = self.dwrite.CreateEllipsisTrimmingSign(&fmt) {
                    let trimming = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    let _ = fmt.SetTrimming(&trimming, Some(&sign));
                }
            }
            // 为私有字体挂载完整系统回退链，防止生僻字或颜文字出现豆腐块
            if use_private && coll.is_some() {
                if let (Ok(fmt1), Some(fb)) = (
                    fmt.cast::<IDWriteTextFormat1>(),
                    build_font_fallback(&self.dwrite, family, coll),
                ) {
                    let _ = fmt1.SetFontFallback(&fb);
                }
            }
            Ok(fmt)
        }
    }

    pub fn create_text_layout(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        max_w: f32,
        max_h: f32,
    ) -> windows::core::Result<IDWriteTextLayout> {
        unsafe {
            let wide: Vec<u16> = text.encode_utf16().collect();
            self.dwrite
                .CreateTextLayout(&wide, fmt, max_w.max(1.0), max_h.max(1.0))
        }
    }

    pub fn measure_text(&self, text: &str, fmt: &IDWriteTextFormat, max_w: f32, max_h: f32) -> (f32, f32) {
        unsafe {
            let Ok(layout) = self.create_text_layout(text, fmt, max_w, max_h) else {
                return (0.0, 0.0);
            };
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            (m.widthIncludingTrailingWhitespace, m.height)
        }
    }
}

pub struct GpuSprites {
    pub expressions: Vec<ID2D1Bitmap1>,
}

impl GpuSprites {
    pub fn upload(ctx: &ID2D1DeviceContext, assets: &SpriteAssets) -> windows::core::Result<Self> {
        let mut expressions = Vec::with_capacity(assets.expressions.len());
        for img in &assets.expressions {
            expressions.push(upload_bitmap(ctx, img)?);
        }
        Ok(Self { expressions })
    }
}

fn upload_bitmap(ctx: &ID2D1DeviceContext, img: &DecodedImage) -> windows::core::Result<ID2D1Bitmap1> {
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        ctx.CreateBitmap(
            D2D_SIZE_U {
                width: img.width,
                height: img.height,
            },
            Some(img.bgra_premul.as_ptr() as *const _),
            img.width * 4,
            &props,
        )
    }
}

pub struct DCompSurface {
    pub ctx: ID2D1DeviceContext,
    pub brush: ID2D1SolidColorBrush,
    pub swapchain: IDXGISwapChain1,
    pub dcomp_device: IDCompositionDevice,
    pub target: Option<IDCompositionTarget>,
    pub visual: Option<IDCompositionVisual>,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: f32,
    pub target_bound: bool,
    pub text_params: Option<IDWriteRenderingParams>,
    pub last_present: Option<Instant>,
    pub resize_count: u64,
    pub capture_next_frame: bool,
    pub last_captured: Option<(u32, u32, Vec<u8>)>,
    pub last_capture_error: Option<String>,
}

impl DCompSurface {
    pub fn new(core: &GpuCore, hwnd: HWND, width_px: u32, height_px: u32, dpi: f32) -> windows::core::Result<Self> {
        unsafe {
            let w = width_px.max(1);
            let h = height_px.max(1);
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swapchain = core
                .dxgi_factory
                .CreateSwapChainForComposition(&core.d3d_device, &desc, None)?;
            let ctx = core
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let _ = ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let _ = ctx.SetTextRenderingParams(core.text_params.as_ref());
            let brush = ctx.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;

            let target = core.dcomp_device.CreateTargetForHwnd(hwnd, true)?;
            let visual = core.dcomp_device.CreateVisual()?;
            visual.SetContent(&swapchain)?;
            target.SetRoot(&visual)?;
            core.dcomp_device.Commit()?;

            let mut s = Self {
                ctx,
                brush,
                swapchain,
                dcomp_device: core.dcomp_device.clone(),
                target: Some(target),
                visual: Some(visual),
                width_px: w,
                height_px: h,
                dpi,
                target_bound: false,
                text_params: core.text_params.clone(),
                last_present: None,
                resize_count: 0,
                capture_next_frame: false,
                last_captured: None,
                last_capture_error: None,
            };
            s.bind_backbuffer()?;
            Ok(s)
        }
    }

    /// 解绑并销毁当前 DComp 目标/视觉，释放 HWND 合成层占用（P1-12）：
    /// 同一 HWND 的 topmost 合成层仅允许绑定一个 IDCompositionTarget，
    /// 设备丢失重建前必须先 SetRoot(None)+Commit+DROP 旧目标，否则 CreateTargetForHwnd 必然失败。
    pub fn release_dcomp_binding(&mut self) {
        invalidate_grad_cache_for_ctx(&self.ctx);
        unsafe {
            self.ctx.SetTarget(None);
            self.target_bound = false;
            if let Some(target) = self.target.take() {
                let _ = target.SetRoot(None::<&IDCompositionVisual>);
                let _ = self.dcomp_device.Commit();
                drop(target);
            }
            if let Some(visual) = self.visual.take() {
                let _ = visual.SetContent(None::<&windows::core::IUnknown>);
                drop(visual);
            }
            let _ = self.dcomp_device.Commit();
        }
    }

    pub fn dpi_scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

    pub fn ensure_bound(&mut self) -> windows::core::Result<()> {
        if !self.target_bound {
            self.bind_backbuffer()?;
        }
        Ok(())
    }

    fn bind_backbuffer(&mut self) -> windows::core::Result<()> {
        unsafe {
            let surface: IDXGISurface = self.swapchain.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi,
                dpiY: self.dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = self.ctx.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            self.ctx.SetTarget(&bmp);
            self.ctx.SetDpi(self.dpi, self.dpi);
            let _ = self.ctx.SetTextRenderingParams(self.text_params.as_ref());
            self.target_bound = true;
            Ok(())
        }
    }

    pub fn resize(&mut self, core: &GpuCore, width_px: u32, height_px: u32, dpi: f32) -> windows::core::Result<()> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        if self.target_bound && w == self.width_px && h == self.height_px && (dpi - self.dpi).abs() < 0.01 {
            return Ok(());
        }
        unsafe {
            self.ctx.SetTarget(None);
            self.target_bound = false;
            if w != self.width_px || h != self.height_px {
                if let Err(e) = self.swapchain.ResizeBuffers(
                    3,
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                ) {
                    let _ = self.bind_backbuffer();
                    return Err(e);
                }
                self.width_px = w;
                self.height_px = h;
                self.resize_count += 1;
            }
            self.dpi = dpi;
            self.bind_backbuffer()?;
            core.dcomp_device.Commit()?;
        }
        Ok(())
    }

    pub fn present(&mut self, core: &GpuCore, sync_interval: u32) -> windows::core::Result<()> {
        if self.capture_next_frame {
            self.capture_next_frame = false;
            match self.capture_rgba(core) {
                Ok(frame) => {
                    self.last_captured = Some(frame);
                    self.last_capture_error = None;
                }
                Err(e) => {
                    self.last_captured = None;
                    self.last_capture_error = Some(format!("{e:?}"));
                }
            }
        }
        unsafe {
            self.swapchain.Present(sync_interval, DXGI_PRESENT(0)).ok()?;
            self.last_present = Some(Instant::now());
            Ok(())
        }
    }

    pub fn take_captured(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.last_captured.take()
    }

    pub fn capture_rgba(&self, core: &GpuCore) -> windows::core::Result<(u32, u32, Vec<u8>)> {
        struct MapGuard<'a> {
            ctx: &'a ID3D11DeviceContext,
            tex: &'a ID3D11Texture2D,
        }
        impl Drop for MapGuard<'_> {
            fn drop(&mut self) {
                unsafe {
                    self.ctx.Unmap(self.tex, 0);
                }
            }
        }

        unsafe {
            let tex: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            let w = desc.Width;
            let h = desc.Height;
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            core.d3d_device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
            let staging = staging.unwrap();
            core.d3d_ctx.CopyResource(&staging, &tex);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            core.d3d_ctx
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let _guard = MapGuard {
                ctx: &core.d3d_ctx,
                tex: &staging,
            };

            let row_bytes = (w as usize).saturating_mul(4);
            let pitch = mapped.RowPitch as usize;
            if pitch < row_bytes || mapped.pData.is_null() {
                return Ok((w, h, vec![0u8; row_bytes.saturating_mul(h as usize)]));
            }
            let mut out = vec![0u8; row_bytes.saturating_mul(h as usize)];
            let base = mapped.pData as *const u8;
            for y in 0..(h as usize) {
                let src = std::slice::from_raw_parts(base.add(y * pitch), row_bytes);
                let dst = &mut out[y * row_bytes..(y + 1) * row_bytes];
                for x in 0..(w as usize) {
                    let b = src[x * 4];
                    let g = src[x * 4 + 1];
                    let r = src[x * 4 + 2];
                    let a = src[x * 4 + 3];
                    if a == 0 {
                        dst[x * 4..x * 4 + 4].copy_from_slice(&[0, 0, 0, 0]);
                    } else if a == 255 {
                        dst[x * 4..x * 4 + 4].copy_from_slice(&[r, g, b, 255]);
                    } else {
                        let af = a as u32;
                        dst[x * 4] = (((r as u32) * 255 + af / 2) / af).min(255) as u8;
                        dst[x * 4 + 1] = (((g as u32) * 255 + af / 2) / af).min(255) as u8;
                        dst[x * 4 + 2] = (((b as u32) * 255 + af / 2) / af).min(255) as u8;
                        dst[x * 4 + 3] = a;
                    }
                }
            }
            Ok((w, h, out))
        }
    }
}

impl Drop for DCompSurface {
    fn drop(&mut self) {
        invalidate_grad_cache_for_ctx(&self.ctx);
    }
}

pub fn save_rgba_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("create png failed: {e}"))?;
    let mut encoder = png::Encoder::new(file, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("png header failed: {e}"))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| format!("png write failed: {e}"))?;
    Ok(())
}

// ── 复用缓存画刷的 0 弥散渐变实体工艺绘图原语 ──

pub fn snap_fill(v: f32, scale: f32) -> f32 {
    (v * scale).round() / scale
}

pub fn snap_stroke(v: f32, scale: f32) -> f32 {
    ((v * scale).floor() + 0.5) / scale
}

pub fn rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: l,
        top: t,
        right: r,
        bottom: b,
    }
}

pub fn fill_rect_b(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    r: D2D_RECT_F,
    scale: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        brush.SetColor(&color);
        let sr = rect(
            snap_fill(r.left, scale),
            snap_fill(r.top, scale),
            snap_fill(r.right, scale),
            snap_fill(r.bottom, scale),
        );
        ctx.FillRectangle(&sr, brush);
    }
}

pub fn fill_rrect(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    r: D2D_RECT_F,
    radius: f32,
    scale: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        brush.SetColor(&color);
        let rr = D2D1_ROUNDED_RECT {
            rect: rect(
                snap_fill(r.left, scale),
                snap_fill(r.top, scale),
                snap_fill(r.right, scale),
                snap_fill(r.bottom, scale),
            ),
            radiusX: radius,
            radiusY: radius,
        };
        ctx.FillRoundedRectangle(&rr, brush);
    }
}

pub fn stroke_rrect_px(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    r: D2D_RECT_F,
    radius: f32,
    scale: f32,
    px: u32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        brush.SetColor(&color);
        let stroke_w = (px.max(1) as f32) / scale;
        let snap = if px % 2 == 1 { snap_stroke } else { snap_fill };
        let rr = D2D1_ROUNDED_RECT {
            rect: rect(
                snap(r.left, scale),
                snap(r.top, scale),
                snap(r.right, scale),
                snap(r.bottom, scale),
            ),
            radiusX: radius,
            radiusY: radius,
        };
        ctx.DrawRoundedRectangle(&rr, brush, stroke_w, None);
    }
}

pub fn stroke_hairline_line(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    scale: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        brush.SetColor(&color);
        let horizontal = (y0 - y1).abs() < 0.01;
        let vertical = (x0 - x1).abs() < 0.01;
        let (sx0, sy0, sx1, sy1) = if horizontal {
            let y = snap_stroke(y0, scale);
            (snap_fill(x0, scale), y, snap_fill(x1, scale), y)
        } else if vertical {
            let x = snap_stroke(x0, scale);
            (x, snap_fill(y0, scale), x, snap_fill(y1, scale))
        } else {
            (x0, y0, x1, y1)
        };
        ctx.DrawLine(
            D2D_POINT_2F { x: sx0, y: sy0 },
            D2D_POINT_2F { x: sx1, y: sy1 },
            brush,
            1.0 / scale,
            None,
        );
    }
}

pub fn fill_dot(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    cx: f32,
    cy: f32,
    r: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        brush.SetColor(&color);
        ctx.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: r,
                radiusY: r,
            },
            brush,
        );
    }
}

pub fn fill_ellipse_b(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        brush.SetColor(&color);
        ctx.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: rx,
                radiusY: ry,
            },
            brush,
        );
    }
}

pub fn stroke_ellipse_b(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    w: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        brush.SetColor(&color);
        ctx.DrawEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: rx,
                radiusY: ry,
            },
            brush,
            w,
            None,
        );
    }
}

/// 将文字绘制框对齐到物理像素网格（左/上取整，右/下不缩小宽高），消除 125% 缩放下的亚像素发虚
fn snap_text_bounds(ctx: &ID2D1DeviceContext, bounds: D2D_RECT_F) -> D2D_RECT_F {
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

/// P2-10：半透明/淡入淡出文字（alpha < 0.99）在预乘 Alpha 表面上禁用 ClearType 改用灰度抗锯齿，
/// 避免子像素彩边/发黑；候选卡等不透明背景文字（alpha == 1）继续使用 ClearType 保持锐利。
#[inline]
fn text_aa_mode(color: D2D1_COLOR_F) -> windows::Win32::Graphics::Direct2D::D2D1_TEXT_ANTIALIAS_MODE {
    if color.a < 0.99 {
        D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE
    } else {
        D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE
    }
}

pub fn draw_text(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    text: &str,
    fmt: &IDWriteTextFormat,
    bounds: D2D_RECT_F,
    color: D2D1_COLOR_F,
) {
    unsafe {
        brush.SetColor(&color);
        let snapped = snap_text_bounds(ctx, bounds);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let prev_aa = ctx.GetTextAntialiasMode();
        let _ = ctx.SetTextAntialiasMode(text_aa_mode(color));
        ctx.DrawText(
            &wide,
            fmt,
            &snapped,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
        );
        let _ = ctx.SetTextAntialiasMode(prev_aa);
    }
}

/// 强制启用 OpenType `tnum` 等宽数字绘制（用于候选序号、页码、HUD 遥测防抖动）
pub fn draw_text_tabular(
    ctx: &ID2D1DeviceContext,
    core: &GpuCore,
    brush: &ID2D1SolidColorBrush,
    text: &str,
    fmt: &IDWriteTextFormat,
    bounds: D2D_RECT_F,
    color: D2D1_COLOR_F,
) {
    let snapped = snap_text_bounds(ctx, bounds);
    let w = (snapped.right - snapped.left).max(1.0);
    let h = (snapped.bottom - snapped.top).max(1.0);
    if let Ok(layout) = core.create_text_layout(text, fmt, w, h) {
        unsafe {
            if let Some(typo) = &core.tabular_typo {
                let utf16_len = text.encode_utf16().count() as u32;
                if utf16_len > 0 {
                    let _ = layout.SetTypography(
                        typo,
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: utf16_len,
                        },
                    );
                }
            }
            brush.SetColor(&color);
            let prev_aa = ctx.GetTextAntialiasMode();
            let _ = ctx.SetTextAntialiasMode(text_aa_mode(color));
            ctx.DrawTextLayout(
                D2D_POINT_2F {
                    x: snapped.left,
                    y: snapped.top,
                },
                &layout,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
            let _ = ctx.SetTextAntialiasMode(prev_aa);
        }
    } else {
        draw_text(ctx, brush, text, fmt, snapped, color);
    }
}

const GRAD_CACHE_CAP: usize = 96;
const GRAD_CACHE_MAX_STOPS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GradKey {
    ctx_ptr: usize,
    len: u8,
    stops: [(u32, u32, u32, u32, u32); GRAD_CACHE_MAX_STOPS],
}

struct GradBrushCache {
    linear: HashMap<GradKey, ID2D1LinearGradientBrush>,
    radial: HashMap<GradKey, ID2D1RadialGradientBrush>,
}

thread_local! {
    static GRAD_CACHE: RefCell<GradBrushCache> = RefCell::new(GradBrushCache {
        linear: HashMap::new(),
        radial: HashMap::new(),
    });
}

fn grad_key_parts(stops: &[D2D1_GRADIENT_STOP]) -> Option<(u8, [(u32, u32, u32, u32, u32); GRAD_CACHE_MAX_STOPS])> {
    if stops.is_empty() || stops.len() > GRAD_CACHE_MAX_STOPS {
        return None;
    }
    let mut arr = [(0u32, 0u32, 0u32, 0u32, 0u32); GRAD_CACHE_MAX_STOPS];
    for (i, s) in stops.iter().enumerate() {
        arr[i] = (
            s.position.to_bits(),
            s.color.r.to_bits(),
            s.color.g.to_bits(),
            s.color.b.to_bits(),
            s.color.a.to_bits(),
        );
    }
    Some((stops.len() as u8, arr))
}

fn make_grad_key(ctx: &ID2D1DeviceContext, stops: &[D2D1_GRADIENT_STOP]) -> Option<GradKey> {
    let (len, stops) = grad_key_parts(stops)?;
    Some(GradKey {
        ctx_ptr: ctx.as_raw() as usize,
        len,
        stops,
    })
}

/// 清理绑定到指定设备上下文的所有缓存渐变画刷（设备丢失重建 / 销毁前必须调用）
pub fn invalidate_grad_cache_for_ctx(ctx: &ID2D1DeviceContext) {
    let ptr = ctx.as_raw() as usize;
    GRAD_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        cache.linear.retain(|k, _| k.ctx_ptr != ptr);
        cache.radial.retain(|k, _| k.ctx_ptr != ptr);
    });
}

/// 8BPC sRGB 预乘插值线性渐变画刷（带线程局部有界缓存，命中时 0 GPU 纹理创建）
pub fn make_optical_grad_brush(
    ctx: &ID2D1DeviceContext,
    start: D2D_POINT_2F,
    end: D2D_POINT_2F,
    stops: &[D2D1_GRADIENT_STOP],
) -> Option<ID2D1LinearGradientBrush> {
    let key = make_grad_key(ctx, stops);
    if let Some(k) = key {
        let hit = GRAD_CACHE.with(|c| {
            let cache = c.borrow();
            cache.linear.get(&k).map(|brush| {
                unsafe {
                    brush.SetStartPoint(start);
                    brush.SetEndPoint(end);
                }
                brush.clone()
            })
        });
        if hit.is_some() {
            return hit;
        }
    }
    unsafe {
        let stop_coll = ctx
            .CreateGradientStopCollection(
                stops,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_BUFFER_PRECISION_8BPC_UNORM,
                D2D1_EXTEND_MODE_CLAMP,
                D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
            )
            .ok()?;
        let brush = ctx
            .CreateLinearGradientBrush(
                &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: start,
                    endPoint: end,
                },
                None,
                &stop_coll,
            )
            .ok()?;
        if let Some(k) = key {
            let cached = brush.clone();
            GRAD_CACHE.with(|c| {
                let mut cache = c.borrow_mut();
                if cache.linear.len() >= GRAD_CACHE_CAP {
                    cache.linear.clear();
                }
                cache.linear.insert(k, cached);
            });
        }
        Some(brush)
    }
}

/// 8BPC sRGB 预乘插值径向渐变画刷（带线程局部有界缓存，命中时 0 GPU 纹理创建）
pub fn make_radial_grad_brush(
    ctx: &ID2D1DeviceContext,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    stops: &[D2D1_GRADIENT_STOP],
) -> Option<ID2D1RadialGradientBrush> {
    let radius_x = rx.max(1.0);
    let radius_y = ry.max(1.0);
    let key = make_grad_key(ctx, stops);
    if let Some(k) = key {
        let hit = GRAD_CACHE.with(|c| {
            let cache = c.borrow();
            cache.radial.get(&k).map(|brush| {
                unsafe {
                    brush.SetCenter(D2D_POINT_2F { x: cx, y: cy });
                    brush.SetRadiusX(radius_x);
                    brush.SetRadiusY(radius_y);
                }
                brush.clone()
            })
        });
        if hit.is_some() {
            return hit;
        }
    }
    unsafe {
        let stop_coll = ctx
            .CreateGradientStopCollection(
                stops,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_BUFFER_PRECISION_8BPC_UNORM,
                D2D1_EXTEND_MODE_CLAMP,
                D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
            )
            .ok()?;
        let brush = ctx
            .CreateRadialGradientBrush(
                &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: D2D_POINT_2F { x: cx, y: cy },
                    gradientOriginOffset: D2D_POINT_2F { x: 0.0, y: 0.0 },
                    radiusX: radius_x,
                    radiusY: radius_y,
                },
                None,
                &stop_coll,
            )
            .ok()?;
        if let Some(k) = key {
            let cached = brush.clone();
            GRAD_CACHE.with(|c| {
                let mut cache = c.borrow_mut();
                if cache.radial.len() >= GRAD_CACHE_CAP {
                    cache.radial.clear();
                }
                cache.radial.insert(k, cached);
            });
        }
        Some(brush)
    }
}

/// 5 段高斯近似径向空气光晕（位置 0/0.25/0.5/0.75/1.0，alpha 1/0.80/0.42/0.12/0，绝无硬圆边）
pub fn fill_radial_glow(
    ctx: &ID2D1DeviceContext,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    color: D2D1_COLOR_F,
) {
    let a = color.a;
    if a <= 0.001 || rx <= 0.5 || ry <= 0.5 {
        return;
    }
    let stops = [
        D2D1_GRADIENT_STOP { position: 0.00, color: D2D1_COLOR_F { a, ..color } },
        D2D1_GRADIENT_STOP { position: 0.25, color: D2D1_COLOR_F { a: a * 0.80, ..color } },
        D2D1_GRADIENT_STOP { position: 0.50, color: D2D1_COLOR_F { a: a * 0.42, ..color } },
        D2D1_GRADIENT_STOP { position: 0.75, color: D2D1_COLOR_F { a: a * 0.12, ..color } },
        D2D1_GRADIENT_STOP { position: 1.00, color: D2D1_COLOR_F { a: 0.0, ..color } },
    ];
    if let Some(grad) = make_radial_grad_brush(ctx, cx, cy, rx, ry, &stops) {
        unsafe {
            ctx.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: rx,
                    radiusY: ry,
                },
                &grad,
            );
        }
    }
}

pub fn fill_rect_grad(
    ctx: &ID2D1DeviceContext,
    r: D2D_RECT_F,
    start: D2D_POINT_2F,
    end: D2D_POINT_2F,
    stops: &[D2D1_GRADIENT_STOP],
) {
    if let Some(grad) = make_optical_grad_brush(ctx, start, end, stops) {
        unsafe {
            ctx.FillRectangle(&r, &grad);
        }
    }
}

pub fn fill_rrect_grad(
    ctx: &ID2D1DeviceContext,
    r: D2D_RECT_F,
    radius: f32,
    scale: f32,
    start: D2D_POINT_2F,
    end: D2D_POINT_2F,
    stops: &[D2D1_GRADIENT_STOP],
) {
    if let Some(grad) = make_optical_grad_brush(ctx, start, end, stops) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: snap_fill(r.left, scale),
                top: snap_fill(r.top, scale),
                right: snap_fill(r.right, scale),
                bottom: snap_fill(r.bottom, scale),
            },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            ctx.FillRoundedRectangle(&rr, &grad);
        }
    }
}

pub fn stroke_rrect_grad(
    ctx: &ID2D1DeviceContext,
    r: D2D_RECT_F,
    radius: f32,
    scale: f32,
    px_width: f32,
    start: D2D_POINT_2F,
    end: D2D_POINT_2F,
    stops: &[D2D1_GRADIENT_STOP],
) {
    if let Some(grad) = make_optical_grad_brush(ctx, start, end, stops) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: snap_stroke(r.left, scale),
                top: snap_stroke(r.top, scale),
                right: snap_stroke(r.right, scale),
                bottom: snap_stroke(r.bottom, scale),
            },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            ctx.DrawRoundedRectangle(&rr, &grad, px_width / scale, None);
        }
    }
}

pub fn fill_dot_grad(
    ctx: &ID2D1DeviceContext,
    cx: f32,
    cy: f32,
    r: f32,
    stops: &[D2D1_GRADIENT_STOP],
) {
    if let Some(grad) = make_optical_grad_brush(
        ctx,
        D2D_POINT_2F { x: cx - r, y: cy - r },
        D2D_POINT_2F { x: cx + r, y: cy + r },
        stops,
    ) {
        unsafe {
            ctx.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: r,
                    radiusY: r,
                },
                &grad,
            );
        }
    }
}

/// 定向受光 1px 玻璃倒角圆角描边（左上受光亮 → 右下背光柔暗，绝不整圈均亮）
pub fn stroke_rrect_optical_bevel(
    ctx: &ID2D1DeviceContext,
    r: D2D_RECT_F,
    radius: f32,
    scale: f32,
    px_width: f32,
    hi: D2D1_COLOR_F,
    mid: D2D1_COLOR_F,
    lo: D2D1_COLOR_F,
) {
    let stops = [
        D2D1_GRADIENT_STOP { position: 0.0, color: hi },
        D2D1_GRADIENT_STOP { position: 0.42, color: mid },
        D2D1_GRADIENT_STOP { position: 1.0, color: lo },
    ];
    stroke_rrect_grad(
        ctx,
        r,
        radius,
        scale,
        px_width,
        D2D_POINT_2F { x: r.left, y: r.top },
        D2D_POINT_2F { x: r.right, y: r.bottom },
        &stops,
    );
}

/// 判定 Direct2D / DXGI 错误是否属于图形设备丢失或需要重建目标（修复 P0 #2）
pub fn is_recreate_target_error(err: &windows::core::Error) -> bool {
    err.code() == D2DERR_RECREATE_TARGET
}

pub fn is_device_lost_error(err: &windows::core::Error) -> bool {
    let c = err.code();
    c == DXGI_ERROR_DEVICE_REMOVED || c == DXGI_ERROR_DEVICE_RESET || c == DXGI_ERROR_DEVICE_HUNG
}

/// 静态主舞台背景缓存（P1 #11：将线性底 + 3 团高斯光晕 + 984 点阵/叶影缓存为一张同 DPI Bitmap，每帧仅 1 次 DrawBitmap！）
pub struct StageBgCache {
    pub bmp: Option<ID2D1Bitmap1>,
    key: (u32, u32, u32, u8, u8), // (px_w, px_h, dpi_q, style, mode)
}

impl StageBgCache {
    pub fn new() -> Self {
        Self {
            bmp: None,
            key: (0, 0, 0, 255, 255),
        }
    }

    pub fn invalidate(&mut self) {
        self.bmp = None;
        self.key = (0, 0, 0, 255, 255);
    }

    pub fn get_or_render<F>(
        &mut self,
        ctx: &ID2D1DeviceContext,
        px_w: u32,
        px_h: u32,
        dpi: f32,
        style_tag: u8,
        mode_tag: u8,
        draw_fn: F,
    ) -> Option<&ID2D1Bitmap1>
    where
        F: FnOnce(&ID2D1DeviceContext),
    {
        let key = (px_w, px_h, dpi.round() as u32, style_tag, mode_tag);
        if self.key == key && self.bmp.is_some() {
            return self.bmp.as_ref();
        }
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        unsafe {
            let offscreen = ctx
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: px_w.max(1),
                        height: px_h.max(1),
                    },
                    None,
                    0,
                    &props,
                )
                .ok()?;
            let prev_target = ctx.GetTarget().ok();
            ctx.SetTarget(&offscreen);
            ctx.BeginDraw();
            draw_fn(ctx);
            let res = ctx.EndDraw(None, None);
            if let Some(prev) = prev_target {
                ctx.SetTarget(&prev);
            } else {
                ctx.SetTarget(None);
            }
            if res.is_err() {
                return None;
            }
            self.bmp = Some(offscreen);
            self.key = key;
            self.bmp.as_ref()
        }
    }
}

/// 干净安全绘制位图（修复 P2 #2：彻底删掉无用的 ManuallyDrop / transmute / clone 引用计数与提前返回泄漏！）
pub fn draw_bitmap_rect(ctx: &ID2D1DeviceContext, bmp: &ID2D1Bitmap1, dst: D2D_RECT_F, opacity: f32) {
    unsafe {
        let sz = bmp.GetSize();
        if sz.width <= 0.0 || sz.height <= 0.0 {
            return;
        }
        ctx.DrawBitmap(
            bmp,
            Some(&dst),
            opacity,
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            None,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop(position: f32, r: f32, g: f32, b: f32, a: f32) -> D2D1_GRADIENT_STOP {
        D2D1_GRADIENT_STOP {
            position,
            color: D2D1_COLOR_F { r, g, b, a },
        }
    }

    fn key(ctx_ptr: usize, stops: &[D2D1_GRADIENT_STOP]) -> GradKey {
        let (len, arr) = grad_key_parts(stops).expect("stops within cache limit");
        GradKey {
            ctx_ptr,
            len,
            stops: arr,
        }
    }

    #[test]
    fn grad_key_exact_bits_no_false_hits() {
        let a = [
            stop(0.0, 1.0, 0.5, 0.25, 1.0),
            stop(1.0, 0.0, 0.0, 0.0, 0.0),
        ];
        let b = [
            stop(0.0, 1.0, 0.5, 0.25, 1.0),
            stop(1.0, 0.0, 0.0, 0.0, 0.0),
        ];
        assert_eq!(key(0x1234, &a), key(0x1234, &b));

        let diff_pos = [
            stop(0.0, 1.0, 0.5, 0.25, 1.0),
            stop(0.75, 0.0, 0.0, 0.0, 0.0),
        ];
        assert_ne!(key(0x1234, &a), key(0x1234, &diff_pos));

        let diff_color = [
            stop(0.0, 1.0, 0.5, 0.25, 1.0),
            stop(1.0, 0.0, 0.0, 0.01, 0.0),
        ];
        assert_ne!(key(0x1234, &a), key(0x1234, &diff_color));

        let diff_alpha = [
            stop(0.0, 1.0, 0.5, 0.25, 1.0),
            stop(1.0, 0.0, 0.0, 0.0, 0.5),
        ];
        assert_ne!(key(0x1234, &a), key(0x1234, &diff_alpha));

        assert_ne!(key(0x1234, &a), key(0x5678, &a));

        let shorter = [stop(0.0, 1.0, 0.5, 0.25, 1.0)];
        assert_ne!(key(0x1234, &a), key(0x1234, &shorter));

        assert!(grad_key_parts(&[]).is_none());
        let too_many = vec![stop(0.0, 1.0, 1.0, 1.0, 1.0); GRAD_CACHE_MAX_STOPS + 1];
        assert!(grad_key_parts(&too_many).is_none());
        let exact_many = vec![stop(0.0, 1.0, 1.0, 1.0, 1.0); GRAD_CACHE_MAX_STOPS];
        assert!(grad_key_parts(&exact_many).is_some());
    }
}
