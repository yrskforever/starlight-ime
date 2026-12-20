use std::io::Cursor;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum Expression {
    Smile = 0,    // 润色/写回成功/默认愉快
    Calm = 1,     // 默认平静
    Surprise = 2, // 异常提示/退格
    Blush = 3,    // 聊天互动/夸奖
    Pout = 4,     // 取消
    Wink = 5,     // 上屏完成
    Serious = 6,  // 就地润色/指令中
    Sad = 7,      // 报错/空结果/票据失效
}

pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// Premultiplied BGRA8 for Direct2D `DXGI_FORMAT_B8G8R8A8_UNORM`
    pub bgra_premul: Vec<u8>,
}

pub struct SpriteAssets {
    pub expressions: [DecodedImage; 8],
    /// 8 张表情 Alpha 并集外扩后提取的归一化 [0,1]×[0,1] 猫猫头肩闭合剪影点集（供流沙亚克力真实模切 UNION！）
    pub cat_diecut_norm: Vec<(f32, f32)>,
    /// 运行时从猫猫头部区域取样并提亮得到的柔和发色渗光 RGB（0.0..=1.0）
    pub cat_hair_tint: [f32; 3],
}

fn decode_png_premul_bgra(bytes: &[u8]) -> Result<DecodedImage, String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("png read_info failed: {e}"))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("png next_frame failed: {e}"))?;
    let raw = &buf[..info.buffer_size()];
    let pixel_count = (info.width as usize)
        .checked_mul(info.height as usize)
        .ok_or_else(|| "png dimension overflow".to_string())?;
    let byte_cap = pixel_count
        .checked_mul(4)
        .ok_or_else(|| "png buffer overflow".to_string())?;
    let mut bgra = Vec::with_capacity(byte_cap);

    match info.color_type {
        png::ColorType::Rgba => {
            for px in raw.chunks_exact(4) {
                let a = px[3] as u32;
                let r = (px[0] as u32 * a + 127) / 255;
                let g = (px[1] as u32 * a + 127) / 255;
                let b = (px[2] as u32 * a + 127) / 255;
                bgra.extend_from_slice(&[b as u8, g as u8, r as u8, px[3]]);
            }
        }
        png::ColorType::Rgb => {
            for px in raw.chunks_exact(3) {
                bgra.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in raw.chunks_exact(2) {
                let a = px[1] as u32;
                let v = (px[0] as u32 * a + 127) / 255;
                bgra.extend_from_slice(&[v as u8, v as u8, v as u8, px[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for &v in raw {
                bgra.extend_from_slice(&[v, v, v, 255]);
            }
        }
        other => return Err(format!("unsupported png color type: {other:?}")),
    }

    Ok(DecodedImage {
        width: info.width,
        height: info.height,
        bgra_premul: bgra,
    })
}

/// 从 8 张表情 Alpha 并集中自动提取“外扩 6px 模切亚克力”平滑外轮廓（保证换表情时轮廓绝对稳定不跳动）
fn extract_cat_diecut_union(exprs: &[DecodedImage; 8]) -> Vec<(f32, f32)> {
    let w = exprs[0].width as usize;
    let h = exprs[0].height as usize;
    if w == 0 || h == 0 {
        return Vec::new();
    }
    // 1. 8 张贴图 Alpha 并集
    let mut mask = vec![false; w * h];
    for img in exprs {
        if img.width as usize != w || img.height as usize != h {
            continue;
        }
        for i in 0..(w * h) {
            if img.bgra_premul[i * 4 + 3] >= 96 {
                mask[i] = true;
            }
        }
    }
    // 2. 圆形形态学膨胀（在 160px 贴图上约 13px ≈ 显示 76 DIP 时的 6.2 DIP 亚克力透明模切留边！）
    let pad_px = 13i32;
    let r2 = pad_px * pad_px;
    let mut dilated = vec![false; w * h];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if !mask[y as usize * w + x as usize] {
                continue;
            }
            let y0 = (y - pad_px).max(0);
            let y1 = (y + pad_px).min(h as i32 - 1);
            let x0 = (x - pad_px).max(0);
            let x1 = (x + pad_px).min(w as i32 - 1);
            for ny in y0..=y1 {
                let dy = ny - y;
                for nx in x0..=x1 {
                    let dx = nx - x;
                    if dx * dx + dy * dy <= r2 {
                        dilated[ny as usize * w + nx as usize] = true;
                    }
                }
            }
        }
    }

    // 3. 逐行扫描最左/最右边界（步长 4px）构建无自交的平滑闭合外轮廓（上部保留双猫耳轮廓凹陷！）
    // 为了保留双猫耳中间的精致凹槽，额外采集顶边 y_top(x) 曲线！
    let mut top_pts: Vec<(f32, f32)> = Vec::new();
    let step_x = 4usize;
    let mut min_x = w;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    for y in 0..h {
        for x in 0..w {
            if dilated[y * w + x] {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if min_x >= max_x {
        return Vec::new();
    }

    // 上轮廓（从左到右按 x 扫描最高可见点，完美勾勒出两只猫耳尖与头顶弧线！）
    let mut x = min_x;
    while x <= max_x {
        if let Some(y) = (0..h).find(|&yy| dilated[yy * w + x]) {
            top_pts.push((x as f32 / w as f32, y as f32 / h as f32));
        }
        x += step_x;
    }
    if let Some(y) = (0..h).find(|&yy| dilated[yy * w + max_x]) {
        top_pts.push((max_x as f32 / w as f32, y as f32 / h as f32));
    }

    // 右侧边向下到底部，再沿底部回到左侧边向上闭合
    let mut right_pts: Vec<(f32, f32)> = Vec::new();
    let mut left_pts: Vec<(f32, f32)> = Vec::new();
    let start_y_r = top_pts.last().map(|p| (p.1 * h as f32) as usize).unwrap_or(0);
    let start_y_l = top_pts.first().map(|p| (p.1 * h as f32) as usize).unwrap_or(0);

    let mut y = start_y_r;
    while y <= max_y {
        if let Some(rx) = (0..w).rev().find(|&xx| dilated[y * w + xx]) {
            right_pts.push((rx as f32 / w as f32, y as f32 / h as f32));
        }
        y += 5;
    }
    let mut y = max_y;
    while y >= start_y_l {
        if let Some(lx) = (0..w).find(|&xx| dilated[y * w + xx]) {
            left_pts.push((lx as f32 / w as f32, y as f32 / h as f32));
        }
        if y < 5 {
            break;
        }
        y -= 5;
    }

    let mut poly = Vec::with_capacity(top_pts.len() + right_pts.len() + left_pts.len());
    poly.extend(top_pts);
    poly.extend(right_pts);
    poly.extend(left_pts);

    // 两次 Chaikin 角点圆滑滤波，让模切透明边如真激光切割亚克力般丝滑！
    for _ in 0..2 {
        if poly.len() < 4 {
            break;
        }
        let n = poly.len();
        let mut smooth = Vec::with_capacity(n);
        for i in 0..n {
            let a = poly[(i + n - 1) % n];
            let b = poly[i];
            let c = poly[(i + 1) % n];
            smooth.push((
                0.22 * a.0 + 0.56 * b.0 + 0.22 * c.0,
                0.22 * a.1 + 0.56 * b.1 + 0.22 * c.1,
            ));
        }
        poly = smooth;
    }
    poly
}

/// 从立绘上部 42% 头部发丝区域平均取样不透明彩色像素并柔和提亮，用作猫猫与水晶交界处的真实发色渗光
fn sample_cat_hair_tint(img: &DecodedImage) -> [f32; 3] {
    let w = img.width as usize;
    let h = img.height as usize;
    let y_max = (h * 42) / 100;
    let mut sum_r = 0.0_f64;
    let mut sum_g = 0.0_f64;
    let mut sum_b = 0.0_f64;
    let mut weight = 0.0_f64;
    for y in 0..y_max {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            let a = img.bgra_premul[idx + 3] as f64 / 255.0;
            if a < 0.5 {
                continue;
            }
            let b = (img.bgra_premul[idx] as f64 / 255.0 / a).clamp(0.0, 1.0);
            let g = (img.bgra_premul[idx + 1] as f64 / 255.0 / a).clamp(0.0, 1.0);
            let r = (img.bgra_premul[idx + 2] as f64 / 255.0 / a).clamp(0.0, 1.0);
            // 优先给饱和发丝像素更高权重，避开纯白高光与极暗描边
            let mx = r.max(g).max(b);
            let mn = r.min(g).min(b);
            let sat = mx - mn;
            if sat > 0.12 && mx > 0.25 {
                sum_r += r * sat;
                sum_g += g * sat;
                sum_b += b * sat;
                weight += sat;
            }
        }
    }
    if weight <= 1e-4 {
        return [0.76, 0.72, 0.96];
    }
    let r = (sum_r / weight) as f32;
    let g = (sum_g / weight) as f32;
    let b = (sum_b / weight) as f32;
    // 向纯白提亮至清新高明度空气感渗光（L* ~ 0.85）
    let lift = 0.45_f32;
    [
        (r * (1.0 - lift) + lift).clamp(0.0, 1.0),
        (g * (1.0 - lift) + lift).clamp(0.0, 1.0),
        (b * (1.0 - lift) + lift).clamp(0.0, 1.0),
    ]
}

impl SpriteAssets {
    pub fn load_embedded() -> Result<Self, String> {
        let expressions = [
            decode_png_premul_bgra(include_bytes!("../assets/gemini_smile.png"))?,
            decode_png_premul_bgra(include_bytes!("../assets/gemini_calm.png"))?,
            decode_png_premul_bgra(include_bytes!("../assets/gemini_surprise.png"))?,
            decode_png_premul_bgra(include_bytes!("../assets/gemini_blush.png"))?,
            decode_png_premul_bgra(include_bytes!("../assets/gemini_pout.png"))?,
            decode_png_premul_bgra(include_bytes!("../assets/gemini_wink.png"))?,
            decode_png_premul_bgra(include_bytes!("../assets/gemini_serious.png"))?,
            decode_png_premul_bgra(include_bytes!("../assets/gemini_sad.png"))?,
        ];
        let cat_diecut_norm = extract_cat_diecut_union(&expressions);
        let cat_hair_tint = sample_cat_hair_tint(&expressions[0]);
        Ok(Self {
            expressions,
            cat_diecut_norm,
            cat_hair_tint,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_cat_sprite_decodes_with_non_empty_alpha_silhouette() {
        let bytes = include_bytes!("../assets/gemini_smile.png");
        let img = decode_png_premul_bgra(bytes).expect("embedded cat PNG must decode");
        assert!(img.width >= 64 && img.height >= 64);
        assert_eq!(
            img.bgra_premul.len(),
            (img.width as usize) * (img.height as usize) * 4
        );

        let mut opaque = 0usize;
        let mut transparent = 0usize;
        let mut semi = 0usize;
        for px in img.bgra_premul.chunks_exact(4) {
            let a = px[3];
            assert!(
                px[0] <= a && px[1] <= a && px[2] <= a,
                "premultiplied BGRA channel exceeds alpha"
            );
            match a {
                255 => opaque += 1,
                0 => transparent += 1,
                _ => semi += 1,
            }
        }
        let total = (img.width as usize) * (img.height as usize);
        assert!(
            opaque > total / 20,
            "opaque cat silhouette too small: {opaque}/{total}"
        );
        assert!(
            transparent > total / 20,
            "transparent cutout silhouette too small: {transparent}/{total}"
        );
        assert!(semi > 0, "anti-aliased silhouette edge missing");

        let tint = sample_cat_hair_tint(&img);
        assert!(tint
            .iter()
            .all(|c| c.is_finite() && (0.0..=1.0).contains(c)));

        // 全部内嵌表情可加载，且猫猫模切透明轮廓点集非空
        let assets = SpriteAssets::load_embedded().expect("embedded sprite assets must load");
        assert!(assets.cat_diecut_norm.len() >= 16);
        for p in &assets.cat_diecut_norm {
            assert!(p.0.is_finite() && p.1.is_finite());
            assert!((0.0..=1.0).contains(&p.0) && (0.0..=1.0).contains(&p.1));
        }
    }
}
