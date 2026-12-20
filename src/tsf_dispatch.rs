use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F2, VK_F3, VK_HOME, VK_INSERT, VK_LEFT,
    VK_NEXT, VK_OEM_MINUS, VK_OEM_PLUS, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
    VK_UP,
};

use starlight_protocol::{
    decode_caret_rect, decode_focus, decode_hello_req, decode_key_req, EditOp, KeyEventReq,
    KeyEventResp, MsgKind, MOD_ALT, MOD_CTRL, MOD_SHIFT,
};

use crate::app_state::{App, MAX_CODE_LEN};
use crate::ime_engine::RemoveWordOutcome;
use crate::server_pipe::{PipeEvent, PipeInbound};
use crate::tsf_bridge::{to_utf16, vk_to_cn_punct_smart, vk_to_en_punct, TsfBridge};

impl App {
    pub fn drain_tsf_events(&mut self) {
        let mut events = Vec::new();
        if let Some(tsf) = &self.tsf {
            while let Some(ev) = tsf.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                PipeEvent::ShutdownRequested => {
                    self.request_exit();
                    return;
                }
                PipeEvent::Disconnected(cid) => {
                    if self.tsf.as_mut().map(|t| t.on_disconnect(cid)).unwrap_or(false) {
                        self.code.clear();
                        self.lang_punct.reset_quotes();
                        self.engine.reset_commit_context();
                        self.refresh_query(true);
                        self.hide_candidate_window();
                    }
                }
                PipeEvent::Frame(m) => self.handle_tsf_inbound(m),
            }
        }
    }

    fn handle_tsf_inbound(&mut self, msg: PipeInbound) {
        let Some(kind) = MsgKind::from_u8(msg.hdr.kind) else {
            return;
        };
        match kind {
            MsgKind::Hello => {
                if let Some(req) = decode_hello_req(&msg.body) {
                    let build_match = req.build_id == starlight_protocol::BUILD_ID;
                    if let Some(tsf) = &mut self.tsf {
                        tsf.record_hello(msg.client_id, req.pid, req.build_id);
                    }
                    if server_diag_enabled() {
                        let recorded = self
                            .tsf
                            .as_ref()
                            .and_then(|t| t.last_hello_client())
                            .map(|(cid, pid, bid)| format!("{cid}:{pid}:{bid:#x}"))
                            .unwrap_or_else(|| "none".to_string());
                        server_diag_log(
                            "hello",
                            &format!(
                                "client_id={} pid={} req_build_id={:#x} server_build_id={:#x} build_match={} arch={} appcontainer={} caps={:#x} last_hello={}",
                                msg.client_id,
                                req.pid,
                                req.build_id,
                                starlight_protocol::BUILD_ID,
                                build_match,
                                req.arch,
                                req.is_appcontainer,
                                req.caps,
                                recorded
                            ),
                        );
                    }
                    if let Some(tsf) = &mut self.tsf {
                        tsf.reply_hello(
                            msg.client_id,
                            msg.hdr.seq,
                            msg.hdr.ctx,
                            self.lang_punct.english_mode,
                            self.lang_punct.en_punct_mode,
                        );
                    }
                }
            }
            MsgKind::Focus => {
                if let Some(f) = decode_focus(&msg.body) {
                    let changed = self
                        .tsf
                        .as_mut()
                        .map(|t| t.on_focus(msg.client_id, msg.hdr.ctx, f))
                        .unwrap_or(false);
                    if changed {
                        self.code.clear();
                        self.lang_punct.reset_quotes();
                        self.engine.reset_commit_context();
                        self.refresh_query(true);
                        self.hide_candidate_window();
                    }
                }
            }
            MsgKind::ClearSession => {
                if clear_session_allowed(&self.tsf, msg.client_id, msg.hdr.ctx) {
                    self.code.clear();
                    self.lang_punct.reset_quotes();
                    self.engine.reset_commit_context();
                    self.refresh_query(true);
                    self.hide_candidate_window();
                }
            }
            MsgKind::CaretRect => {
                if let Some(rc) = decode_caret_rect(&msg.body) {
                    if self
                        .tsf
                        .as_mut()
                        .map(|t| t.on_caret(msg.client_id, msg.hdr.ctx, rc))
                        .unwrap_or(false)
                    {
                        self.sync_candidate_anchor();
                        if !self.code.is_empty()
                            || self
                                .lang_punct
                                .remaining_toast_ms(Instant::now())
                                .is_some()
                        {
                            self.cand_dirty = true;
                        }
                    }
                }
            }
            MsgKind::KeyEvent => {
                if let Some(req) = decode_key_req(&msg.body) {
                    let owner_switched = self
                        .tsf
                        .as_mut()
                        .map(|t| t.touch_active(msg.client_id, msg.hdr.ctx))
                        .unwrap_or(false);
                    if owner_switched {
                        self.code.clear();
                        self.lang_punct.reset_quotes();
                        self.engine.reset_commit_context();
                        self.refresh_query(true);
                        self.hide_candidate_window();
                    }
                    let resp = self.handle_tsf_key_with_ctx(&req, msg.hdr.seq, msg.hdr.ctx);
                    if let Some(tsf) = &self.tsf {
                        tsf.reply_key(msg.client_id, msg.hdr.seq, msg.hdr.ctx, &resp);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_tsf_key_with_ctx(
        &mut self,
        req: &KeyEventReq,
        seq: u32,
        ctx: u32,
    ) -> KeyEventResp {
        let shift = (req.mods & MOD_SHIFT) != 0;
        let ctrl = (req.mods & MOD_CTRL) != 0;
        let alt = (req.mods & MOD_ALT) != 0;

        if req.vk == VK_SHIFT.0 {
            if req.down {
                return KeyEventResp {
                    eaten: false,
                    composing: !self.code.is_empty(),
                    ascii_mode: self.lang_punct.english_mode,
                    en_punct_mode: self.lang_punct.en_punct_mode,
                    ops: Vec::new(),
                };
            }
            let before_ascii = self.lang_punct.english_mode;
            let before_en_punct = self.lang_punct.en_punct_mode;
            let ops = self.toggle_lang_by_shift();
            let after_ascii = self.lang_punct.english_mode;
            let after_en_punct = self.lang_punct.en_punct_mode;
            if server_diag_enabled() {
                server_diag_log(
                    "shift_toggle",
                    &format!(
                        "repeat={} before_ascii={} before_en_punct={} after_ascii={} after_en_punct={} seq={} ctx={}",
                        req.repeat,
                        before_ascii,
                        before_en_punct,
                        after_ascii,
                        after_en_punct,
                        seq,
                        ctx
                    ),
                );
            }
            return KeyEventResp {
                eaten: false,
                composing: !self.code.is_empty(),
                ascii_mode: after_ascii,
                en_punct_mode: after_en_punct,
                ops,
            };
        }

        if req.down && (ctrl || alt) {
            if ctrl && !alt && !shift && req.vk == 0xBE {
                let before_ascii = self.lang_punct.english_mode;
                let before_en_punct = self.lang_punct.en_punct_mode;
                if before_ascii {
                    if server_diag_enabled() {
                        server_diag_log(
                            "ctrl_dot",
                            &format!(
                                "action=passthrough repeat={} before_ascii={} before_en_punct={} after_ascii={} after_en_punct={} seq={} ctx={}",
                                req.repeat,
                                before_ascii,
                                before_en_punct,
                                before_ascii,
                                before_en_punct,
                                seq,
                                ctx
                            ),
                        );
                    }
                    return KeyEventResp {
                        eaten: false,
                        composing: !self.code.is_empty(),
                        ascii_mode: before_ascii,
                        en_punct_mode: before_en_punct,
                        ops: Vec::new(),
                    };
                }
                if !req.repeat {
                    self.toggle_punct_by_ctrl_dot();
                }
                let after_ascii = self.lang_punct.english_mode;
                let after_en_punct = self.lang_punct.en_punct_mode;
                if server_diag_enabled() {
                    server_diag_log(
                        "ctrl_dot",
                        &format!(
                            "action=toggle repeat={} before_ascii={} before_en_punct={} after_ascii={} after_en_punct={} seq={} ctx={}",
                            req.repeat,
                            before_ascii,
                            before_en_punct,
                            after_ascii,
                            after_en_punct,
                            seq,
                            ctx
                        ),
                    );
                }
                return KeyEventResp {
                    eaten: true,
                    composing: !self.code.is_empty(),
                    ascii_mode: after_ascii,
                    en_punct_mode: after_en_punct,
                    ops: Vec::new(),
                };
            }
            if ctrl && !alt && !shift && req.vk == VK_DELETE.0 && !self.code.is_empty() {
                let mut ops = Vec::new();
                let outcome = self.remove_or_demote_selected();
                if outcome != RemoveWordOutcome::NotFound {
                    let u = to_utf16(&self.display_code);
                    let c = u.len() as u32;
                    ops.push(EditOp::SetComposition { text: u, caret: c });
                }
                return KeyEventResp {
                    eaten: true,
                    composing: !self.code.is_empty(),
                    ascii_mode: self.lang_punct.english_mode,
                    en_punct_mode: self.lang_punct.en_punct_mode,
                    ops,
                };
            }
            return KeyEventResp {
                eaten: false,
                composing: !self.code.is_empty(),
                ascii_mode: self.lang_punct.english_mode,
                en_punct_mode: self.lang_punct.en_punct_mode,
                ops: Vec::new(),
            };
        }

        let mut ops = Vec::new();
        let mut eaten = false;

        if req.down {
            if req.vk == VK_F2.0 && !req.repeat {
                self.toggle_color_mode();
                eaten = true;
            } else if req.vk == VK_F3.0 && !req.repeat {
                self.toggle_peek_cat();
                eaten = true;
            } else if !self.code.is_empty() {
                if req.vk == VK_ESCAPE.0 {
                    self.code.clear();
                    self.engine.reset_commit_context();
                    self.refresh_query(true);
                    self.hide_candidate_window();
                    ops.push(EditOp::ClearComposition);
                    eaten = true;
                } else if req.vk == VK_BACK.0 {
                    self.code.pop();
                    self.kick_physics(-0.85, 0.72);
                    self.refresh_query(false);
                    if self.code.is_empty() {
                        self.hide_candidate_window();
                        ops.push(EditOp::ClearComposition);
                    } else {
                        let u = to_utf16(&self.display_code);
                        let c = u.len() as u32;
                        ops.push(EditOp::SetComposition { text: u, caret: c });
                    }
                    eaten = true;
                } else if req.vk == VK_RETURN.0 {
                    let raw: String = std::mem::take(&mut self.code)
                        .chars()
                        .filter(|&c| c != '\'')
                        .collect();
                    self.engine.reset_commit_context();
                    self.refresh_query(true);
                    self.hide_candidate_window();
                    ops.push(EditOp::CommitText {
                        text: to_utf16(&raw),
                    });
                    eaten = true;
                } else if req.vk == VK_SPACE.0 {
                    ops = self.commit_candidate_to_tsf_ops(self.selected, "");
                    eaten = true;
                } else if req.vk == 0xDE && !shift {
                    if self.code.len() < MAX_CODE_LEN && !self.code.ends_with('\'') {
                        self.code.push('\'');
                        self.kick_physics(1.0, 0.35);
                        self.refresh_query(false);
                        let u = to_utf16(&self.display_code);
                        let c = u.len() as u32;
                        ops.push(EditOp::SetComposition { text: u, caret: c });
                    }
                    eaten = true;
                } else if let Some(dir) =
                    paging_direction(req.vk, shift, self.total_pages())
                {
                    self.change_page(dir, false);
                    eaten = true;
                } else if let Some(punct) = if self.lang_punct.en_punct_mode {
                    vk_to_en_punct(req.vk, shift)
                } else {
                    vk_to_cn_punct_smart(
                        req.vk,
                        shift,
                        &mut self.lang_punct.open_dquote,
                        &mut self.lang_punct.open_squote,
                    )
                } {
                    ops = self.commit_candidate_to_tsf_ops(self.selected, punct);
                    self.engine.reset_commit_context();
                    eaten = true;
                } else if (b'1' as u16..=b'5' as u16).contains(&req.vk) && !shift {
                    let idx = (req.vk - b'1' as u16) as usize;
                    if idx < self.page_candidates().len() {
                        ops = self.commit_candidate_to_tsf_ops(idx, "");
                    }
                    eaten = true;
                } else if req.vk == VK_RIGHT.0 || req.vk == VK_DOWN.0 || (req.vk == VK_TAB.0 && !shift) {
                    let vis = self.page_candidates().len();
                    if self.selected + 1 < vis {
                        self.select_index(self.selected + 1);
                    } else if self.page + 1 < self.total_pages() {
                        self.change_page(1, false);
                    } else if vis > 0 {
                        self.select_index(0);
                    }
                    eaten = true;
                } else if req.vk == VK_LEFT.0 || req.vk == VK_UP.0 || (req.vk == VK_TAB.0 && shift) {
                    if self.selected > 0 {
                        self.select_index(self.selected - 1);
                    } else if self.page > 0 {
                        self.change_page(-1, true);
                    }
                    eaten = true;
                } else if (b'A' as u16..=b'Z' as u16).contains(&req.vk) && !shift {
                    let ch = (b'a' + (req.vk - b'A' as u16) as u8) as char;
                    if self.code.len() < MAX_CODE_LEN {
                        self.code.push(ch);
                        self.kick_physics(1.0, 0.4);
                        self.refresh_query(false);
                        let u = to_utf16(&self.display_code);
                        let c = u.len() as u32;
                        ops.push(EditOp::SetComposition { text: u, caret: c });
                    }
                    eaten = true;
                } else if matches!(
                    req.vk,
                    v if v == VK_HOME.0 || v == VK_END.0 || v == VK_DELETE.0 || v == VK_INSERT.0
                ) || (req.vk == VK_OEM_PLUS.0 || req.vk == VK_OEM_MINUS.0)
                {
                    eaten = true;
                } else {
                    ops = self.commit_candidate_to_tsf_ops(self.selected, "");
                    eaten = false;
                }
            } else if !self.lang_punct.english_mode
                && (b'A' as u16..=b'Z' as u16).contains(&req.vk)
                && !shift
            {
                let ch = (b'a' + (req.vk - b'A' as u16) as u8) as char;
                if self.code.len() < MAX_CODE_LEN {
                    self.code.push(ch);
                    self.kick_physics(1.0, 0.5);
                    self.refresh_query(true);
                    let u = to_utf16(&self.display_code);
                    let c = u.len() as u32;
                    ops.push(EditOp::SetComposition { text: u, caret: c });
                }
                eaten = true;
            } else if !self.lang_punct.english_mode {
                if let Some(punct) = if self.lang_punct.en_punct_mode {
                    vk_to_en_punct(req.vk, shift)
                } else {
                    vk_to_cn_punct_smart(
                        req.vk,
                        shift,
                        &mut self.lang_punct.open_dquote,
                        &mut self.lang_punct.open_squote,
                    )
                } {
                    ops.push(EditOp::CommitText {
                        text: to_utf16(punct),
                    });
                    self.engine.reset_commit_context();
                    eaten = true;
                }
            }
        }

        KeyEventResp {
            eaten,
            composing: !self.code.is_empty(),
            ascii_mode: self.lang_punct.english_mode,
            en_punct_mode: self.lang_punct.en_punct_mode,
            ops,
        }
    }
}

pub(crate) fn clear_session_allowed(tsf: &Option<TsfBridge>, client_id: u64, ctx: u32) -> bool {
    tsf.as_ref()
        .map(|t| t.matches_owner(client_id, ctx))
        .unwrap_or(false)
}

/// 组字态翻页优先级：`Pagedown`/`=`（非 Shift）向后翻页，`Pageup`/`-`（非 Shift）向前翻页；
/// 必须在半角标点映射之前判定，Shift+= (`+`) 与 Shift+- (`_`) 仍走标点。
pub(crate) fn paging_direction(vk: u16, shift: bool, total_pages: usize) -> Option<i32> {
    if total_pages <= 1 {
        return None;
    }
    if vk == VK_NEXT.0 || (vk == VK_OEM_PLUS.0 && !shift) {
        Some(1)
    } else if vk == VK_PRIOR.0 || (vk == VK_OEM_MINUS.0 && !shift) {
        Some(-1)
    } else {
        None
    }
}

fn server_diag_enabled() -> bool {
    static CACHE: OnceLock<Mutex<(Instant, bool)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        let stale = Instant::now()
            .checked_sub(Duration::from_secs(3))
            .unwrap_or_else(Instant::now);
        Mutex::new((stale, false))
    });
    if let Ok(guard) = cache.lock() {
        let (checked_at, enabled) = *guard;
        if checked_at.elapsed() < Duration::from_secs(2) {
            return enabled;
        }
    }
    let enabled = std::env::var("STARLIGHT_TSF_DIAG").ok().as_deref() == Some("1")
        || std::env::var_os("LOCALAPPDATA")
            .map(|base| {
                std::path::PathBuf::from(base)
                    .join("StarlightIME")
                    .join("diag.flag")
                    .exists()
            })
            .unwrap_or(false);
    if let Ok(mut guard) = cache.lock() {
        *guard = (Instant::now(), enabled);
    }
    enabled
}

fn server_diag_log(event: &str, detail: &str) {
    if !server_diag_enabled() {
        return;
    }
    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let dir = std::path::PathBuf::from(base).join("StarlightIME");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("server_diag.log");
    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let line = format!(
        "ts_ms={} build_id={:#x} event={} {}\n",
        ts_ms,
        starlight_protocol::BUILD_ID,
        event,
        detail
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_client_clear_session_keeps_current_composition() {
        let mut tsf = Some(TsfBridge::test_stub());
        assert!(tsf.as_mut().unwrap().touch_active(1, 5));
        let mut code = String::from("ni");

        // 旧应用迟到的 ClearSession（不同客户端）必须被忽略
        if clear_session_allowed(&tsf, 2, 5) {
            code.clear();
        }
        assert_eq!(code, "ni");

        // 同客户端但错误上下文也必须被忽略
        if clear_session_allowed(&tsf, 1, 6) {
            code.clear();
        }
        assert_eq!(code, "ni");

        // 真正所有者才允许清空
        if clear_session_allowed(&tsf, 1, 5) {
            code.clear();
        }
        assert!(code.is_empty());
    }

    #[test]
    fn halfwidth_punct_mode_pages_with_equals_and_minus_first() {
        assert_eq!(vk_to_en_punct(VK_OEM_PLUS.0, false), Some("="));
        assert_eq!(vk_to_en_punct(VK_OEM_MINUS.0, false), Some("-"));
        assert_eq!(vk_to_en_punct(VK_OEM_PLUS.0, true), Some("+"));

        // 多页时 = / - 优先翻页
        assert_eq!(paging_direction(VK_OEM_PLUS.0, false, 3), Some(1));
        assert_eq!(paging_direction(VK_OEM_MINUS.0, false, 3), Some(-1));
        assert_eq!(paging_direction(VK_NEXT.0, false, 2), Some(1));
        assert_eq!(paging_direction(VK_PRIOR.0, false, 2), Some(-1));

        // Shift+= / Shift+- 不翻页，继续走标点上屏
        assert_eq!(paging_direction(VK_OEM_PLUS.0, true, 3), None);
        assert_eq!(paging_direction(VK_OEM_MINUS.0, true, 3), None);

        // 单页不吞键，仍走半角标点上屏
        assert_eq!(paging_direction(VK_OEM_PLUS.0, false, 1), None);
        assert_eq!(paging_direction(VK_OEM_MINUS.0, false, 0), None);
    }
}
