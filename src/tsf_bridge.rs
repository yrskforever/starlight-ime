//! Starlight IME TSF 后台桥接状态与协议辅助（连接 PipeServer 与主 UI 状态机）

use starlight_protocol::{
    encode_commit_push, encode_hello_resp, encode_key_resp, encode_set_composition_push,
    encode_sync_mode, CaretRectMsg, CommitTextPush, FocusMsg, HelloResp, KeyEventResp,
    SetCompositionPush, SyncModePush,
};
use windows::Win32::Foundation::HWND;

use crate::server_pipe::{PipeEvent, PipeServer};

pub struct TsfBridge {
    server: PipeServer,
    pub active_client: Option<u64>,
    pub active_ctx: u32,
    pub active_hwnd: u64,
    pub has_focus: bool,
    pub caret_rect: Option<CaretRectMsg>,
    /// 当前拥有未上屏组字状态的 `(client_id, ctx_id)`
    pub comp_owner: Option<(u64, u32)>,
    /// 最近一次 Hello 握手客户端的 `(client_id, pid, build_id)`
    pub last_hello: Option<(u64, u32, u64)>,
    next_push_seq: u32,
}

impl TsfBridge {
    pub fn start(wake_hwnd: HWND, replace_existing: bool) -> Result<Self, String> {
        let server = PipeServer::start(wake_hwnd, replace_existing)?;
        Ok(Self {
            server,
            active_client: None,
            active_ctx: 0,
            active_hwnd: 0,
            has_focus: false,
            caret_rect: None,
            comp_owner: None,
            last_hello: None,
            next_push_seq: 1,
        })
    }

    #[cfg(test)]
    pub(crate) fn test_stub() -> Self {
        Self {
            server: PipeServer::stub_for_test(),
            active_client: None,
            active_ctx: 0,
            active_hwnd: 0,
            has_focus: false,
            caret_rect: None,
            comp_owner: None,
            last_hello: None,
            next_push_seq: 1,
        }
    }

    pub fn pipe_name(&self) -> &str {
        self.server.pipe_name()
    }

    pub fn try_recv(&self) -> Option<PipeEvent> {
        self.server.try_recv()
    }

    fn alloc_seq(&mut self) -> u32 {
        let s = self.next_push_seq;
        self.next_push_seq = self.next_push_seq.wrapping_add(1).max(1);
        s
    }

    pub fn reply_hello(
        &mut self,
        client_id: u64,
        seq: u32,
        ctx: u32,
        ascii_mode: bool,
        en_punct_mode: bool,
    ) {
        let resp = HelloResp {
            server_pid: std::process::id(),
            ascii_mode,
            en_punct_mode,
            build_id: starlight_protocol::BUILD_ID,
        };
        if let Some(frame) = encode_hello_resp(seq, ctx, &resp) {
            let _ = self.server.send_to(client_id, &frame);
        }
    }

    /// 记录最近一次 Hello 握手客户端信息
    pub fn record_hello(&mut self, client_id: u64, pid: u32, build_id: u64) {
        self.last_hello = Some((client_id, pid, build_id));
    }

    /// 读取最近一次 Hello 握手客户端信息
    pub fn last_hello_client(&self) -> Option<(u64, u32, u64)> {
        self.last_hello
    }

    pub fn reply_key(&self, client_id: u64, seq: u32, ctx: u32, resp: &KeyEventResp) {
        if let Some(frame) = encode_key_resp(seq, ctx, resp) {
            let _ = self.server.send_to(client_id, &frame);
        }
    }

    /// 广播中/英与中/英标点模式变更给所有已连接的 TSF 客户端（Server 为唯一权威状态源）
    pub fn broadcast_mode(&mut self, ascii_mode: bool, en_punct_mode: bool) {
        let seq = self.alloc_seq();
        let msg = SyncModePush {
            ascii_mode,
            en_punct_mode,
        };
        if let Some(frame) = encode_sync_mode(seq, 0, &msg) {
            self.server.broadcast_async(frame);
        }
    }

    /// 主动向当前活跃 TSF 客户端推送提交文本（如鼠标点击悬浮候选词上屏）
    pub fn push_commit(&mut self, text: &str) -> bool {
        let Some(cid) = self.active_client else {
            return false;
        };
        if !self.has_focus {
            return false;
        }
        let seq = self.alloc_seq();
        let msg = CommitTextPush {
            text: to_utf16(text),
        };
        if let Some(frame) = encode_commit_push(seq, self.active_ctx, &msg) {
            self.server.send_to(cid, &frame)
        } else {
            false
        }
    }

    /// 主动向当前活跃 TSF 客户端推送组合串更新或清空组合串
    pub fn push_composition(&mut self, text: &str, composing: bool) -> bool {
        let Some(cid) = self.active_client else {
            return false;
        };
        if !self.has_focus {
            return false;
        }
        let seq = self.alloc_seq();
        let units = to_utf16(text);
        let caret = units.len() as u32;
        let msg = SetCompositionPush {
            text: units,
            caret,
            composing,
        };
        if let Some(frame) = encode_set_composition_push(seq, self.active_ctx, &msg) {
            self.server.send_to(cid, &frame)
        } else {
            false
        }
    }

    /// 记录焦点切换；若失焦或切换上下文，返回 true 表示上层应清空本地组字并隐藏候选窗
    pub fn on_focus(&mut self, client_id: u64, ctx: u32, msg: FocusMsg) -> bool {
        if msg.has_ctx {
            let switched = self.active_client != Some(client_id)
                || self.active_ctx != ctx
                || self.active_hwnd != msg.hwnd;
            if switched {
                self.caret_rect = None;
                self.comp_owner = None;
            }
            self.active_client = Some(client_id);
            self.active_ctx = ctx;
            self.active_hwnd = msg.hwnd;
            self.has_focus = true;
            switched
        } else if self.active_client == Some(client_id) {
            self.has_focus = false;
            self.caret_rect = None;
            self.comp_owner = None;
            true
        } else {
            false
        }
    }

    /// 更新活跃客户端的光标屏幕物理坐标；严格拒绝非当前焦点客户端或上下文的过期坐标
    pub fn on_caret(&mut self, client_id: u64, ctx: u32, msg: CaretRectMsg) -> bool {
        if self.active_client != Some(client_id) {
            return false;
        }
        if ctx != 0 && self.active_ctx != ctx {
            return false;
        }
        if ctx != 0 {
            self.active_ctx = ctx;
        }
        if self.caret_rect == Some(msg) {
            return false;
        }
        self.caret_rect = Some(msg);
        true
    }

    /// 记录正在按键的客户端为活跃客户端（防止极少数应用先收到 KeyEvent 后收到 Focus）；
    /// 返回 true 表示所有者已切换，上层必须清空旧客户端的组字与候选状态
    pub fn touch_active(&mut self, client_id: u64, ctx: u32) -> bool {
        let eff_ctx = if ctx != 0 { ctx } else { self.active_ctx };
        let same_active =
            self.active_client == Some(client_id) && (ctx == 0 || self.active_ctx == ctx);
        let owner_differs = self
            .comp_owner
            .map(|owner| owner != (client_id, eff_ctx))
            .unwrap_or(false);
        let switched = !same_active || owner_differs;
        if switched {
            self.caret_rect = None;
        }
        if switched || self.comp_owner.is_none() {
            self.comp_owner = Some((client_id, eff_ctx));
        }
        self.active_client = Some(client_id);
        if ctx != 0 {
            self.active_ctx = ctx;
        }
        self.has_focus = true;
        switched
    }

    /// 严格校验发送者是否为当前活跃客户端且（若有）是当前组字所有者
    pub fn matches_owner(&self, client_id: u64, ctx: u32) -> bool {
        if self.active_client != Some(client_id) {
            return false;
        }
        if ctx != 0 && self.active_ctx != ctx {
            return false;
        }
        match self.comp_owner {
            Some((owner_cid, owner_ctx)) => {
                owner_cid == client_id && (ctx == 0 || owner_ctx == ctx)
            }
            None => true,
        }
    }

    /// 客户端断开；如果是当前活跃客户端或组字所有者，清空光标缓存与组字所有权并提示清空组字
    pub fn on_disconnect(&mut self, client_id: u64) -> bool {
        let was_active = self.active_client == Some(client_id);
        let was_owner = self
            .comp_owner
            .map(|(cid, _)| cid == client_id)
            .unwrap_or(false);
        if !was_active && !was_owner {
            return false;
        }
        self.caret_rect = None;
        self.comp_owner = None;
        if was_active {
            self.active_client = None;
            self.active_ctx = 0;
            self.active_hwnd = 0;
            self.has_focus = false;
        }
        true
    }
}

pub fn to_utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// 全套中文全角标点映射（支持成对智能双引号 “” / 单引号 ‘’，空码态与组字态共用）
pub fn vk_to_cn_punct_smart(
    vk: u16,
    shift: bool,
    open_dquote: &mut bool,
    open_squote: &mut bool,
) -> Option<&'static str> {
    match (vk, shift) {
        (0xBC, false) => Some("，"), // ,
        (0xBC, true) => Some("《"),  // <
        (0xBE, false) => Some("。"), // .
        (0xBE, true) => Some("》"),  // >
        (0xBA, false) => Some("；"), // ;
        (0xBA, true) => Some("："),  // :
        (0xBF, true) => Some("？"),  // ?
        (0x31, true) => Some("！"),  // !
        (0x39, true) => Some("（"),  // (
        (0x30, true) => Some("）"),  // )
        (0xDC, false) => Some("、"), // \
        (0xDB, false) => Some("【"), // [
        (0xDD, false) => Some("】"), // ]
        (0x36, true) => Some("……"),  // ^
        (0xBD, true) => Some("——"),  // _
        (0x34, true) => Some("￥"),  // $
        (0xDE, true) => {
            // " 成对智能双引号
            let s = if *open_dquote { "”" } else { "“" };
            *open_dquote = !*open_dquote;
            Some(s)
        }
        (0xDE, false) => {
            // ' 成对智能单引号
            let s = if *open_squote { "’" } else { "‘" };
            *open_squote = !*open_squote;
            Some(s)
        }
        (0xC0, false) => Some("·"), // `
        (0xC0, true) => Some("～"),  // ~
        _ => None,
    }
}

/// 标准美式键盘标点映射（英文模式与中文半角标点模式共用，与中文标点键位一一对应）
pub fn vk_to_en_punct(vk: u16, shift: bool) -> Option<&'static str> {
    match (vk, shift) {
        (0xC0, false) => Some("`"),
        (0xC0, true) => Some("~"),
        (0xBD, false) => Some("-"),
        (0xBD, true) => Some("_"),
        (0xBB, false) => Some("="),
        (0xBB, true) => Some("+"),
        (0xDB, false) => Some("["),
        (0xDB, true) => Some("{"),
        (0xDD, false) => Some("]"),
        (0xDD, true) => Some("}"),
        (0xDC, false) => Some("\\"),
        (0xDC, true) => Some("|"),
        (0xBA, false) => Some(";"),
        (0xBA, true) => Some(":"),
        (0xDE, false) => Some("'"),
        (0xDE, true) => Some("\""),
        (0xBC, false) => Some(","),
        (0xBC, true) => Some("<"),
        (0xBE, false) => Some("."),
        (0xBE, true) => Some(">"),
        (0xBF, false) => Some("/"),
        (0xBF, true) => Some("?"),
        (0x31, true) => Some("!"),
        (0x39, true) => Some("("),
        (0x30, true) => Some(")"),
        (0x36, true) => Some("^"),
        (0x34, true) => Some("$"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starlight_protocol::is_cn_punct_key;

    #[test]
    fn cn_punct_includes_backtick_and_shift_tilde() {
        let mut dq = false;
        let mut sq = false;
        assert_eq!(vk_to_cn_punct_smart(0xC0, false, &mut dq, &mut sq), Some("·"));
        assert_eq!(vk_to_cn_punct_smart(0xC0, true, &mut dq, &mut sq), Some("～"));
        assert_eq!(vk_to_cn_punct_smart(0xBC, false, &mut dq, &mut sq), Some("，"));
        assert_eq!(vk_to_cn_punct_smart(0xBE, true, &mut dq, &mut sq), Some("》"));
        assert_eq!(vk_to_cn_punct_smart(0xBF, true, &mut dq, &mut sq), Some("？"));
        assert_eq!(vk_to_cn_punct_smart(0x31, true, &mut dq, &mut sq), Some("！"));
        assert_eq!(vk_to_cn_punct_smart(0x34, true, &mut dq, &mut sq), Some("￥"));
        assert_eq!(vk_to_cn_punct_smart(0x41, false, &mut dq, &mut sq), None);
    }

    #[test]
    fn smart_quotes_pair_alternately_and_independently() {
        let mut dq = false;
        let mut sq = false;
        assert_eq!(vk_to_cn_punct_smart(0xDE, true, &mut dq, &mut sq), Some("“"));
        assert_eq!(vk_to_cn_punct_smart(0xDE, true, &mut dq, &mut sq), Some("”"));
        assert_eq!(vk_to_cn_punct_smart(0xDE, true, &mut dq, &mut sq), Some("“"));
        // 双引号状态不影响单引号
        assert_eq!(vk_to_cn_punct_smart(0xDE, false, &mut dq, &mut sq), Some("‘"));
        assert_eq!(vk_to_cn_punct_smart(0xDE, false, &mut dq, &mut sq), Some("’"));
        assert_eq!(vk_to_cn_punct_smart(0xDE, true, &mut dq, &mut sq), Some("”"));
        assert_eq!(vk_to_cn_punct_smart(0xDE, false, &mut dq, &mut sq), Some("‘"));
    }

    #[test]
    fn en_punct_covers_standard_us_layout() {
        let expected: &[(u16, bool, &str)] = &[
            (0xC0, false, "`"),
            (0xC0, true, "~"),
            (0xBD, false, "-"),
            (0xBD, true, "_"),
            (0xBB, false, "="),
            (0xBB, true, "+"),
            (0xDB, false, "["),
            (0xDB, true, "{"),
            (0xDD, false, "]"),
            (0xDD, true, "}"),
            (0xDC, false, "\\"),
            (0xDC, true, "|"),
            (0xBA, false, ";"),
            (0xBA, true, ":"),
            (0xDE, false, "'"),
            (0xDE, true, "\""),
            (0xBC, false, ","),
            (0xBC, true, "<"),
            (0xBE, false, "."),
            (0xBE, true, ">"),
            (0xBF, false, "/"),
            (0xBF, true, "?"),
            (0x31, true, "!"),
            (0x39, true, "("),
            (0x30, true, ")"),
            (0x36, true, "^"),
            (0x34, true, "$"),
        ];
        for &(vk, shift, ch) in expected {
            assert_eq!(vk_to_en_punct(vk, shift), Some(ch), "vk={vk:#x} shift={shift}");
        }
        assert_eq!(vk_to_en_punct(b'A' as u16, false), None);
        assert_eq!(vk_to_en_punct(0x20, false), None);
    }

    fn focus_msg(hwnd: u64) -> FocusMsg {
        FocusMsg {
            hwnd,
            has_ctx: true,
            input_scope: 0,
        }
    }

    fn caret_msg(left: i32) -> CaretRectMsg {
        CaretRectMsg {
            left,
            top: 10,
            right: left + 1,
            bottom: 30,
            flags: 0,
        }
    }

    #[test]
    fn touch_active_switching_client_clears_old_state() {
        let mut b = TsfBridge::test_stub();
        assert!(b.on_focus(1, 7, focus_msg(100)));
        assert!(b.on_caret(1, 7, caret_msg(11)));
        assert_eq!(b.caret_rect, Some(caret_msg(11)));
        assert!(!b.touch_active(1, 7));
        assert_eq!(b.comp_owner, Some((1, 7)));
        assert_eq!(b.caret_rect, Some(caret_msg(11)));

        assert!(b.touch_active(2, 9));
        assert_eq!(b.active_client, Some(2));
        assert_eq!(b.active_ctx, 9);
        assert_eq!(b.comp_owner, Some((2, 9)));
        assert_eq!(b.caret_rect, None);
        assert!(!b.touch_active(2, 9));

        assert!(b.touch_active(1, 7));
        assert_eq!(b.comp_owner, Some((1, 7)));
        assert_eq!(b.active_client, Some(1));
        assert_eq!(b.caret_rect, None);
    }

    #[test]
    fn on_focus_and_disconnect_clear_caret_and_owner() {
        let mut b = TsfBridge::test_stub();
        assert!(b.on_focus(1, 3, focus_msg(1)));
        assert!(b.on_caret(1, 3, caret_msg(5)));
        b.touch_active(1, 3);
        assert_eq!(b.caret_rect, Some(caret_msg(5)));

        assert!(b.on_focus(2, 4, focus_msg(2)));
        assert_eq!(b.caret_rect, None);
        assert_eq!(b.comp_owner, None);

        assert!(b.on_caret(2, 4, caret_msg(9)));
        b.touch_active(2, 4);
        assert!(b.on_disconnect(2));
        assert_eq!(b.caret_rect, None);
        assert_eq!(b.comp_owner, None);
        assert_eq!(b.active_client, None);

        // 非活跃、非所有者断开不影响当前状态
        b.touch_active(3, 6);
        b.on_caret(3, 6, caret_msg(12));
        assert!(!b.on_disconnect(99));
        assert_eq!(b.caret_rect, Some(caret_msg(12)));
        assert_eq!(b.comp_owner, Some((3, 6)));
    }

    #[test]
    fn on_caret_duplicate_rect_returns_false_without_dirty() {
        let mut b = TsfBridge::test_stub();
        assert!(b.on_focus(1, 5, focus_msg(1)));
        assert!(b.on_caret(1, 5, caret_msg(7)));
        // 与缓存完全相同的 caret 矩形必须被去重，不触发无意义重绘
        assert!(!b.on_caret(1, 5, caret_msg(7)));
        assert!(!b.on_caret(1, 0, caret_msg(7)));
        assert_eq!(b.caret_rect, Some(caret_msg(7)));
        // 任何字段变化都必须重新触发
        let mut moved = caret_msg(7);
        moved.bottom += 1;
        assert!(b.on_caret(1, 5, moved));
        assert_eq!(b.caret_rect, Some(moved));
    }

    #[test]
    fn on_caret_rejects_stale_client_and_context() {
        let mut b = TsfBridge::test_stub();
        assert!(b.on_focus(1, 5, focus_msg(1)));
        assert!(b.on_caret(1, 5, caret_msg(1)));
        assert!(!b.on_caret(2, 5, caret_msg(2)));
        assert!(!b.on_caret(1, 6, caret_msg(3)));
        assert_eq!(b.caret_rect, Some(caret_msg(1)));
        assert!(b.on_caret(1, 0, caret_msg(4)));
        assert_eq!(b.caret_rect, Some(caret_msg(4)));
    }

    #[test]
    fn matches_owner_rejects_other_client_or_ctx() {
        let mut b = TsfBridge::test_stub();
        assert!(!b.matches_owner(1, 5));
        assert!(b.touch_active(1, 5));
        assert!(b.matches_owner(1, 5));
        assert!(b.matches_owner(1, 0));
        assert!(!b.matches_owner(2, 5));
        assert!(!b.matches_owner(1, 6));
        let mut code = String::from("ni");
        if b.matches_owner(2, 5) {
            code.clear();
        }
        assert_eq!(code, "ni");
    }

    #[test]
    fn cn_and_en_punct_keymaps_align_one_to_one() {
        let mut keys = Vec::new();
        for vk in 0x20u16..=0xFF {
            for shift in [false, true] {
                if is_cn_punct_key(vk, shift) {
                    keys.push((vk, shift));
                }
            }
        }
        assert!(keys.len() >= 20);
        for (vk, shift) in keys {
            let mut dq = false;
            let mut sq = false;
            let cn = vk_to_cn_punct_smart(vk, shift, &mut dq, &mut sq);
            let en = vk_to_en_punct(vk, shift);
            assert!(cn.is_some(), "cn missing vk={vk:#x} shift={shift}");
            assert!(en.is_some(), "en missing vk={vk:#x} shift={shift}");
            assert_ne!(cn, en, "vk={vk:#x} shift={shift} should differ");
        }
        // 中文全角键位覆盖的所有键，英文映射必须存在（含低高位引号键 ` 与 ~）
        assert_eq!(vk_to_en_punct(0xC0, false), Some("`"));
        assert_eq!(vk_to_en_punct(0xC0, true), Some("~"));
        assert_eq!(vk_to_en_punct(0xDE, true), Some("\""));
    }
}
