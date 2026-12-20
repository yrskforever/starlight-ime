//! Starlight IME 系统托盘图标与右键菜单（Win32 Shell_NotifyIconW）

use crate::assets::DecodedImage;
use crate::charm_physics::BottomAccentStyle;
use crate::theme::ColorMode;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BI_RGB, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    PostMessageW, RegisterWindowMessageW, SetForegroundWindow, TrackPopupMenuEx, HICON, ICONINFO,
    MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP,
};

pub const WM_APP_TRAY: u32 = WM_APP + 0x42;
const TRAY_UID: u32 = 0x534C; // "SL"

const CMD_TOGGLE_LANG: u32 = 1001;
const CMD_TOGGLE_THEME: u32 = 1002;
const CMD_TOGGLE_CAT: u32 = 1003;
const CMD_TOGGLE_STAGE: u32 = 1004;
const CMD_CYCLE_ACCENT: u32 = 1005;
const CMD_CYCLE_FPS: u32 = 1006;
const CMD_EXIT: u32 = 1099;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ToggleLang,
    ToggleTheme,
    ToggleCat,
    CycleAccent,
    CycleTargetFps,
    ToggleStage,
    Exit,
}

pub struct TrayIcon {
    hwnd: HWND,
    icon_cn: HICON,
    icon_en: HICON,
    added: bool,
    taskbar_created_msg: u32,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, mascot: Option<&DecodedImage>) -> Result<Self, String> {
        let icon_cn = build_tray_icon(mascot, false)
            .ok_or_else(|| "创建中文态托盘图标失败".to_string())?;
        let icon_en = build_tray_icon(mascot, true).unwrap_or(icon_cn);
        let msg_name = HSTRING::from("TaskbarCreated");
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(msg_name.as_ptr())) };

        let mut tray = Self {
            hwnd,
            icon_cn,
            icon_en,
            added: false,
            taskbar_created_msg,
        };
        tray.add(false, false, ColorMode::Light)?;
        Ok(tray)
    }

    pub fn taskbar_created_msg(&self) -> u32 {
        self.taskbar_created_msg
    }

    pub fn add(
        &mut self,
        english_mode: bool,
        en_punct_mode: bool,
        mode: ColorMode,
    ) -> Result<(), String> {
        let mut nid = self.build_nid(english_mode, en_punct_mode, mode);
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &mut nid).as_bool() };
        if !ok {
            return Err("Shell_NotifyIconW(NIM_ADD) 失败".to_string());
        }
        self.added = true;
        Ok(())
    }

    /// Tooltip 精确显示 [中文 · 中文标点] / [中文 · 英文标点] / [英文 · 英文标点]
    pub fn update(&mut self, english_mode: bool, en_punct_mode: bool, mode: ColorMode) {
        if !self.added {
            let _ = self.add(english_mode, en_punct_mode, mode);
            return;
        }
        let mut nid = self.build_nid(english_mode, en_punct_mode, mode);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
        }
    }

    pub fn on_taskbar_recreated(
        &mut self,
        english_mode: bool,
        en_punct_mode: bool,
        mode: ColorMode,
    ) {
        self.added = false;
        let _ = self.add(english_mode, en_punct_mode, mode);
    }

    /// 处理托盘回调消息，按需弹出右键菜单并返回用户选中的动作
    pub fn handle_message(
        &self,
        lparam: usize,
        english_mode: bool,
        en_punct_mode: bool,
        mode: ColorMode,
        show_cat: bool,
        accent_style: BottomAccentStyle,
        stage_visible: bool,
        target_fps: u32,
    ) -> Option<TrayAction> {
        let evt = (lparam & 0xFFFF) as u32;
        match evt {
            WM_LBUTTONUP => Some(TrayAction::ToggleLang),
            WM_LBUTTONDBLCLK => Some(TrayAction::ToggleStage),
            WM_RBUTTONUP => self.show_context_menu(
                english_mode,
                en_punct_mode,
                mode,
                show_cat,
                accent_style,
                stage_visible,
                target_fps,
            ),
            _ => None,
        }
    }

    fn show_context_menu(
        &self,
        english_mode: bool,
        en_punct_mode: bool,
        mode: ColorMode,
        show_cat: bool,
        accent_style: BottomAccentStyle,
        stage_visible: bool,
        target_fps: u32,
    ) -> Option<TrayAction> {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return None;
            };

            let lang_label = if english_mode {
                "当前：英文 · 英文标点（点击切回中文）"
            } else if en_punct_mode {
                "当前：中文 · 英文标点（点击切为英文）"
            } else {
                "当前：星光中文 · 中文标点（点击切为英文）"
            };
            append_item(menu, CMD_TOGGLE_LANG, lang_label, !english_mode);

            let theme_label = match mode {
                ColorMode::Light => "主题：汽水晴空（切换深夜暮海极光）",
                ColorMode::Dark => "主题：暮海极光（切换日间汽水晴空）",
            };
            append_item(menu, CMD_TOGGLE_THEME, theme_label, false);
            append_item(menu, CMD_TOGGLE_CAT, "破框猫猫挂件", show_cat);

            let accent_label = match accent_style {
                BottomAccentStyle::SpectrumRail => "底部光效：液态丝滑光轨（点击切换）",
                BottomAccentStyle::Off => "底部光效：纯净无底轨（点击切换）",
            };
            append_item(menu, CMD_CYCLE_ACCENT, accent_label, false);
            let fps_label = format!("刷新率：{target_fps} FPS（切换 60/120/180/240）");
            append_item(menu, CMD_CYCLE_FPS, &fps_label, false);

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            let stage_label = if stage_visible {
                "隐藏星光演练台"
            } else {
                "打开星光演练台（调试窗口）"
            };
            append_item(menu, CMD_TOGGLE_STAGE, stage_label, stage_visible);

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            append_item(menu, CMD_EXIT, "退出星光输入法服务", false);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);

            let cmd = TrackPopupMenuEx(
                menu,
                (TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY)
                    .0,
                pt.x,
                pt.y,
                self.hwnd,
                None,
            )
            .0 as u32;

            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);

            match cmd {
                CMD_TOGGLE_LANG => Some(TrayAction::ToggleLang),
                CMD_TOGGLE_THEME => Some(TrayAction::ToggleTheme),
                CMD_TOGGLE_CAT => Some(TrayAction::ToggleCat),
                CMD_CYCLE_ACCENT => Some(TrayAction::CycleAccent),
                CMD_CYCLE_FPS => Some(TrayAction::CycleTargetFps),
                CMD_TOGGLE_STAGE => Some(TrayAction::ToggleStage),
                CMD_EXIT => Some(TrayAction::Exit),
                _ => None,
            }
        }
    }

    fn build_nid(
        &self,
        english_mode: bool,
        en_punct_mode: bool,
        mode: ColorMode,
    ) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: if english_mode {
                self.icon_en
            } else {
                self.icon_cn
            },
            ..Default::default()
        };
        let lang = if english_mode { "英文" } else { "中文" };
        let punct = if english_mode || en_punct_mode {
            "英文标点"
        } else {
            "中文标点"
        };
        let theme = match mode {
            ColorMode::Light => "汽水晴空",
            ColorMode::Dark => "暮海极光",
        };
        let tip = format!("星光输入法 · {theme} [{lang} · {punct}]（左键切中英 / 右键菜单）");
        for (dst, ch) in nid.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
            *dst = ch;
        }
        nid
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_UID,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
            }
            self.added = false;
        }
        unsafe {
            if self.icon_en != self.icon_cn {
                if !self.icon_en.is_invalid() {
                    let _ = DestroyIcon(self.icon_en);
                }
                if !self.icon_cn.is_invalid() {
                    let _ = DestroyIcon(self.icon_cn);
                }
            } else if !self.icon_cn.is_invalid() {
                let _ = DestroyIcon(self.icon_cn);
            }
        }
    }
}

unsafe fn append_item(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    id: u32,
    text: &str,
    checked: bool,
) {
    let h = HSTRING::from(text);
    let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(menu, flags, id as usize, PCWSTR(h.as_ptr()));
}

#[inline]
fn blend_px(buf: &mut [u8], size: usize, x: i32, y: i32, r: f32, g: f32, b: f32, a: f32) {
    if a <= 0.0 || x < 0 || y < 0 || x >= size as i32 || y >= size as i32 {
        return;
    }
    let i = (y as usize * size + x as usize) * 4;
    let inv = 1.0 - a;
    buf[i] = (b * a + buf[i] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    buf[i + 1] = (g * a + buf[i + 1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    buf[i + 2] = (r * a + buf[i + 2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    buf[i + 3] = ((a + (buf[i + 3] as f32 / 255.0) * inv) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8;
}

fn draw_pixel_glyph(
    buf: &mut [u8],
    size: usize,
    glyph: &[&str],
    ox: i32,
    oy: i32,
    px_size: i32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) {
    for (row, line) in glyph.iter().enumerate() {
        for (col, ch) in line.bytes().enumerate() {
            if ch != b'#' && ch != b'1' {
                continue;
            }
            for dy in 0..px_size {
                for dx in 0..px_size {
                    blend_px(
                        buf,
                        size,
                        ox + col as i32 * px_size + dx,
                        oy + row as i32 * px_size + dy,
                        r,
                        g,
                        b,
                        a,
                    );
                }
            }
        }
    }
}

/// 生成 32x32 托盘图标：
/// - 中文态：汽水天空蓝底板 + 星光猫猫头像（无头像时绘制深墨蓝 `中` 像素徽标）+ 粉蓝状态点
/// - 英文态：高对比柔雾深灰蓝底板 + 清晰白色 `E` 像素徽标 + 薄荷青状态点
fn build_tray_icon(mascot: Option<&DecodedImage>, english_mode: bool) -> Option<HICON> {
    const SIZE: usize = 32;
    let mut bgra = vec![0u8; SIZE * SIZE * 4];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = (x as f32 + 0.5) / SIZE as f32;
            let fy = (y as f32 + 0.5) / SIZE as f32;
            let dx = (fx - 0.5).abs();
            let dy = (fy - 0.5).abs();
            let rx = (dx - 0.30).max(0.0);
            let ry = (dy - 0.30).max(0.0);
            let dist = (rx * rx + ry * ry).sqrt() - 0.17;
            let cov = (0.5 - dist * SIZE as f32 * 0.9).clamp(0.0, 1.0);
            if cov <= 0.001 {
                continue;
            }
            let (r, g, b) = if english_mode {
                // 英文态：高对比柔雾深灰蓝（#526A86 → #34485E）
                let t = fy;
                (
                    82.0 + (52.0 - 82.0) * t,
                    106.0 + (72.0 - 106.0) * t,
                    134.0 + (94.0 - 134.0) * t,
                )
            } else {
                // 中文态：汽水晴空天蓝 → 粉蓝渐变
                let t = (fx * 0.35 + fy * 0.65).clamp(0.0, 1.0);
                (
                    96.0 + (54.0 - 96.0) * t,
                    204.0 + (152.0 - 204.0) * t,
                    255.0 + (246.0 - 255.0) * t,
                )
            };
            let idx = (y * SIZE + x) * 4;
            bgra[idx] = (b * cov).round().clamp(0.0, 255.0) as u8;
            bgra[idx + 1] = (g * cov).round().clamp(0.0, 255.0) as u8;
            bgra[idx + 2] = (r * cov).round().clamp(0.0, 255.0) as u8;
            bgra[idx + 3] = (255.0 * cov).round().clamp(0.0, 255.0) as u8;
        }
    }

    if english_mode {
        // 白色 E 像素徽标（1px 深蓝投影提升桌面任意底色对比度）
        const E_GLYPH: [&str; 7] = [
            "11111", "10000", "10000", "11110", "10000", "10000", "11111",
        ];
        draw_pixel_glyph(&mut bgra, SIZE, &E_GLYPH, 11, 10, 2, 8.0, 22.0, 40.0, 0.35);
        draw_pixel_glyph(&mut bgra, SIZE, &E_GLYPH, 10, 9, 2, 255.0, 255.0, 255.0, 1.0);
    } else if let Some(img) = mascot {
        if img.width > 0 && img.height > 0 {
            let sw = img.width as usize;
            let sh = img.height as usize;
            for y in 2..(SIZE - 2) {
                for x in 2..(SIZE - 2) {
                    let sx = ((x - 2) * sw / (SIZE - 4)).min(sw - 1);
                    let sy = ((y - 2) * sh / (SIZE - 4)).min(sh - 1);
                    let si = (sy * sw + sx) * 4;
                    let sa = img.bgra_premul[si + 3] as f32 / 255.0;
                    if sa <= 0.02 {
                        continue;
                    }
                    let di = (y * SIZE + x) * 4;
                    let inv = 1.0 - sa;
                    bgra[di] = (img.bgra_premul[si] as f32 + bgra[di] as f32 * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    bgra[di + 1] = (img.bgra_premul[si + 1] as f32 + bgra[di + 1] as f32 * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    bgra[di + 2] = (img.bgra_premul[si + 2] as f32 + bgra[di + 2] as f32 * inv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let da = bgra[di + 3] as f32 / 255.0;
                    bgra[di + 3] = ((sa + da * inv) * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    } else {
        // 中文兜底：深墨蓝 `中` 像素徽标
        const ZH_GLYPH: [&str; 7] = [
            "...#...", "...#...", "#######", "#..#..#", "#######", "...#...", "...#...",
        ];
        draw_pixel_glyph(&mut bgra, SIZE, &ZH_GLYPH, 9, 9, 2, 255.0, 255.0, 255.0, 0.55);
        draw_pixel_glyph(&mut bgra, SIZE, &ZH_GLYPH, 8, 8, 2, 15.0, 43.0, 82.0, 1.0);
    }

    // 右下角状态小圆点（中文粉蓝星点 / 英文薄荷青圆点）
    let (dot_r, dot_g, dot_b) = if english_mode {
        (143.0, 232.0, 210.0)
    } else {
        (96.0, 208.0, 255.0)
    };
    for y in 21..31 {
        for x in 21..31 {
            let dx = x as f32 - 25.5;
            let dy = y as f32 - 25.5;
            let r2 = dx * dx + dy * dy;
            if r2 <= 18.0 {
                let idx = (y * SIZE + x) * 4;
                let (r, g, b) = if r2 <= 10.0 {
                    (dot_r, dot_g, dot_b)
                } else {
                    (255.0, 255.0, 255.0)
                };
                bgra[idx] = b as u8;
                bgra[idx + 1] = g as u8;
                bgra[idx + 2] = r as u8;
                bgra[idx + 3] = 255;
            }
        }
    }

    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE as i32,
                biHeight: -(SIZE as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(hbm_color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(hbm_color);
            return None;
        }
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());

        let mask_bytes = vec![0u8; SIZE * SIZE / 8];
        let hbm_mask: HBITMAP = CreateBitmap(
            SIZE as i32,
            SIZE as i32,
            1,
            1,
            Some(mask_bytes.as_ptr() as *const _),
        );

        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&ii).ok();
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        icon
    }
}
