use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::Graphics::DirectWrite::DWRITE_HIT_TEST_METRICS;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F2, VK_F3, VK_F5, VK_HOME, VK_LEFT,
    VK_NEXT, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
};

use crate::app_state::{App, MAX_CODE_LEN};
use crate::assets::Expression;
use crate::editor::{clipboard_get_text, clipboard_set_text, TextDoc};
use crate::tray::TrayAction;
use crate::tsf_bridge::{vk_to_cn_punct_smart, vk_to_en_punct};
use crate::ui_draw::{cand_top_margin, CandHit, StageBtn, CAND_PAD_L};
use crate::win32_host::{drain_events, is_key_down, UiEvent};

impl App {
    pub fn append_composing_char(&mut self, ch: char, from_user: bool) {
        if from_user {
            self.cancel_auto_demo();
        } else if self.is_external_tsf_active() || !self.demo_execution_allowed() {
            self.cancel_auto_demo();
            return;
        }
        if self.code.len() >= MAX_CODE_LEN {
            self.telemetry.status_line =
                format!("单次拼音组词已达 {MAX_CODE_LEN} 字符上限，请先按 Space 上屏或 Enter 原码提交");
            self.set_transient_expr(Expression::Surprise, 400, 1);
            self.stage_dirty = true;
            return;
        }
        self.code.push(ch);
        let dir = if self.code.len() % 2 == 0 { 1.0 } else { -1.0 };
        self.kick_physics(dir, 0.42);
        self.refresh_query(true);
    }

    fn toggle_lang_from_stage(&mut self) {
        if !self.code.is_empty() && !self.lang_punct.english_mode {
            self.commit_raw_code();
        }
        let ops = self.toggle_lang_by_shift();
        self.push_ops_to_active_tsf(ops);
    }

    pub fn toggle_lang_from_tray(&mut self) {
        if !self.server_mode && !self.code.is_empty() && !self.lang_punct.english_mode {
            self.commit_raw_code();
            let _ = self.toggle_lang_by_shift();
        } else {
            let ops = self.toggle_lang_by_shift();
            self.push_ops_to_active_tsf(ops);
        }
    }

    fn handle_stage_punct_key(&mut self, punct: &str) {
        self.cancel_auto_demo();
        if !self.code.is_empty() {
            if !self.candidates.is_empty() {
                self.commit_candidate(self.selected);
            } else {
                self.commit_raw_code();
            }
        }
        self.engine.reset_commit_context();
        self.doc.insert_str(punct);
        self.kick_physics(0.6, 0.45);
        self.on_doc_mutated();
    }

    fn insert_stage_doc_text(&mut self, text: &str) {
        self.doc.insert_str(text);
        self.on_doc_mutated();
    }

    pub fn handle_stage_key(&mut self, vk: u16, repeat: bool, ctrl: bool, alt: bool, shift: bool) {
        if vk == VK_SPACE.0 {
            if self.space_guard.on_space_keydown(repeat) {
                return;
            }
        } else {
            self.space_guard.on_non_space_keydown();
        }

        if vk != VK_SHIFT.0 {
            self.shift_tap_candidate = false;
        } else if !repeat && !ctrl && !alt {
            self.shift_tap_candidate = true;
            return;
        }

        if ctrl && !alt && vk == VK_OEM_PERIOD.0 {
            if !repeat {
                self.toggle_punct_by_ctrl_dot();
            }
            return;
        }

        if !repeat {
            if vk == VK_F2.0 {
                self.toggle_color_mode();
                return;
            }
            if vk == VK_F3.0 {
                self.toggle_peek_cat();
                return;
            }
            if vk == VK_F5.0 {
                self.start_auto_demo();
                return;
            }
        }

        if ctrl && !alt && self.code.is_empty() {
            match vk {
                x if x == b'A' as u16 => {
                    self.doc.select_all();
                    self.stage_dirty = true;
                    return;
                }
                x if x == b'C' as u16 => {
                    let s = self
                        .doc
                        .selected_text()
                        .unwrap_or(&self.doc.text)
                        .to_string();
                    if clipboard_set_text(self.stage_hwnd, &s) {
                        self.telemetry.status_line = "已复制到剪贴板 ✓".to_string();
                        self.stage_dirty = true;
                    }
                    return;
                }
                x if x == b'X' as u16 => {
                    if let Some(sel) = self.doc.selected_text().map(|s| s.to_string()) {
                        if clipboard_set_text(self.stage_hwnd, &sel) {
                            self.doc.backspace();
                            self.telemetry.status_line = "已剪切选中内容 ✓".to_string();
                            self.on_doc_mutated();
                        }
                    }
                    return;
                }
                x if x == b'V' as u16 => {
                    if let Some(txt) = clipboard_get_text(self.stage_hwnd) {
                        if self.doc.insert_str(&txt) {
                            self.telemetry.status_line = "已从剪贴板粘贴 ✓".to_string();
                            self.on_doc_mutated();
                        }
                    }
                    return;
                }
                x if x == b'Z' as u16 => {
                    let ok = if shift { self.doc.redo() } else { self.doc.undo() };
                    if ok {
                        self.telemetry.status_line = if shift { "已重做 ✓" } else { "已撤销 ✓" }.to_string();
                        self.on_doc_mutated();
                    }
                    return;
                }
                x if x == b'Y' as u16 => {
                    if self.doc.redo() {
                        self.telemetry.status_line = "已重做 ✓".to_string();
                        self.on_doc_mutated();
                    }
                    return;
                }
                _ => {}
            }
        }

        if !ctrl && !alt {
            if !self.code.is_empty() && vk == 0xDE && !shift {
                self.cancel_auto_demo();
                if self.code.len() < MAX_CODE_LEN && !self.code.ends_with('\'') {
                    self.code.push('\'');
                    self.kick_physics(1.0, 0.35);
                    self.refresh_query(false);
                }
                self.swallow_stage_char = Some('\'');
                return;
            }
            let is_page_key = !self.code.is_empty()
                && ((vk == VK_OEM_PLUS.0 && !shift && self.total_pages() > 1)
                    || (vk == VK_OEM_MINUS.0 && !shift && self.total_pages() > 1));
            if !is_page_key {
                let punct = if self.lang_punct.english_mode || self.lang_punct.en_punct_mode {
                    vk_to_en_punct(vk, shift)
                } else {
                    vk_to_cn_punct_smart(
                        vk,
                        shift,
                        &mut self.lang_punct.open_dquote,
                        &mut self.lang_punct.open_squote,
                    )
                };
                if let Some(punct) = punct {
                    self.swallow_stage_char =
                        vk_to_en_punct(vk, shift).and_then(|s| s.chars().next());
                    self.handle_stage_punct_key(punct);
                    return;
                }
            }
        }

        if vk == VK_ESCAPE.0 {
            self.cancel_auto_demo();
            if !self.code.is_empty() {
                self.code.clear();
                self.engine.reset_commit_context();
                self.set_transient_expr(Expression::Pout, 450, 2);
                self.refresh_query(true);
                self.hide_candidate_window();
            }
            return;
        }

        if vk == VK_BACK.0 {
            self.cancel_auto_demo();
            if !self.code.is_empty() {
                self.code.pop();
                self.set_transient_expr(Expression::Surprise, 320, 1);
                self.kick_physics(-1.0, 0.35);
                self.refresh_query(true);
            } else if self.doc.backspace() {
                self.on_doc_mutated();
            }
            return;
        }

        if vk == VK_DELETE.0 && self.code.is_empty() {
            if self.doc.delete_forward() {
                self.on_doc_mutated();
            }
            return;
        }

        if !self.code.is_empty() {
            if vk == VK_RETURN.0 {
                self.cancel_auto_demo();
                self.commit_raw_code();
                return;
            }
            if !self.candidates.is_empty() {
                if vk == VK_NEXT.0 || (!shift && vk == VK_OEM_PLUS.0 && self.total_pages() > 1) {
                    self.change_page(1, false);
                    return;
                }
                if vk == VK_PRIOR.0 || (!shift && vk == VK_OEM_MINUS.0 && self.total_pages() > 1) {
                    self.change_page(-1, false);
                    return;
                }
                let vis = self
                    .cand_layout
                    .as_ref()
                    .map(|l| l.visible_count)
                    .unwrap_or_else(|| self.page_candidates().len());
                if vk == VK_RIGHT.0 || vk == VK_DOWN.0 || (vk == VK_TAB.0 && !shift) {
                    if self.selected + 1 < vis {
                        self.select_index(self.selected + 1);
                    } else if self.page + 1 < self.total_pages() {
                        self.change_page(1, false);
                    } else {
                        self.select_index(0);
                    }
                    return;
                }
                if vk == VK_LEFT.0 || vk == VK_UP.0 || (vk == VK_TAB.0 && shift) {
                    if self.selected > 0 {
                        self.select_index(self.selected - 1);
                    } else if self.page > 0 {
                        self.change_page(-1, true);
                    } else if vis > 0 {
                        self.select_index(vis - 1);
                    }
                    return;
                }
                if vk == VK_SPACE.0 {
                    self.cancel_auto_demo();
                    self.commit_candidate(self.selected);
                    self.space_guard.mark_space_consumed();
                    return;
                }
            }
            return;
        }

        let mut caret_moved = false;
        match vk {
            x if x == VK_LEFT.0 => {
                self.doc.move_left(shift);
                caret_moved = true;
            }
            x if x == VK_RIGHT.0 => {
                self.doc.move_right(shift);
                caret_moved = true;
            }
            x if x == VK_HOME.0 => {
                self.doc.move_home(shift);
                caret_moved = true;
            }
            x if x == VK_END.0 => {
                self.doc.move_end(shift);
                caret_moved = true;
            }
            x if x == VK_RETURN.0 => {
                self.doc.insert_str("\n");
                self.on_doc_mutated();
            }
            _ => {}
        }
        if caret_moved {
            self.stage_dirty = true;
        }
    }

    pub fn handle_stage_char(&mut self, ch: char) {
        if let Some(exp) = self.swallow_stage_char.take() {
            if exp == ch {
                return;
            }
        }
        if ch.is_control() {
            return;
        }
        if self.space_guard.should_swallow_char(ch) {
            return;
        }
        self.shift_tap_candidate = false;

        if self.lang_punct.english_mode {
            self.cancel_auto_demo();
            let mut s = [0u8; 4];
            self.doc.insert_str(ch.encode_utf8(&mut s));
            self.on_doc_mutated();
            return;
        }

        if self.code.starts_with('/') {
            if ('1'..='5').contains(&ch) {
                let idx = (ch as usize) - ('1' as usize);
                if idx < self.page_candidates().len() {
                    self.commit_candidate(idx);
                    return;
                }
            }
            if ch.is_ascii_alphanumeric() {
                self.append_composing_char(ch.to_ascii_lowercase(), true);
            }
            return;
        }

        if ch == '/' && self.code.is_empty() {
            self.append_composing_char('/', true);
            return;
        }

        if ch.is_ascii_alphabetic() {
            self.append_composing_char(ch, true);
            return;
        }

        if ch == '\'' && !self.code.is_empty() && !self.code.ends_with('\'') {
            self.append_composing_char('\'', true);
            return;
        }

        if !self.code.is_empty() {
            if matches!(ch, '-' | '=') && self.total_pages() > 1 {
                return;
            }
            if ('1'..='5').contains(&ch) {
                let idx = (ch as usize) - ('1' as usize);
                let vis = self
                    .cand_layout
                    .as_ref()
                    .map(|l| l.visible_count)
                    .unwrap_or_else(|| self.page_candidates().len());
                if idx < vis {
                    self.commit_candidate(idx);
                } else {
                    self.telemetry.status_line = format!("当前页只有 {vis} 个候选词，无第 {} 项", idx + 1);
                    self.stage_dirty = true;
                }
                return;
            }
            self.commit_candidate(self.selected);
        }

        let mapped = if self.lang_punct.en_punct_mode {
            ch
        } else {
            match ch {
                ',' => '，',
                '.' => '。',
                '?' => '？',
                '!' => '！',
                ';' => '；',
                ':' => '：',
                '(' => '（',
                ')' => '）',
                other => other,
            }
        };
        let mut s = [0u8; 4];
        self.insert_stage_doc_text(mapped.encode_utf8(&mut s));
        if ch.is_ascii_punctuation() || mapped != ch {
            self.engine.reset_commit_context();
        }
    }

    pub fn handle_stage_click(&mut self, x: f32, y: f32) {
        if let Some(btn) = self.stage_hits.iter().find(|h| h.contains(x, y)).map(|h| h.id) {
            match btn {
                StageBtn::ToggleMode => self.toggle_color_mode(),
                StageBtn::TogglePeekCat => self.toggle_peek_cat(),
                StageBtn::ToggleLang => self.toggle_lang_from_stage(),
                StageBtn::DemoType => self.start_auto_demo(),
            }
            return;
        }

        if x >= self.editor_rect.left
            && x <= self.editor_rect.right
            && y >= self.editor_rect.top
            && y <= self.editor_rect.bottom
        {
            if !self.code.is_empty() {
                self.commit_raw_code();
            }
            if let Some(layout) = &self.editor_layout {
                unsafe {
                    let mut trailing = BOOL::default();
                    let mut inside = BOOL::default();
                    let mut hm = DWRITE_HIT_TEST_METRICS::default();
                    if layout
                        .HitTestPoint(
                            x - self.editor_origin.0,
                            y - self.editor_origin.1,
                            &mut trailing,
                            &mut inside,
                            &mut hm,
                        )
                        .is_ok()
                    {
                        let u16_pos =
                            (hm.textPosition + if trailing.as_bool() { hm.length } else { 0 }) as usize;
                        let byte_pos = TextDoc::utf16_offset_to_byte(&self.doc.text, u16_pos);
                        self.doc.set_cursor(byte_pos, is_key_down(VK_SHIFT.0));
                        self.stage_dirty = true;
                    }
                }
            }
        }
    }

    pub fn handle_cand_click(&mut self, x_dip: f32, y_dip: f32) {
        let Some(layout) = self.committed_layout.as_ref() else {
            return;
        };
        if layout.query_revision != self.layout_gen {
            return;
        }
        let lx = x_dip - CAND_PAD_L;
        let ly = y_dip - (8.0 + cand_top_margin(layout.show_cat));
        let hit = layout.hits.iter().find(|h| h.contains(lx, ly)).map(|h| h.id);
        if let Some(CandHit::Candidate(i)) = hit {
            self.commit_candidate(i);
        }
    }

    pub fn process_events(&mut self) {
        for ev in drain_events() {
            match ev {
                UiEvent::StageSize { w_px, h_px, dpi, minimized } => {
                    self.stage_minimized = minimized;
                    if minimized {
                        self.hide_candidate_window();
                        continue;
                    }
                    if w_px > 0 && h_px > 0 {
                        self.stage_w = w_px as f32 * 96.0 / dpi;
                        self.stage_h = h_px as f32 * 96.0 / dpi;
                        self.stage_bg_cache.invalidate();
                        // 恢复重建 pending 期间旧 surface 已不可用：只记录最新尺寸与脏标记，
                        // 禁止对旧 stage_surface 调用 resize()，等重建成功后按最新尺寸自然创建。
                        if !self.graphics_recovery_pending {
                            if let Err(e) = self.stage_surface.resize(&self.core, w_px, h_px, dpi) {
                                let _ = self.try_recover_graphics(&e);
                            }
                        }
                        self.stage_dirty = true;
                        self.cand_dirty = true;
                    }
                }
                UiEvent::StageMove => {
                    self.sync_candidate_anchor();
                    if self.cand_visible || self.toast_visible {
                        self.cand_dirty = true;
                    }
                }
                UiEvent::StageEnterSizeMove => {
                    self.stage_in_sizemove = true;
                    self.hide_candidate_window();
                }
                UiEvent::StageExitSizeMove => {
                    self.stage_in_sizemove = false;
                    self.sync_candidate_anchor();
                    if !self.stage_minimized && self.app_active && !self.code.is_empty() {
                        self.cand_dirty = true;
                    }
                }
                UiEvent::StageDpiChanged { dpi, suggested } => unsafe {
                    let _ = SetWindowPos(
                        self.stage_hwnd,
                        HWND::default(),
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let mut rc = RECT::default();
                    let _ = GetClientRect(self.stage_hwnd, &mut rc);
                    let w_px = (rc.right - rc.left).max(1) as u32;
                    let h_px = (rc.bottom - rc.top).max(1) as u32;
                    self.stage_w = w_px as f32 * 96.0 / dpi;
                    self.stage_h = h_px as f32 * 96.0 / dpi;
                    self.stage_bg_cache.invalidate();
                    // 恢复重建 pending 期间禁止触摸旧 stage_surface；仅保留最新尺寸待重建后生效。
                    if !self.graphics_recovery_pending {
                        if let Err(e) = self.stage_surface.resize(&self.core, w_px, h_px, dpi) {
                            let _ = self.try_recover_graphics(&e);
                        }
                    }
                    self.stage_dirty = true;
                    self.cand_dirty = true;
                },
                UiEvent::StageActivateApp(active) => {
                    self.app_active = active;
                    if !active {
                        self.cancel_auto_demo();
                        self.space_guard.reset();
                        self.shift_tap_candidate = false;
                        self.swallow_stage_char = None;
                        self.hide_candidate_window();
                    } else if !self.stage_minimized {
                        self.cand_dirty = true;
                    }
                }
                UiEvent::StageKeyDown { vk, repeat, ctrl, alt, shift } => {
                    self.immediate_redraw = true;
                    self.handle_stage_key(vk, repeat, ctrl, alt, shift);
                }
                UiEvent::StageKeyUp { vk } => {
                    if vk == VK_SPACE.0 {
                        self.space_guard.on_space_keyup();
                    }
                    if vk == VK_SHIFT.0 && self.shift_tap_candidate {
                        self.shift_tap_candidate = false;
                        self.immediate_redraw = true;
                        self.toggle_lang_from_stage();
                    }
                }
                UiEvent::StageChar { utf16 } => {
                    self.immediate_redraw = true;
                    if let Some(ch) = self.stage_surrogate.push_utf16(utf16) {
                        self.handle_stage_char(ch);
                    }
                }
                UiEvent::StageClick { x_dip, y_dip } => {
                    self.immediate_redraw = true;
                    self.handle_stage_click(x_dip, y_dip);
                }
                UiEvent::StageWheel { delta } => {
                    let step = -(delta as f32 / 120.0) * 44.0;
                    self.doc.follow_caret = false;
                    self.doc.scroll_y =
                        (self.doc.scroll_y + step).clamp(0.0, self.editor_max_scroll);
                    self.stage_dirty = true;
                }
                UiEvent::StageClose => {
                    self.cancel_auto_demo();
                    if self.server_mode {
                        self.set_stage_visible(false);
                    } else {
                        self.request_exit();
                        break;
                    }
                }
                UiEvent::CandClick { x_dip, y_dip } => {
                    self.immediate_redraw = true;
                    self.handle_cand_click(x_dip, y_dip);
                }
                UiEvent::CandDpiChanged => {
                    self.cand_last_geom = (0, 0, 0, 0);
                    self.sync_candidate_anchor();
                    self.cand_dirty = true;
                }
                UiEvent::TsfPipeWake => {
                    self.drain_tsf_events();
                    self.enforce_demo_isolation();
                }
                UiEvent::TrayCallback(lp) => {
                    self.immediate_redraw = true;
                    let act = self.tray.as_ref().and_then(|t| {
                        t.handle_message(
                            lp,
                            self.lang_punct.english_mode,
                            self.lang_punct.en_punct_mode,
                            self.mode,
                            self.show_cat,
                            self.bottom_accent_style,
                            self.stage_visible,
                            self.settings.target_fps,
                        )
                    });
                    if let Some(a) = act {
                        match a {
                            TrayAction::ToggleLang => self.toggle_lang_from_tray(),
                            TrayAction::ToggleTheme => self.toggle_color_mode(),
                            TrayAction::ToggleCat => self.toggle_peek_cat(),
                            TrayAction::CycleAccent => self.cycle_bottom_accent(),
                            TrayAction::CycleTargetFps => self.cycle_target_fps(),
                            TrayAction::ToggleStage => {
                                self.set_stage_visible(!self.stage_visible);
                            }
                            TrayAction::Exit => {
                                self.request_exit();
                                break;
                            }
                        }
                    }
                }
                UiEvent::TaskbarCreated => {
                    if let Some(t) = &mut self.tray {
                        t.on_taskbar_recreated(
                            self.lang_punct.english_mode,
                            self.lang_punct.en_punct_mode,
                            self.mode,
                        );
                    }
                }
            }
        }
        self.drain_tsf_events();
        self.enforce_demo_isolation();
    }
}
