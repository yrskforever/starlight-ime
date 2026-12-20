#![allow(dead_code)]

//! 输入守卫纯逻辑模块：
//! - `SpaceCharGuard`：物理按压级「空格确认防吞/防自动重复多出空格」过滤器
//! - `LangPunctState`：中英切换 + 中英标点联动 + 成对引号 + 光标旁 900ms 浮标状态机

use std::time::{Duration, Instant};

pub const MODE_TOAST_TOTAL_MS: u64 = 900;
pub const MODE_TOAST_FADE_IN_MS: u64 = 140;
pub const MODE_TOAST_FADE_OUT_MS: u64 = 220;

pub const LABEL_CN_FULL: &str = "中 · ，。";
pub const LABEL_CN_HALF: &str = "中 · ,.";
pub const LABEL_EN: &str = "EN · ,.";

/// 物理按压级「空格确认防吞/防自动重复多出空格」过滤器
#[derive(Default, Debug, Clone)]
pub struct SpaceCharGuard {
    suppressed_until_keyup: bool,
    swallow_next_space: bool,
}

impl SpaceCharGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_non_space_keydown(&mut self) {
        self.swallow_next_space = false;
    }

    pub fn on_space_keydown(&mut self, repeat: bool) -> bool {
        if repeat && self.suppressed_until_keyup {
            self.swallow_next_space = true;
            return true; // 抑制自动重复
        }
        self.swallow_next_space = false;
        false
    }

    pub fn on_space_keyup(&mut self) {
        self.suppressed_until_keyup = false;
        self.swallow_next_space = false;
    }

    pub fn reset(&mut self) {
        self.suppressed_until_keyup = false;
        self.swallow_next_space = false;
    }

    pub fn mark_space_consumed(&mut self) {
        self.suppressed_until_keyup = true;
        self.swallow_next_space = true;
    }

    pub fn should_swallow_char(&mut self, ch: char) -> bool {
        if ch == ' ' && (self.swallow_next_space || self.suppressed_until_keyup) {
            self.swallow_next_space = false;
            true
        } else {
            self.swallow_next_space = false;
            false
        }
    }
}

/// 统一的中英与标点联动状态机（纯 Rust，无 Win32 依赖，便于单测与跨模块共享）
#[derive(Debug, Clone)]
pub struct LangPunctState {
    pub english_mode: bool,
    pub en_punct_mode: bool,
    pub open_dquote: bool,
    pub open_squote: bool,
    pub mode_toast_started: Option<Instant>,
    pub mode_toast_until: Option<Instant>,
}

impl Default for LangPunctState {
    fn default() -> Self {
        Self::new()
    }
}

impl LangPunctState {
    pub fn new() -> Self {
        Self {
            english_mode: false,
            en_punct_mode: false,
            open_dquote: false,
            open_squote: false,
            mode_toast_started: None,
            mode_toast_until: None,
        }
    }

    fn start_toast(&mut self, now: Instant) {
        self.mode_toast_started = Some(now);
        self.mode_toast_until = Some(now + Duration::from_millis(MODE_TOAST_TOTAL_MS));
    }

    /// Shift 轻按切中英：强制同步 `en_punct_mode = english_mode`，复位引号，启动 900ms 浮标。
    pub fn toggle_lang_by_shift(&mut self, now: Instant) {
        self.english_mode = !self.english_mode;
        self.en_punct_mode = self.english_mode;
        self.open_dquote = false;
        self.open_squote = false;
        self.start_toast(now);
    }

    /// `Ctrl+.`：仅在中文模式下翻转英文标点并复位引号、启动 900ms 浮标；英文模式下忽略。
    pub fn toggle_punct_by_ctrl_dot(&mut self, now: Instant) {
        if self.english_mode {
            return;
        }
        self.en_punct_mode = !self.en_punct_mode;
        self.open_dquote = false;
        self.open_squote = false;
        self.start_toast(now);
    }

    /// 以外部权威状态（Server / TSF 广播）同步本地状态。
    pub fn apply_external_mode(
        &mut self,
        english: bool,
        en_punct: bool,
        now: Instant,
        show_toast: bool,
    ) {
        let en_punct = english || en_punct;
        let changed = self.english_mode != english || self.en_punct_mode != en_punct;
        self.english_mode = english;
        self.en_punct_mode = en_punct;
        if changed {
            self.reset_quotes();
        }
        if show_toast {
            self.start_toast(now);
        }
    }

    pub fn reset_quotes(&mut self) {
        self.open_dquote = false;
        self.open_squote = false;
    }

    pub fn current_label(&self) -> &'static str {
        if self.english_mode {
            LABEL_EN
        } else if self.en_punct_mode {
            LABEL_CN_HALF
        } else {
            LABEL_CN_FULL
        }
    }

    /// 返回 `(alpha, scale, label, is_english)`；140ms 弹入、220ms 淡出、过期返回 `None`。
    pub fn toast_visual(&self, now: Instant) -> Option<(f32, f32, &'static str, bool)> {
        let started = self.mode_toast_started?;
        let until = self.mode_toast_until?;
        if now >= until || now < started {
            return None;
        }
        let elapsed = (now - started).as_secs_f32();
        let remaining = (until - now).as_secs_f32();
        let fade_in = MODE_TOAST_FADE_IN_MS as f32 / 1000.0;
        let fade_out = MODE_TOAST_FADE_OUT_MS as f32 / 1000.0;
        let (alpha, scale) = if elapsed < fade_in {
            let t = (elapsed / fade_in).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - t).powi(3);
            (t, 0.86 + 0.14 * ease)
        } else if remaining < fade_out {
            let t = (remaining / fade_out).clamp(0.0, 1.0);
            (t, 0.94 + 0.06 * t)
        } else {
            (1.0, 1.0)
        };
        Some((alpha, scale, self.current_label(), self.english_mode))
    }

    /// 浮标剩余毫秒数；过期后返回 `None`，供 `next_wait_timeout_ms` 恢复 `INFINITE` 空闲睡眠。
    pub fn remaining_toast_ms(&self, now: Instant) -> Option<u32> {
        let _started = self.mode_toast_started?;
        let until = self.mode_toast_until?;
        if now >= until {
            return None;
        }
        let remaining = until.saturating_duration_since(now);
        let ms = remaining.as_millis().max(1);
        Some(ms.min(u32::MAX as u128) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::TextDoc;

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

    #[test]
    fn space_guard_non_space_char_passes_and_keyup_releases() {
        let mut guard = SpaceCharGuard::new();
        guard.mark_space_consumed();
        // 非空格字符永不被吞
        assert!(!guard.should_swallow_char('a'));
        // 物理按键松开前，伴生空格仍被抑制
        assert!(guard.should_swallow_char(' '));
        guard.on_non_space_keydown();
        guard.on_space_keyup();
        assert!(!guard.should_swallow_char(' '));
    }

    #[test]
    fn shift_toggle_forces_en_punct_sync_and_toast_label() {
        let base = Instant::now();
        let mut st = LangPunctState::new();
        assert_eq!(st.current_label(), LABEL_CN_FULL);

        st.toggle_lang_by_shift(base);
        assert!(st.english_mode);
        assert!(st.en_punct_mode);
        assert_eq!(st.current_label(), LABEL_EN);
        let (alpha, scale, label, is_en) = st.toast_visual(base).unwrap();
        assert_eq!(alpha, 0.0);
        assert!((scale - 0.86).abs() < 1e-4);
        assert_eq!(label, LABEL_EN);
        assert!(is_en);

        st.toggle_lang_by_shift(base + Duration::from_millis(1000));
        assert!(!st.english_mode);
        assert!(!st.en_punct_mode);
        assert_eq!(st.current_label(), LABEL_CN_FULL);
        let (_, _, label, is_en) = st
            .toast_visual(base + Duration::from_millis(1000))
            .unwrap();
        assert_eq!(label, LABEL_CN_FULL);
        assert!(!is_en);
    }

    #[test]
    fn shift_toggle_resets_paired_quotes() {
        let base = Instant::now();
        let mut st = LangPunctState::new();
        st.open_dquote = true;
        st.open_squote = true;
        st.toggle_lang_by_shift(base);
        assert!(!st.open_dquote);
        assert!(!st.open_squote);

        st.open_dquote = true;
        st.open_squote = true;
        st.toggle_lang_by_shift(base + Duration::from_millis(1000));
        assert!(!st.open_dquote);
        assert!(!st.open_squote);
    }

    #[test]
    fn ctrl_dot_toggles_only_in_chinese_and_resets_quotes() {
        let base = Instant::now();
        let mut st = LangPunctState::new();
        st.open_dquote = true;
        st.open_squote = true;
        st.toggle_punct_by_ctrl_dot(base);
        assert!(!st.english_mode);
        assert!(st.en_punct_mode);
        assert!(!st.open_dquote);
        assert!(!st.open_squote);
        assert_eq!(st.current_label(), LABEL_CN_HALF);
        let (_, _, label, is_en) = st.toast_visual(base).unwrap();
        assert_eq!(label, LABEL_CN_HALF);
        assert!(!is_en);

        // 中文模式下再次 Ctrl+. 回到中文全角标点
        st.toggle_punct_by_ctrl_dot(base + Duration::from_millis(1000));
        assert!(!st.en_punct_mode);
        assert_eq!(st.current_label(), LABEL_CN_FULL);

        // 英文模式下 Ctrl+. 完全忽略，也不刷新浮标
        st.toggle_lang_by_shift(base + Duration::from_millis(2000));
        let started_before = st.mode_toast_started;
        let until_before = st.mode_toast_until;
        st.toggle_punct_by_ctrl_dot(base + Duration::from_millis(2500));
        assert!(st.english_mode);
        assert!(st.en_punct_mode);
        assert_eq!(st.mode_toast_started, started_before);
        assert_eq!(st.mode_toast_until, until_before);
        assert_eq!(st.current_label(), LABEL_EN);
    }

    #[test]
    fn shift_after_ctrl_dot_resynchronizes_en_punct() {
        let base = Instant::now();
        let mut st = LangPunctState::new();

        // 中文半角 → Shift 到英文 → Shift 回中文必须复位为中文全角标点
        st.toggle_punct_by_ctrl_dot(base);
        assert!(st.en_punct_mode);
        st.toggle_lang_by_shift(base + Duration::from_millis(500));
        assert!(st.english_mode);
        assert!(st.en_punct_mode);
        assert_eq!(st.current_label(), LABEL_EN);

        st.toggle_lang_by_shift(base + Duration::from_millis(1000));
        assert!(!st.english_mode);
        assert!(!st.en_punct_mode);
        assert_eq!(st.current_label(), LABEL_CN_FULL);
    }

    #[test]
    fn toast_timeline_alpha_scale_and_expiry() {
        let base = Instant::now();
        let mut st = LangPunctState::new();
        assert!(st.toast_visual(base).is_none());
        assert!(st.remaining_toast_ms(base).is_none());

        st.toggle_lang_by_shift(base);
        assert_eq!(st.remaining_toast_ms(base), Some(900));

        // 140ms 弹入中点
        let (a, s, _, _) = st.toast_visual(base + Duration::from_millis(70)).unwrap();
        assert!((a - 0.5).abs() < 0.01);
        assert!(s > 0.86 && s < 1.0);

        // 弹入完成，进入保持段
        let (a, s, label, is_en) = st.toast_visual(base + Duration::from_millis(140)).unwrap();
        assert!((a - 1.0).abs() < 1e-4);
        assert!((s - 1.0).abs() < 1e-4);
        assert_eq!(label, LABEL_EN);
        assert!(is_en);

        let (a, s, _, _) = st.toast_visual(base + Duration::from_millis(400)).unwrap();
        assert_eq!(a, 1.0);
        assert_eq!(s, 1.0);

        // 220ms 淡出中点（900 - 110 = 790ms）
        let (a, s, _, _) = st.toast_visual(base + Duration::from_millis(790)).unwrap();
        assert!((a - 0.5).abs() < 0.02);
        assert!(s >= 0.94 && s <= 1.0);

        // 880ms 剩余 20ms，接近 0
        let (a, _, _, _) = st.toast_visual(base + Duration::from_millis(880)).unwrap();
        assert!(a > 0.0 && a < 0.15);

        // 精确 900ms 过期：None，剩余时间归零
        assert!(st.toast_visual(base + Duration::from_millis(900)).is_none());
        assert!(st.remaining_toast_ms(base + Duration::from_millis(900)).is_none());
        assert!(st.toast_visual(base + Duration::from_millis(5000)).is_none());

        // 剩余时间随推进递减
        let rem = st.remaining_toast_ms(base + Duration::from_millis(200)).unwrap();
        assert_eq!(rem, 700);
    }

    #[test]
    fn apply_external_mode_syncs_state_and_optional_toast() {
        let base = Instant::now();
        let mut st = LangPunctState::new();
        st.open_dquote = true;
        st.open_squote = true;

        st.apply_external_mode(false, true, base, false);
        assert!(!st.english_mode);
        assert!(st.en_punct_mode);
        assert!(!st.open_dquote);
        assert!(!st.open_squote);
        assert_eq!(st.current_label(), LABEL_CN_HALF);
        assert!(st.toast_visual(base).is_none());

        st.apply_external_mode(true, true, base + Duration::from_millis(100), true);
        assert!(st.english_mode);
        assert_eq!(st.current_label(), LABEL_EN);
        let (alpha, _, label, is_en) = st.toast_visual(base + Duration::from_millis(100)).unwrap();
        assert_eq!(alpha, 0.0);
        assert_eq!(label, LABEL_EN);
        assert!(is_en);
        assert_eq!(st.remaining_toast_ms(base + Duration::from_millis(100)), Some(900));

        // 相同模式 + show_toast=false 不改变状态
        st.apply_external_mode(true, true, base + Duration::from_millis(200), false);
        assert!(st.english_mode);
        assert_eq!(st.remaining_toast_ms(base + Duration::from_millis(200)), Some(800));

        // 英文态即使外部传入 en_punct=false 也归一化为英文标点
        st.apply_external_mode(true, false, base + Duration::from_millis(300), true);
        assert!(st.english_mode);
        assert!(st.en_punct_mode);
        let (_, _, label, is_en) = st.toast_visual(base + Duration::from_millis(300)).unwrap();
        assert_eq!(label, LABEL_EN);
        assert!(is_en);
    }
}
