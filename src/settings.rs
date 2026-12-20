#![allow(dead_code)]

//! 设置持久化（零新增第三方 crate）：
//! - `%APPDATA%\StarlightIME\settings.ini`
//! - `.tmp` 写入 + `rename` 原子替换
//! - 损坏/缺失/非法字段静默回退默认值

use std::path::{Path, PathBuf};

use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

use crate::charm_physics::BottomAccentStyle;
use crate::theme::ColorMode;

pub const TARGET_FPS_PRESETS: [u32; 4] = [60, 120, 180, 240];
pub const DEFAULT_TARGET_FPS: u32 = 180;

/// 将任意值规整到最近的合法帧率档位；0/无效值回退默认 180。
pub fn normalize_target_fps(v: u32) -> u32 {
    if v == 0 {
        return DEFAULT_TARGET_FPS;
    }
    TARGET_FPS_PRESETS
        .iter()
        .copied()
        .min_by_key(|&p| p.abs_diff(v))
        .unwrap_or(DEFAULT_TARGET_FPS)
}

/// 60 -> 120 -> 180 -> 240 -> 60
pub fn next_target_fps(cur: u32) -> u32 {
    let cur = normalize_target_fps(cur);
    let idx = TARGET_FPS_PRESETS
        .iter()
        .position(|&p| p == cur)
        .unwrap_or(2);
    TARGET_FPS_PRESETS[(idx + 1) % TARGET_FPS_PRESETS.len()]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub color_mode: ColorMode,
    pub show_cat: bool,
    pub lively_motion: bool,
    pub fuzzy_pinyin: bool,
    pub bottom_accent_style: BottomAccentStyle,
    pub target_fps: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            color_mode: ColorMode::Light,
            show_cat: true,
            lively_motion: true,
            fuzzy_pinyin: false,
            bottom_accent_style: BottomAccentStyle::SpectrumRail,
            target_fps: DEFAULT_TARGET_FPS,
        }
    }
}

/// `%APPDATA%\StarlightIME\settings.ini`
pub fn default_settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    if base.is_empty() {
        return None;
    }
    Some(PathBuf::from(base).join("StarlightIME").join("settings.ini"))
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "开" | "是" => Some(true),
        "0" | "false" | "no" | "off" | "关" | "否" => Some(false),
        _ => None,
    }
}

fn parse_color_mode(raw: &str) -> Option<ColorMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "light" | "day" | "日间" | "0" => Some(ColorMode::Light),
        "dark" | "night" | "深夜" | "1" => Some(ColorMode::Dark),
        _ => None,
    }
}

fn parse_bottom_accent(raw: &str) -> Option<BottomAccentStyle> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "rail" | "fusion" | "wave" => Some(BottomAccentStyle::SpectrumRail),
        "off" | "none" | "0" => Some(BottomAccentStyle::Off),
        _ => None,
    }
}

/// 宽容解析 INI；未知键、非法值、损坏行都被忽略并保留默认值，绝不 panic。
pub fn parse_ini(text: &str) -> Settings {
    let mut settings = Settings::default();
    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[')
        {
            continue;
        }
        let Some((raw_key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let value = raw_value
            .split([';', '#'])
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim();
        match key.as_str() {
            "color_mode" | "theme" => {
                if let Some(mode) = parse_color_mode(value) {
                    settings.color_mode = mode;
                }
            }
            "show_cat" => {
                if let Some(v) = parse_bool(value) {
                    settings.show_cat = v;
                }
            }
            "lively_motion" => {
                if let Some(v) = parse_bool(value) {
                    settings.lively_motion = v;
                }
            }
            "fuzzy_pinyin" => {
                if let Some(v) = parse_bool(value) {
                    settings.fuzzy_pinyin = v;
                }
            }
            "bottom_accent" => {
                if let Some(style) = parse_bottom_accent(value) {
                    settings.bottom_accent_style = style;
                }
            }
            "target_fps" => {
                if let Ok(v) = value.parse::<u32>() {
                    if v > 0 {
                        settings.target_fps = normalize_target_fps(v);
                    }
                }
            }
            _ => {}
        }
    }
    settings
}

impl Settings {
    pub fn serialize_ini(&self) -> String {
        let mode = match self.color_mode {
            ColorMode::Light => "light",
            ColorMode::Dark => "dark",
        };
        let accent = match self.bottom_accent_style {
            BottomAccentStyle::SpectrumRail => "rail",
            BottomAccentStyle::Off => "off",
        };
        format!(
            "[settings]\ncolor_mode={mode}\nshow_cat={}\nlively_motion={}\nfuzzy_pinyin={}\nbottom_accent={accent}\ntarget_fps={}\n",
            self.show_cat, self.lively_motion, self.fuzzy_pinyin, self.target_fps
        )
    }

    /// 读取默认路径；缺失/不可读时使用默认值（缺失时参考系统「显示动画」偏好）。
    /// 文件内容损坏时各字段静默回退默认值。
    pub fn load_or_default() -> Settings {
        let Some(path) = default_settings_path() else {
            return Settings::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => parse_ini(&text),
            Err(_) => {
                let mut settings = Settings::default();
                if !system_animations_enabled() {
                    settings.lively_motion = false;
                }
                settings
            }
        }
    }

    pub fn load_from_path(path: &Path) -> Settings {
        match std::fs::read_to_string(path) {
            Ok(text) => parse_ini(&text),
            Err(_) => Settings::default(),
        }
    }

    /// `.tmp` 写入后 `rename` 原子替换默认配置文件。
    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = default_settings_path() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "APPDATA 未设置，无法定位 settings.ini",
            ));
        };
        self.save_to_path(&path)
    }

    pub fn save_to_path(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(format!(".{}.tmp", std::process::id()));
        let tmp = PathBuf::from(tmp_os);
        std::fs::write(&tmp, self.serialize_ini().as_bytes())?;
        if let Err(err) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }
}

fn system_animations_enabled() -> bool {
    unsafe {
        let mut enabled: i32 = 1;
        let ok = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut enabled as *mut i32 as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok();
        !ok || enabled != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_serialize_and_parse() {
        for accent in [
            BottomAccentStyle::SpectrumRail,
            BottomAccentStyle::Off,
        ] {
            let settings = Settings {
                color_mode: ColorMode::Dark,
                show_cat: false,
                lively_motion: false,
                fuzzy_pinyin: true,
                bottom_accent_style: accent,
                target_fps: 240,
            };
            let text = settings.serialize_ini();
            assert_eq!(parse_ini(&text), settings);
        }
        // 默认值往返同样稳定
        let def = Settings::default();
        assert_eq!(def.bottom_accent_style, BottomAccentStyle::SpectrumRail);
        assert_eq!(def.target_fps, 180);
        assert_eq!(parse_ini(&def.serialize_ini()), def);
        assert_eq!(normalize_target_fps(0), 180);
        assert_eq!(normalize_target_fps(300), 240);
        assert_eq!(next_target_fps(60), 120);
        assert_eq!(next_target_fps(120), 180);
        assert_eq!(next_target_fps(180), 240);
        assert_eq!(next_target_fps(240), 60);
        for raw in ["off", "none", "0", "OFF", " None "] {
            assert_eq!(
                parse_ini(&format!("bottom_accent={raw}\n")).bottom_accent_style,
                BottomAccentStyle::Off
            );
        }
        let off = Settings {
            bottom_accent_style: BottomAccentStyle::Off,
            ..Settings::default()
        };
        assert!(off.serialize_ini().contains("bottom_accent=off"));
        // 旧版 fusion / wave 宽容回落到 SpectrumRail
        for raw in ["fusion", "wave", "rail", "FUSION", " Wave "] {
            assert_eq!(
                parse_ini(&format!("bottom_accent={raw}\n")).bottom_accent_style,
                BottomAccentStyle::SpectrumRail
            );
        }
    }

    #[test]
    fn corrupt_text_falls_back_to_defaults() {
        let garbage = "\u{feff}这不是 INI!!!\n[broken\n= = =\ncolor_mode=???\nshow_cat=maybe\nlively_motion=\nfuzzy_pinyin=2\nbottom_accent=sparkle\n";
        assert_eq!(parse_ini(garbage), Settings::default());
        assert_eq!(parse_ini(""), Settings::default());
        assert_eq!(parse_ini("\0\0\0\n\r\n"), Settings::default());
        // 缺失/不存在路径回退默认值
        let missing = std::env::temp_dir().join("starlight_ime_definitely_missing_settings.ini");
        let _ = std::fs::remove_file(&missing);
        assert_eq!(Settings::load_from_path(&missing), Settings::default());
    }

    #[test]
    fn strips_trailing_inline_comments() {
        let text = "[settings]\ncolor_mode=dark ; trailing\nshow_cat=off # note\nlively_motion=on\nfuzzy_pinyin=true\nbottom_accent=wave ; silk\n";
        let parsed = parse_ini(text);
        assert_eq!(parsed.color_mode, ColorMode::Dark);
        assert!(!parsed.show_cat);
        assert!(parsed.lively_motion);
        assert!(parsed.fuzzy_pinyin);
        assert_eq!(parsed.bottom_accent_style, BottomAccentStyle::SpectrumRail);
    }

    #[test]
    fn bool_and_theme_parsing_is_tolerant() {
        let text = "\u{feff}; comment\n# comment\n[settings]\n\
            theme = \"Dark\"\nshow_cat = 0\nlively_motion = YES\nfuzzy_pinyin = on\nunknown_key = 42\n";
        let parsed = parse_ini(text);
        assert_eq!(parsed.color_mode, ColorMode::Dark);
        assert!(!parsed.show_cat);
        assert!(parsed.lively_motion);
        assert!(parsed.fuzzy_pinyin);

        let text2 = "color_mode=日间\nshow_cat=关\nlively_motion=false\nfuzzy_pinyin=1\n";
        let parsed2 = parse_ini(text2);
        assert_eq!(parsed2.color_mode, ColorMode::Light);
        assert!(!parsed2.show_cat);
        assert!(!parsed2.lively_motion);
        assert!(parsed2.fuzzy_pinyin);

        // 非法单字段仅回退该字段默认值
        let partial = parse_ini("color_mode=dark\nshow_cat=不是布尔\n");
        assert_eq!(partial.color_mode, ColorMode::Dark);
        assert!(partial.show_cat);
    }

    #[test]
    fn atomic_save_to_disk_roundtrips() {
        let unique = format!(
            "starlight_ime_settings_test_{}_{}.ini",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        let path = dir.join("settings.ini");
        let settings = Settings {
            color_mode: ColorMode::Dark,
            show_cat: true,
            lively_motion: false,
            fuzzy_pinyin: true,
            bottom_accent_style: BottomAccentStyle::SpectrumRail,
            target_fps: 120,
        };
        settings.save_to_path(&path).expect("save settings");
        assert_eq!(Settings::load_from_path(&path), settings);
        // 覆盖写同样成功且不遗留 .tmp
        let updated = Settings {
            color_mode: ColorMode::Light,
            show_cat: false,
            bottom_accent_style: BottomAccentStyle::Off,
            ..settings
        };
        updated.save_to_path(&path).expect("overwrite settings");
        assert_eq!(Settings::load_from_path(&path), updated);
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(format!(".{}.tmp", std::process::id()));
        assert!(!PathBuf::from(tmp_os).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
