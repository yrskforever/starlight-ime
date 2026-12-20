//! Starlight IME 极薄 TSF Text Input Processor（STA UI 线程运行）
//!
//! 职责严格限定在系统边界：
//! - 维护当前焦点 ITfContext、ctx_id 代际与活跃 ITfComposition；
//! - 创建本线程隐藏 HWND_MESSAGE 窗口，接收来自后台读线程的异步推送并安全调起 ITfEditSession；
//! - 精确过滤键盘事件（绝不吞 Ctrl/Alt/Win/空码导航键），支持 Shift 轻按切中英并同步系统托盘指示；
//! - 执行 Server 返回或主动推送的 6 大原语（KeyEvent / CaretRect / SetComposition / CommitText / ReadSurroundingText / ReplaceSelection）。

use std::cell::{Cell, Ref, RefCell, RefMut};
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use starlight_protocol::{
    decode_commit_push, decode_key_resp, decode_read_surrounding_req, decode_replace_selection_req,
    decode_set_composition_push, decode_sync_mode, encode_caret_rect, encode_clear_session,
    encode_focus, encode_key_req, encode_op_result, encode_read_surrounding_resp, is_cn_punct_key,
    CaretRectMsg, EditOp, FocusMsg, KeyEventReq, MsgKind, OpStatus, ReadSurroundingResp, MOD_ALT,
    MOD_CAPS, MOD_CTRL, MOD_SHIFT, MOD_WIN, SURROUND_UNSUPPORTED,
};
use windows::core::{implement, w, Interface, Result, GUID, IUnknown, VARIANT};
use windows::Win32::Foundation::{BOOL, E_FAIL, HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_F2, VK_F3, VK_LBUTTON,
    VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MBUTTON, VK_MENU, VK_OEM_PERIOD, VK_RBUTTON,
    VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::TextServices::{
    ITfCompartmentMgr, ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl, ITfContext,
    ITfDocumentMgr, ITfKeyEventSink, ITfKeyEventSink_Impl, ITfKeystrokeMgr, ITfSource,
    ITfTextInputProcessorEx, ITfTextInputProcessorEx_Impl,
    ITfTextInputProcessor_Impl, ITfThreadMgr, ITfThreadMgrEventSink, ITfThreadMgrEventSink_Impl,
    GUID_COMPARTMENT_EMPTYCONTEXT, GUID_COMPARTMENT_KEYBOARD_DISABLED,
    GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION, TF_CONVERSIONMODE_ALPHANUMERIC,
    TF_CONVERSIONMODE_NATIVE, TF_ES_ASYNCDONTCARE, TF_ES_READ, TF_ES_READWRITE, TF_ES_SYNC,
    TF_INVALID_COOKIE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow, GetWindowLongPtrW,
    KillTimer, PostMessageW, RegisterClassExW, SetTimer, SetWindowLongPtrW, GWLP_USERDATA,
    HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_TIMER, WNDCLASSEXW,
};

use crate::diag;
use crate::edit::{
    apply_edit_ops, end_composition_keep_text, probe_tsf_caret_rect, read_surrounding_text,
    replace_selection_checked, resolve_caret_on_ui_thread, ClosureEditSession, TsfCaretProbe,
};
use crate::ipc::{
    IpcClient, PushFrame, WM_APP_IPC_DISCONNECTED, WM_APP_IPC_PUSH, WM_APP_IPC_READY,
};

const MSG_WND_CLASS: windows::core::PCWSTR = w!("StarlightTsfMsgHost");
const TIMER_NOLAYOUT_RETRY: usize = 1;
const WM_APP_CARET_RESULT: u32 = WM_APP + 0x30;
const WM_APP_EDIT_ABORT: u32 = WM_APP + 0x31;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EditAbortNotice {
    ctx_id: u32,
    comp_identity: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PushEditFailure {
    SyncEditFailed,
    RequestFailed,
}

fn classify_push_edit_result(
    executed: bool,
    edit_ok: bool,
    request_ok: bool,
) -> Option<PushEditFailure> {
    if executed {
        if edit_ok {
            None
        } else {
            Some(PushEditFailure::SyncEditFailed)
        }
    } else if request_ok {
        None
    } else {
        Some(PushEditFailure::RequestFailed)
    }
}

fn lock_edit_aborts(
    queue: &Arc<Mutex<VecDeque<EditAbortNotice>>>,
) -> std::sync::MutexGuard<'_, VecDeque<EditAbortNotice>> {
    match queue.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn enqueue_edit_abort(
    queue: &Arc<Mutex<VecDeque<EditAbortNotice>>>,
    msg_hwnd: isize,
    notice: EditAbortNotice,
) {
    lock_edit_aborts(queue).push_back(notice);
    if msg_hwnd != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(msg_hwnd as *mut _),
                WM_APP_EDIT_ABORT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn composition_identity(comp: &ITfComposition) -> usize {
    comp.cast::<IUnknown>()
        .map(|unk| unk.as_raw() as usize)
        .unwrap_or(0)
}

fn slot_composition_identity(slot: &Option<ITfComposition>) -> Option<usize> {
    slot.as_ref().map(composition_identity)
}

fn composition_identity_matches(current: Option<usize>, stale: usize) -> bool {
    match (current, stale) {
        (Some(cur), target) if target != 0 => cur == target,
        (None, 0) => true,
        _ => false,
    }
}

struct CaretQueryResult {
    gen: u64,
    ctx_id: u32,
    probe: TsfCaretProbe,
}

struct CaretEmitState {
    active_gen: u64,
    cur_ctx_id: u32,
    msg_hwnd: isize,
    nolayout_retries: u8,
    last_caret: Option<(u32, CaretRectMsg)>,
    pending: VecDeque<CaretQueryResult>,
}

impl CaretEmitState {
    fn new() -> Self {
        Self {
            active_gen: 0,
            cur_ctx_id: 0,
            msg_hwnd: 0,
            nolayout_retries: 0,
            last_caret: None,
            pending: VecDeque::new(),
        }
    }
}

fn lock_caret_state(state: &Arc<Mutex<CaretEmitState>>) -> std::sync::MutexGuard<'_, CaretEmitState> {
    match state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

struct TipInner {
    dll_hmodule: isize,
    thread_mgr: Option<ITfThreadMgr>,
    client_id: u32,
    tm_sink_cookie: u32,
    key_sink_advised: bool,
    msg_hwnd: HWND,
    ipc: Option<Rc<IpcClient>>,

    focus_ctx: Option<ITfContext>,
    keyboard_focused: bool,
    ctx_id: u32,
    comp_sink: Option<ITfCompositionSink>,
    composition: Rc<RefCell<Option<ITfComposition>>>,
    pending_edit_aborts: Arc<Mutex<VecDeque<EditAbortNotice>>>,
    caret_state: Arc<Mutex<CaretEmitState>>,

    composing: bool,
    ascii_mode: bool,
    en_punct_mode: bool,
    last_key_was_digit: bool,
    space_commit_suppress: bool,
    shift_tap: ShiftTapTracker,
    pending_shift_toggle: Option<PendingShiftToggle>,
}

impl TipInner {
    fn new(dll_hmodule: isize) -> Self {
        Self {
            dll_hmodule,
            thread_mgr: None,
            client_id: 0,
            tm_sink_cookie: TF_INVALID_COOKIE,
            key_sink_advised: false,
            msg_hwnd: HWND::default(),
            ipc: None,
            focus_ctx: None,
            keyboard_focused: false,
            ctx_id: 0,
            comp_sink: None,
            composition: Rc::new(RefCell::new(None)),
            pending_edit_aborts: Arc::new(Mutex::new(VecDeque::new())),
            caret_state: Arc::new(Mutex::new(CaretEmitState::new())),
            composing: false,
            ascii_mode: false,
            en_punct_mode: false,
            last_key_was_digit: false,
            space_commit_suppress: false,
            shift_tap: ShiftTapTracker::new(),
            pending_shift_toggle: None,
        }
    }
}

#[implement(
    ITfTextInputProcessorEx,
    ITfThreadMgrEventSink,
    ITfKeyEventSink,
    ITfCompositionSink
)]
pub struct StarlightTip {
    inner: RefCell<TipInner>,
}

impl StarlightTip {
    pub fn new(dll_hmodule: isize) -> Self {
        Self {
            inner: RefCell::new(TipInner::new(dll_hmodule)),
        }
    }
}

fn is_down(vk: u16) -> bool {
    unsafe { (GetKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn current_mods() -> u8 {
    let mut m = 0u8;
    if is_down(VK_SHIFT.0) || is_down(VK_LSHIFT.0) || is_down(VK_RSHIFT.0) {
        m |= MOD_SHIFT;
    }
    if is_down(VK_CONTROL.0) || is_down(VK_LCONTROL.0) || is_down(VK_RCONTROL.0) {
        m |= MOD_CTRL;
    }
    if is_down(VK_MENU.0) || is_down(VK_LMENU.0) || is_down(VK_RMENU.0) {
        m |= MOD_ALT;
    }
    if is_down(VK_LWIN.0) || is_down(VK_RWIN.0) {
        m |= MOD_WIN;
    }
    if unsafe { (GetKeyState(VK_CAPITAL.0 as i32) & 0x0001) != 0 } {
        m |= MOD_CAPS;
    }
    m
}

fn is_shift_vk(vk: u16) -> bool {
    vk == VK_SHIFT.0 || vk == VK_LSHIFT.0 || vk == VK_RSHIFT.0
}

fn is_modifier_vk(vk: u16) -> bool {
    is_shift_vk(vk)
        || vk == VK_CONTROL.0
        || vk == VK_LCONTROL.0
        || vk == VK_RCONTROL.0
        || vk == VK_MENU.0
        || vk == VK_LMENU.0
        || vk == VK_RMENU.0
        || vk == VK_LWIN.0
        || vk == VK_RWIN.0
        || vk == VK_CAPITAL.0
}

fn is_plain_digit_vk(vk: u16, mods: u8) -> bool {
    if (mods & (MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_WIN)) != 0 {
        return false;
    }
    (0x30..=0x39).contains(&vk) || (0x60..=0x69).contains(&vk)
}

fn is_ctrl_period(vk: u16, mods: u8) -> bool {
    vk == VK_OEM_PERIOD.0
        && (mods & MOD_CTRL) != 0
        && (mods & (MOD_ALT | MOD_SHIFT | MOD_WIN)) == 0
}

/// Shift 轻按切中英判定最大时长（毫秒）
const SHIFT_TAP_MAX_MS: u64 = 450;

/// 冷启动等待 IPC 就绪后补发 Shift 切换的最长允许延迟（毫秒）
const PENDING_SHIFT_TOGGLE_MAX_MS: u64 = 600;

/// IME 合成虚拟键：不视为污染 Shift 轻按的“其它按键”
const VK_PROCESSKEY_VK: u16 = 0xE5;
const VK_PACKET_VK: u16 = 0xE7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftSide {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftUpOutcome {
    Triggered { duration_ms: u64 },
    Ignored(&'static str),
}

/// 从 (vk, lparam) 提取左右 Shift
fn shift_side_from(vk: u16, lparam: LPARAM) -> ShiftSide {
    let scan = ((lparam.0 >> 16) & 0xFF) as u16;
    if vk == VK_RSHIFT.0 || scan == 0x36 {
        ShiftSide::Right
    } else {
        ShiftSide::Left
    }
}

fn is_ime_synthetic_vk(vk: u16) -> bool {
    vk == VK_PROCESSKEY_VK || vk == VK_PACKET_VK
}

/// 收到该虚拟键时是否需要使进行中的 Shift 轻按失效（豁免 IME 合成键）
fn should_invalidate_shift_tap_for_vk(vk: u16) -> bool {
    !is_ime_synthetic_vk(vk)
}

/// 诊断日志中的按键描述：仅记录 Shift/修饰键/IME 合成键的 vk，绝不记录普通字符键
fn diag_key_detail(vk: u16, mods: u8) -> String {
    if is_shift_vk(vk) || is_modifier_vk(vk) || is_ime_synthetic_vk(vk) {
        format!("vk={vk:#x} mods={mods:#x}")
    } else {
        format!("vk=<non_modifier> mods={mods:#x}")
    }
}

/// 纯 Rust 可单测的 Shift 轻按状态机：
/// - 分别维护左右 Shift 的物理按下状态，左右同时按下进入 overlap_locked，
///   必须等到双键全部松开后才解除；
/// - 无有效按下记录时收到 repeat == true 直接忽略，绝不开启轻按候选；
/// - 宿主漏报上一次抬起时（同侧超过 SHIFT_TAP_MAX_MS 的全新非 repeat 按下且无交叠），
///   视为新一轮物理按下，重置旧脏态并开启新 press_gen；
/// - 同一次物理按下内，OnTestKeyDown 与 OnKeyDown 通过 last_down_cb_gen 去重；
/// - 同一次物理抬起内，OnTestKeyUp 与 OnKeyUp 通过 up_consumed_gen == press_gen 只触发一次；
/// - Shift 按住期间若出现任意非 Shift 键或鼠标按键按下：立即失效；
/// - 仅无污染且短于 SHIFT_TAP_MAX_MS 的干净轻按才返回 Triggered。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShiftTapTracker {
    left_down: bool,
    right_down: bool,
    overlap_locked: bool,
    candidate_side: Option<ShiftSide>,
    down_at_ms: Option<u64>,
    invalidated: bool,
    press_gen: u64,
    last_down_cb_gen: Option<u64>,
    up_consumed_gen: u64,
}

impl ShiftTapTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active_side(&self) -> Option<ShiftSide> {
        self.candidate_side
    }

    fn is_side_down(&self, side: ShiftSide) -> bool {
        match side {
            ShiftSide::Left => self.left_down,
            ShiftSide::Right => self.right_down,
        }
    }

    fn set_side_down(&mut self, side: ShiftSide, down: bool) {
        match side {
            ShiftSide::Left => self.left_down = down,
            ShiftSide::Right => self.right_down = down,
        }
    }

    fn other_side(side: ShiftSide) -> ShiftSide {
        match side {
            ShiftSide::Left => ShiftSide::Right,
            ShiftSide::Right => ShiftSide::Left,
        }
    }

    fn clear_candidate(&mut self) {
        self.candidate_side = None;
        self.down_at_ms = None;
        self.invalidated = false;
        self.last_down_cb_gen = None;
    }

    pub fn on_shift_down(
        &mut self,
        now_ms: u64,
        side: ShiftSide,
        _scan: u16,
        repeat: bool,
        other_mods: u8,
        mouse_buttons: u8,
        physical_left_down: bool,
        physical_right_down: bool,
    ) {
        let other = Self::other_side(side);
        let other_physically_down = match other {
            ShiftSide::Left => physical_left_down,
            ShiftSide::Right => physical_right_down,
        };
        // 对侧物理键已松开但宿主漏报抬起：自动清理陈旧 down 标志与交叠锁
        if !other_physically_down && self.is_side_down(other) {
            self.set_side_down(other, false);
            if !self.left_down && !self.right_down {
                self.overlap_locked = false;
            }
        }

        if repeat {
            // 路径 1：无有效按下记录时收到 repeat == true → 直接忽略，绝不开启候选
            if self.candidate_side.is_none() || self.down_at_ms.is_none() {
                return;
            }
            if self.candidate_side == Some(side) {
                // 同一次物理按下的自动重复：保持原候选与起始时间，仅累计污染
                if other_mods != 0 || mouse_buttons != 0 {
                    self.invalidated = true;
                }
                return;
            }
            // 另一侧在候选存在期间 repeat：该侧无已记录的物理按下，绝不置位 down
            self.overlap_locked = true;
            self.invalidated = true;
            return;
        }

        let other_down = self.is_side_down(other);
        if self.candidate_side == Some(side)
            && self.last_down_cb_gen == Some(self.press_gen)
            && self.press_gen != 0
        {
            if let Some(prev_down) = self.down_at_ms {
                // 路径 2：宿主漏报上一次抬起 → 视为新一轮物理按下
                if now_ms.saturating_sub(prev_down) >= SHIFT_TAP_MAX_MS && !other_down {
                    self.clear_candidate();
                    self.set_side_down(side, false);
                    if !self.left_down && !self.right_down {
                        self.overlap_locked = false;
                    }
                } else {
                    // 同一次物理按下内 OnTestKeyDown + OnKeyDown 的重复回调：忽略
                    if other_mods != 0 || mouse_buttons != 0 {
                        self.invalidated = true;
                    }
                    return;
                }
            }
        }

        // 记录物理按下状态，并维护交叠锁存
        self.set_side_down(side, true);
        if self.left_down && self.right_down {
            self.overlap_locked = true;
        }

        if let Some(active) = self.candidate_side {
            // 另一侧按住交叠或出现其它修饰键/鼠标：保持原候选但立即失效
            if active != side || self.overlap_locked || other_mods != 0 || mouse_buttons != 0 {
                self.invalidated = true;
            }
            return;
        }

        // 开启新候选
        self.press_gen = self.press_gen.wrapping_add(1);
        self.candidate_side = Some(side);
        self.down_at_ms = Some(now_ms);
        self.invalidated = self.overlap_locked || other_mods != 0 || mouse_buttons != 0;
        self.last_down_cb_gen = Some(self.press_gen);
    }

    /// Shift 按住期间出现非 Shift 按键
    pub fn on_other_key_down(&mut self) {
        if self.candidate_side.is_some() {
            self.invalidated = true;
        }
    }

    /// 仅依据鼠标三键当前物理按下状态（高位 0x8000）判定污染
    pub fn on_mouse_state(&mut self, mouse_buttons: u8) {
        if self.candidate_side.is_some() && mouse_buttons != 0 {
            self.invalidated = true;
        }
    }

    /// Shift 抬起：返回精确结果与失效原因
    pub fn on_shift_up(
        &mut self,
        now_ms: u64,
        side: ShiftSide,
        mouse_buttons: u8,
    ) -> ShiftUpOutcome {
        let was_down = self.is_side_down(side);
        self.set_side_down(side, false);
        if !self.left_down && !self.right_down {
            self.overlap_locked = false;
        }

        // 同一次物理抬起内 OnTestKeyUp + OnKeyUp 的第二次回调：绝不双切
        if !was_down
            && self.press_gen != 0
            && self.up_consumed_gen == self.press_gen
        {
            return ShiftUpOutcome::Ignored("already_consumed");
        }

        let Some(active) = self.candidate_side else {
            return ShiftUpOutcome::Ignored("no_down");
        };
        if active != side {
            // 抬起的是另一侧（未成为候选/交叠中的另一侧）：不消费当前候选
            return ShiftUpOutcome::Ignored("side_mismatch");
        }

        let down_at_ms = self.down_at_ms.unwrap_or(now_ms);
        let was_invalidated = self.invalidated || self.overlap_locked;
        self.clear_candidate();
        self.up_consumed_gen = self.press_gen;

        if was_invalidated {
            return ShiftUpOutcome::Ignored("invalidated");
        }
        if mouse_buttons != 0 {
            return ShiftUpOutcome::Ignored("mouse_down");
        }
        let duration_ms = now_ms.saturating_sub(down_at_ms);
        if duration_ms >= SHIFT_TAP_MAX_MS {
            return ShiftUpOutcome::Ignored("long_press");
        }
        ShiftUpOutcome::Triggered { duration_ms }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

/// 绑定原始焦点（ctx_id + 前台窗口）与奇偶计数的冷启动待发 Shift 切换
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingShiftToggle {
    ctx_id: u32,
    fg_hwnd: u64,
    count: u8,
    last_ms: u64,
}

/// 冷启动 pending Shift 切换是否仍在有效时间窗内（< 600ms）
fn pending_shift_toggle_is_fresh(now_ms: u64, queued_ms: u64) -> bool {
    now_ms.saturating_sub(queued_ms) < PENDING_SHIFT_TOGGLE_MAX_MS
}

/// 记录一次尚未 Ready 的 Shift 轻按：同焦点且未过期则累加计数，否则新建
fn pending_shift_toggle_record(
    pending: &mut Option<PendingShiftToggle>,
    ctx_id: u32,
    fg_hwnd: u64,
    now_ms: u64,
) {
    if let Some(p) = pending.as_mut() {
        if p.ctx_id == ctx_id
            && p.fg_hwnd == fg_hwnd
            && pending_shift_toggle_is_fresh(now_ms, p.last_ms)
        {
            p.count = p.count.saturating_add(1);
            p.last_ms = now_ms;
            return;
        }
    }
    *pending = Some(PendingShiftToggle {
        ctx_id,
        fg_hwnd,
        count: 1,
        last_ms: now_ms,
    });
}

/// Ready 时校验 pending 是否仍绑定当前焦点且未过期，并按奇偶决定是否补发
fn pending_shift_toggle_should_fire(
    p: &PendingShiftToggle,
    has_ctx: bool,
    cur_ctx_id: u32,
    cur_fg_hwnd: u64,
    now_ms: u64,
) -> bool {
    has_ctx
        && p.ctx_id == cur_ctx_id
        && p.fg_hwnd == cur_fg_hwnd
        && pending_shift_toggle_is_fresh(now_ms, p.last_ms)
        && p.count % 2 == 1
}

/// Ready 刚就绪但 WM_APP_IPC_READY 尚未调度时，将 pending 计数并入当前同步轻按
fn pending_shift_toggle_merge_count(
    pending: Option<PendingShiftToggle>,
    has_ctx: bool,
    cur_ctx_id: u32,
    cur_fg_hwnd: u64,
    now_ms: u64,
) -> u8 {
    match pending {
        Some(p)
            if has_ctx
                && p.ctx_id == cur_ctx_id
                && p.fg_hwnd == cur_fg_hwnd
                && pending_shift_toggle_is_fresh(now_ms, p.last_ms) =>
        {
            p.count.saturating_add(1)
        }
        _ => 1,
    }
}

fn monotonic_ms() -> u64 {
    use std::sync::OnceLock;
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// 读取当前鼠标三键物理按下状态位图（bit0 左键 / bit1 右键 / bit2 中键）。
/// 仅使用 GetAsyncKeyState 高位 0x8000，绝不使用不可靠的低位 0x0001 “自上次查询后点击过”。
fn mouse_buttons_down() -> u8 {
    let mut down = 0u8;
    for (vk, bit) in [
        (VK_LBUTTON.0, 0x01u8),
        (VK_RBUTTON.0, 0x02u8),
        (VK_MBUTTON.0, 0x04u8),
    ] {
        let state = unsafe { GetAsyncKeyState(vk as i32) as u16 };
        if (state & 0x8000) != 0 {
            down |= bit;
        }
    }
    down
}

#[derive(Clone, Copy, Debug)]
struct EatKeyState {
    connected: bool,
    composing: bool,
    ascii_mode: bool,
    en_punct_mode: bool,
    last_key_was_digit: bool,
}

/// 纯 Rust 可单测的按键吞吃判定核心（与 Win32/COM 解耦）
fn should_eat_key_core(vk: u16, mods: u8, st: EatKeyState) -> bool {
    // Shift 单击切中英：Shift 本身永远不吃（保证 Shift+点击选择有效）
    if is_shift_vk(vk) {
        return false;
    }
    if !st.connected {
        return false;
    }
    // 绝不抢 Ctrl+Space / Ctrl+C/V/Z / Alt+Q / Alt+C 等 IDE/系统快捷键！
    // 仅放行 Ctrl+.（切中英文标点）与组字态下的 Ctrl+Delete（删错学词）
    if (mods & MOD_WIN) != 0 {
        return false;
    }
    if (mods & MOD_CTRL) != 0 {
        if is_ctrl_period(vk, mods) {
            // 英文模式下直接放行给 IDE 快捷修复
            return !st.ascii_mode;
        }
        if st.composing && vk == VK_DELETE.0 && (mods & (MOD_ALT | MOD_SHIFT)) == 0 {
            return true;
        }
        return false;
    }
    if (mods & MOD_ALT) != 0 {
        return false;
    }
    if vk == VK_F2.0 || vk == VK_F3.0 {
        return st.composing;
    }

    if (st.ascii_mode || (mods & MOD_CAPS) != 0) && !st.composing {
        return false;
    }

    if st.composing {
        // 组字态：吞掉非修饰组合键
        return true;
    }

    // 空码态中文模式：吃掉小写字母 A-Z 以及常见中文标点键
    let shift = (mods & MOD_SHIFT) != 0;
    let is_alpha = (b'A' as u16..=b'Z' as u16).contains(&vk) && !shift;
    if is_alpha {
        return true;
    }
    if st.en_punct_mode {
        return false;
    }
    // 紧跟数字后的 `. , :` 保持半角（输入 3.14 / 1,000 / 12:30 不变全角）
    if st.last_key_was_digit
        && matches!((vk, shift), (0xBE, false) | (0xBC, false) | (0xBA, true))
    {
        return false;
    }
    is_cn_punct_key(vk, shift)
}

/// P2-04：组字确认上屏后，吃掉长按 Space 的自动重复，避免向宿主多插空格。
/// 返回 true 表示本次按键应被直接吞掉。
fn space_suppress_on_keydown(vk: u16, repeat: bool, suppress: &mut bool) -> bool {
    if vk == VK_SPACE.0 {
        repeat && *suppress
    } else {
        *suppress = false;
        false
    }
}

fn space_suppress_on_commit(
    suppress: &mut bool,
    was_composing: bool,
    vk: u16,
    resp_composing: bool,
    resp_eaten: bool,
) {
    if was_composing && vk == VK_SPACE.0 && !resp_composing && resp_eaten {
        *suppress = true;
    }
}

fn space_suppress_on_keyup(vk: u16, suppress: &mut bool) {
    if vk == VK_SPACE.0 {
        *suppress = false;
    }
}

fn space_suppress_reset(suppress: &mut bool) {
    *suppress = false;
}

/// P0-2：请求超时/编辑失败放弃组字时重置会话状态，并分离旧组合槽位，
/// 防止下一次 `ensure_composition` 复用旧 `ITfComposition` 覆盖已有文本。
/// 返回分离出来的旧槽位（其中仍可能持有待安全结束的旧组合句柄）。
fn reset_after_composition_abort(
    composing: &mut bool,
    space_commit_suppress: &mut bool,
    last_key_was_digit: &mut bool,
    comp_slot: &mut Rc<RefCell<Option<ITfComposition>>>,
) -> Rc<RefCell<Option<ITfComposition>>> {
    *composing = false;
    *space_commit_suppress = false;
    *last_key_was_digit = false;
    std::mem::replace(comp_slot, Rc::new(RefCell::new(None)))
}

fn context_is_disabled(ctx: &ITfContext) -> bool {
    let Ok(mgr) = ctx.cast::<ITfCompartmentMgr>() else {
        return false;
    };
    for guid in [GUID_COMPARTMENT_KEYBOARD_DISABLED, GUID_COMPARTMENT_EMPTYCONTEXT] {
        if let Ok(comp) = unsafe { mgr.GetCompartment(&guid) } {
            if let Ok(val) = unsafe { comp.GetValue() } {
                if i32::try_from(&val).unwrap_or(0) != 0 {
                    return true;
                }
            }
        }
    }
    false
}

fn sync_conversion_compartment(tm: Option<&ITfThreadMgr>, tid: u32, ascii_mode: bool) {
    let Some(tm) = tm else {
        return;
    };
    let Ok(mgr) = tm.cast::<ITfCompartmentMgr>() else {
        return;
    };
    if let Ok(comp) = unsafe { mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION) } {
        let mode = if ascii_mode {
            TF_CONVERSIONMODE_ALPHANUMERIC
        } else {
            TF_CONVERSIONMODE_NATIVE
        };
        let v = VARIANT::from(mode as i32);
        unsafe {
            let _ = comp.SetValue(tid, &v);
        }
    }
}

fn ensure_msg_window(hmodule: isize, tip_ptr: *const StarlightTip_Impl) -> HWND {
    unsafe {
        let hinst = HMODULE(hmodule as *mut _);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(msg_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: MSG_WND_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            MSG_WND_CLASS,
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        if !hwnd.0.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, tip_ptr as isize);
        }
        hwnd
    }
}

unsafe extern "system" fn msg_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const StarlightTip_Impl;
    if !ptr.is_null() {
        let tip = &*ptr;
        match msg {
            WM_APP_IPC_PUSH => {
                let _ = catch_unwind(AssertUnwindSafe(|| tip.handle_ipc_pushes()));
                return LRESULT(0);
            }
            WM_APP_IPC_DISCONNECTED => {
                let _ = catch_unwind(AssertUnwindSafe(|| tip.handle_ipc_disconnected()));
                return LRESULT(0);
            }
            WM_APP_IPC_READY => {
                let _ = catch_unwind(AssertUnwindSafe(|| tip.handle_ipc_ready()));
                return LRESULT(0);
            }
            WM_APP_CARET_RESULT => {
                let _ = catch_unwind(AssertUnwindSafe(|| tip.handle_caret_result()));
                return LRESULT(0);
            }
            WM_APP_EDIT_ABORT => {
                let _ = catch_unwind(AssertUnwindSafe(|| tip.handle_edit_abort_notices()));
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_NOLAYOUT_RETRY => {
                let _ = KillTimer(hwnd, TIMER_NOLAYOUT_RETRY);
                let _ = catch_unwind(AssertUnwindSafe(|| tip.request_async_caret_update()));
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

impl StarlightTip_Impl {
    fn borrow_inner(&self) -> Option<Ref<'_, TipInner>> {
        self.inner.try_borrow().ok()
    }

    fn borrow_inner_mut(&self) -> Option<RefMut<'_, TipInner>> {
        self.inner.try_borrow_mut().ok()
    }

    fn ensure_ipc_lazy(&self) {
        let ipc_opt = {
            let Some(mut st) = self.borrow_inner_mut() else {
                return;
            };
            if st.ipc.is_none() && !st.msg_hwnd.0.is_null() {
                st.ipc = IpcClient::new(st.msg_hwnd, st.dll_hmodule).map(Rc::new);
            }
            st.ipc.clone()
        };
        if let Some(ipc) = ipc_opt {
            ipc.nudge_connect();
        }
    }

    fn send_focus_state(&self, has_ctx: bool) {
        let (ipc, ctx_id) = match self.borrow_inner() {
            Some(st) => (st.ipc.clone(), st.ctx_id),
            None => return,
        };
        let Some(ipc) = ipc else {
            return;
        };
        let hwnd = unsafe { GetForegroundWindow().0 as u64 };
        let seq = ipc.next_seq();
        if let Some(frame) = encode_focus(
            seq,
            ctx_id,
            &FocusMsg {
                hwnd,
                has_ctx,
                input_scope: 0,
            },
        ) {
            let _ = ipc.send_notify(&frame);
        }
    }

    fn request_async_caret_update(&self) {
        let (ctx, tid, comp_rc, state_arc, captured_gen, captured_ctx_id) = {
            let Some(st) = self.borrow_inner() else {
                return;
            };
            let Some(c) = st.focus_ctx.clone() else {
                return;
            };
            let (gen, ctx_id) = {
                let cs = lock_caret_state(&st.caret_state);
                (cs.active_gen, cs.cur_ctx_id)
            };
            (
                c,
                st.client_id,
                Rc::clone(&st.composition),
                Arc::clone(&st.caret_state),
                gen,
                ctx_id,
            )
        };
        let ctx_clone = ctx.clone();
        let state_c = Arc::clone(&state_arc);
        let session = ClosureEditSession::new(move |ec| {
            let comp_opt = match comp_rc.try_borrow() {
                Ok(guard) => guard.clone(),
                Err(_) => None,
            };
            let probe = probe_tsf_caret_rect(&ctx_clone, ec, comp_opt.as_ref());
            let hwnd = {
                let mut cs = match state_c.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                cs.pending.push_back(CaretQueryResult {
                    gen: captured_gen,
                    ctx_id: captured_ctx_id,
                    probe,
                });
                cs.msg_hwnd
            };
            if hwnd != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd as *mut _),
                        WM_APP_CARET_RESULT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            Ok(())
        });
        let res = unsafe { ctx.RequestEditSession(tid, &session, TF_ES_ASYNCDONTCARE | TF_ES_READ) };
        if !matches!(&res, Ok(hr) if hr.is_ok()) && diag::is_enabled() {
            diag::log_event(
                "caret_session_request_failed",
                &format!("ctx_id={captured_ctx_id}"),
            );
        }
    }

    fn handle_caret_result(&self) {
        let caret_state = match self.borrow_inner() {
            Some(st) => Arc::clone(&st.caret_state),
            None => return,
        };
        let pending: Vec<CaretQueryResult> = {
            let mut cs = lock_caret_state(&caret_state);
            let active_gen = cs.active_gen;
            let cur_ctx_id = cs.cur_ctx_id;
            cs.pending
                .drain(..)
                .filter(|item| item.gen == active_gen && item.ctx_id == cur_ctx_id)
                .collect()
        };
        for item in pending {
            let resolved = resolve_caret_on_ui_thread(item.probe);
            self.commit_caret_result(
                item.gen,
                item.ctx_id,
                resolved.rc,
                resolved.retry_nolayout,
                resolved.is_window_fallback,
            );
        }
    }

    fn commit_caret_result(
        &self,
        gen: u64,
        ctx_id: u32,
        mut rc: CaretRectMsg,
        retry_nolayout: bool,
        is_window_fallback: bool,
    ) {
        let caret_state = match self.borrow_inner() {
            Some(st) => Arc::clone(&st.caret_state),
            None => return,
        };
        let retry_hwnd = {
            let mut cs = lock_caret_state(&caret_state);
            if gen != cs.active_gen || ctx_id != cs.cur_ctx_id {
                return;
            }
            if retry_nolayout {
                if let Some((prev_ctx_id, prev_rc)) = cs.last_caret {
                    if prev_ctx_id == ctx_id {
                        rc = prev_rc;
                    }
                }
                if cs.msg_hwnd != 0 && cs.nolayout_retries < 3 {
                    cs.nolayout_retries += 1;
                    Some(cs.msg_hwnd)
                } else {
                    None
                }
            } else {
                cs.nolayout_retries = 0;
                // 仅真实坐标（L1~L4）写入 last_caret，防止 L5 窗口兜底污染缓存
                if !is_window_fallback {
                    cs.last_caret = Some((ctx_id, rc));
                }
                None
            }
        };
        if let Some(hw) = retry_hwnd {
            unsafe {
                let _ = SetTimer(HWND(hw as *mut _), TIMER_NOLAYOUT_RETRY, 20, None);
            }
        }
        let ipc_opt = match self.borrow_inner() {
            Some(st) => st.ipc.clone(),
            None => None,
        };
        if let Some(ipc) = ipc_opt {
            let seq = ipc.next_seq();
            if let Some(frame) = encode_caret_rect(seq, ctx_id, &rc) {
                let _ = ipc.send_notify(&frame);
            }
        }
    }

    fn emit_caret_rect(
        &self,
        ctx_id: u32,
        rc: CaretRectMsg,
        retry_nolayout: bool,
        is_window_fallback: bool,
    ) {
        let caret_state = match self.borrow_inner() {
            Some(st) => Arc::clone(&st.caret_state),
            None => return,
        };
        let gen = {
            let cs = lock_caret_state(&caret_state);
            if cs.cur_ctx_id != ctx_id {
                return;
            }
            cs.active_gen
        };
        self.commit_caret_result(gen, ctx_id, rc, retry_nolayout, is_window_fallback);
    }

    fn send_clear_session(&self) {
        let (ipc, ctx_id) = match self.borrow_inner() {
            Some(st) => (st.ipc.clone(), st.ctx_id),
            None => return,
        };
        let Some(ipc) = ipc else {
            return;
        };
        let seq = ipc.next_seq();
        if let Some(frame) = encode_clear_session(seq, ctx_id) {
            let _ = ipc.send_notify(&frame);
        }
    }

    fn request_clear_composition_async(
        &self,
        ctx: ITfContext,
        tid: u32,
        sink: ITfCompositionSink,
        slot: Rc<RefCell<Option<ITfComposition>>>,
    ) {
        let ctx_c = ctx.clone();
        let ops = vec![EditOp::ClearComposition];
        let session = ClosureEditSession::new(move |ec| {
            let mut guard = match slot.try_borrow_mut() {
                Ok(g) => g,
                Err(_) => return Ok(()),
            };
            apply_edit_ops(&ctx_c, ec, &sink, &mut *guard, &ops)
        });
        let res = unsafe {
            ctx.RequestEditSession(tid, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)
        };
        if !matches!(&res, Ok(hr) if hr.is_ok()) && diag::is_enabled() {
            diag::log_event("clear_composition_session_failed", "");
        }
    }

    /// P0-2：请求超时 / 组合编辑失败后安全收尾：清 composing、space_commit_suppress，
    /// 分离旧组合槽位并通过安全编辑会话结束旧 ITfComposition（保留已显示文本）。
    fn reset_and_finish_stale_composition(&self, ctx: Option<&ITfContext>, reason: &str) {
        let (fallback_ctx, tid, old_slot) = {
            let Some(mut st) = self.borrow_inner_mut() else {
                return;
            };
            let mut composing = st.composing;
            let mut space_suppress = st.space_commit_suppress;
            let mut last_digit = st.last_key_was_digit;
            let old_slot = reset_after_composition_abort(
                &mut composing,
                &mut space_suppress,
                &mut last_digit,
                &mut st.composition,
            );
            st.composing = composing;
            st.space_commit_suppress = space_suppress;
            st.last_key_was_digit = last_digit;
            (st.focus_ctx.clone(), st.client_id, old_slot)
        };
        let has_comp = old_slot.try_borrow().map(|g| g.is_some()).unwrap_or(false);
        if !has_comp {
            return;
        }
        let Some(ctx) = ctx.cloned().or(fallback_ctx) else {
            return;
        };
        let comp_c = Rc::clone(&old_slot);
        let session = ClosureEditSession::new(move |ec| {
            let mut guard = match comp_c.try_borrow_mut() {
                Ok(g) => g,
                Err(_) => return Err(E_FAIL.into()),
            };
            end_composition_keep_text(ec, &mut *guard)
        });
        let sync_res =
            unsafe { ctx.RequestEditSession(tid, &session, TF_ES_SYNC | TF_ES_READWRITE) };
        if matches!(&sync_res, Ok(hr) if hr.is_ok()) {
            return;
        }
        let comp_c2 = Rc::clone(&old_slot);
        let reason_log = reason.to_string();
        let async_session = ClosureEditSession::new(move |ec| {
            let mut guard = match comp_c2.try_borrow_mut() {
                Ok(g) => g,
                Err(_) => return Err(E_FAIL.into()),
            };
            let res = end_composition_keep_text(ec, &mut *guard);
            if res.is_err() && diag::is_enabled() {
                diag::log_event(
                    "stale_composition_async_end_failed",
                    &format!("reason={reason_log}"),
                );
            }
            res
        });
        let async_res = unsafe {
            ctx.RequestEditSession(tid, &async_session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)
        };
        if !matches!(&async_res, Ok(hr) if hr.is_ok()) && diag::is_enabled() {
            diag::log_event(
                "stale_composition_end_failed",
                &format!("reason={reason}"),
            );
        }
    }

    fn handle_edit_abort_notices(&self) {
        let queue = match self.borrow_inner() {
            Some(st) => Arc::clone(&st.pending_edit_aborts),
            None => return,
        };
        let notices: Vec<EditAbortNotice> = lock_edit_aborts(&queue).drain(..).collect();
        for notice in notices {
            self.handle_edit_abort_notice(notice);
        }
    }

    fn handle_edit_abort_notice(&self, notice: EditAbortNotice) {
        let ctx = {
            let Some(st) = self.borrow_inner() else {
                return;
            };
            if st.ctx_id != notice.ctx_id {
                return;
            }
            let current_identity = st
                .composition
                .try_borrow()
                .ok()
                .and_then(|slot| slot_composition_identity(&slot));
            if !composition_identity_matches(current_identity, notice.comp_identity) {
                if diag::is_enabled() {
                    diag::log_event(
                        "edit_abort_ignored_identity_mismatch",
                        &format!(
                            "ctx_id={} stale={:#x} current={:#x}",
                            notice.ctx_id,
                            notice.comp_identity,
                            current_identity.unwrap_or(0)
                        ),
                    );
                }
                return;
            }
            st.focus_ctx.clone()
        };
        self.reset_and_finish_stale_composition(ctx.as_ref(), "async_edit_failed");
        self.send_clear_session();
    }

    fn handle_ipc_disconnected(&self) {
        let (ctx, tid, comp_rc) = {
            let Some(mut st) = self.borrow_inner_mut() else {
                return;
            };
            st.composing = false;
            space_suppress_reset(&mut st.space_commit_suppress);
            (
                st.focus_ctx.clone(),
                st.client_id,
                Rc::clone(&st.composition),
            )
        };
        if let Some(ctx) = ctx {
            let session = ClosureEditSession::new(move |ec| {
                let mut guard = match comp_rc.try_borrow_mut() {
                    Ok(g) => g,
                    Err(_) => return Err(E_FAIL.into()),
                };
                end_composition_keep_text(ec, &mut *guard)
            });
            let res = unsafe {
                ctx.RequestEditSession(tid, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)
            };
            if !matches!(&res, Ok(hr) if hr.is_ok()) && diag::is_enabled() {
                diag::log_event("disconnect_end_composition_failed", "");
            }
        }
    }

    fn handle_ipc_pushes(&self) {
        let pushes: Vec<PushFrame> = match self.borrow_inner() {
            Some(st) => st
                .ipc
                .as_ref()
                .map(|i| i.drain_pushes())
                .unwrap_or_default(),
            None => return,
        };
        for frame in pushes {
            self.dispatch_push(frame);
        }
    }

    fn dispatch_push(&self, frame: PushFrame) {
        let Some(kind) = MsgKind::from_u8(frame.hdr.kind) else {
            return;
        };
        // 全局状态同步（不依赖焦点上下文）：Server 是 (ascii_mode, en_punct_mode) 唯一权威源
        if kind == MsgKind::SyncMode {
            if let Some(msg) = decode_sync_mode(&frame.body) {
                let (tm, tid, ascii_changed) = {
                    let Some(mut st) = self.borrow_inner_mut() else {
                        return;
                    };
                    let ascii_changed = st.ascii_mode != msg.ascii_mode;
                    st.ascii_mode = msg.ascii_mode;
                    st.en_punct_mode = msg.en_punct_mode;
                    (st.thread_mgr.clone(), st.client_id, ascii_changed)
                };
                if ascii_changed {
                    sync_conversion_compartment(tm.as_ref(), tid, msg.ascii_mode);
                }
            }
            return;
        }
        let (cur_ctx_id, ctx_opt, tid, sink_opt, comp_rc) = {
            let Some(st) = self.borrow_inner() else {
                return;
            };
            (
                st.ctx_id,
                st.focus_ctx.clone(),
                st.client_id,
                st.comp_sink.clone(),
                Rc::clone(&st.composition),
            )
        };

        // 校验焦点上下文代际，防切换窗口后写错目标应用！
        if frame.hdr.ctx != 0 && frame.hdr.ctx != cur_ctx_id {
            if let Some(ipc) = self.borrow_inner().and_then(|st| st.ipc.clone()) {
                if let Some(reply) =
                    encode_op_result(kind, frame.hdr.seq, cur_ctx_id, OpStatus::StaleContext)
                {
                    let _ = ipc.send_notify(&reply);
                }
            }
            return;
        }
        let (Some(ctx), Some(sink)) = (ctx_opt, sink_opt) else {
            if let Some(ipc) = self.borrow_inner().and_then(|st| st.ipc.clone()) {
                if let Some(reply) =
                    encode_op_result(kind, frame.hdr.seq, cur_ctx_id, OpStatus::StaleContext)
                {
                    let _ = ipc.send_notify(&reply);
                }
            }
            return;
        };

        match kind {
            MsgKind::SetComposition => {
                let Some(msg) = decode_set_composition_push(&frame.body) else {
                    return;
                };
                if let Some(mut st) = self.borrow_inner_mut() {
                    st.composing = msg.composing;
                }
                let ops = if msg.text.is_empty() {
                    vec![EditOp::ClearComposition]
                } else {
                    vec![EditOp::SetComposition {
                        text: msg.text,
                        caret: msg.caret,
                    }]
                };
                let ctx_c = ctx.clone();
                let (abort_queue, msg_hwnd) = match self.borrow_inner() {
                    Some(st) => (Arc::clone(&st.pending_edit_aborts), st.msg_hwnd.0 as isize),
                    None => (Arc::new(Mutex::new(VecDeque::new())), 0),
                };
                let pre_identity = comp_rc
                    .try_borrow()
                    .ok()
                    .and_then(|slot| slot_composition_identity(&slot))
                    .unwrap_or(0);
                let executed = Rc::new(Cell::new(false));
                let ok_slot = Rc::new(Cell::new(false));
                let executed_c = Rc::clone(&executed);
                let ok_c = Rc::clone(&ok_slot);
                let session = ClosureEditSession::new(move |ec| {
                    executed_c.set(true);
                    let result = match comp_rc.try_borrow_mut() {
                        Ok(mut guard) => {
                            match apply_edit_ops(&ctx_c, ec, &sink, &mut *guard, &ops) {
                                Ok(()) => Ok(()),
                                Err(e) => {
                                    let identity = slot_composition_identity(&guard)
                                        .unwrap_or(pre_identity);
                                    enqueue_edit_abort(
                                        &abort_queue,
                                        msg_hwnd,
                                        EditAbortNotice {
                                            ctx_id: cur_ctx_id,
                                            comp_identity: identity,
                                        },
                                    );
                                    Err(e)
                                }
                            }
                        }
                        Err(_) => {
                            enqueue_edit_abort(
                                &abort_queue,
                                msg_hwnd,
                                EditAbortNotice {
                                    ctx_id: cur_ctx_id,
                                    comp_identity: pre_identity,
                                },
                            );
                            Err(E_FAIL.into())
                        }
                    };
                    ok_c.set(result.is_ok());
                    result
                });
                let res = unsafe {
                    ctx.RequestEditSession(tid, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)
                };
                let request_ok = matches!(&res, Ok(hr) if hr.is_ok());
                if let Some(failure) =
                    classify_push_edit_result(executed.get(), ok_slot.get(), request_ok)
                {
                    let reason = match failure {
                        PushEditFailure::SyncEditFailed => "set_composition_sync_edit_failed",
                        PushEditFailure::RequestFailed => "set_composition_request_failed",
                    };
                    self.reset_and_finish_stale_composition(Some(&ctx), reason);
                    if diag::is_enabled() {
                        diag::log_event("set_composition_session_failed", reason);
                    }
                }
            }
            MsgKind::CommitText => {
                let Some(msg) = decode_commit_push(&frame.body) else {
                    return;
                };
                if let Some(mut st) = self.borrow_inner_mut() {
                    st.composing = false;
                }
                let ops = vec![EditOp::CommitText { text: msg.text }];
                let ctx_c = ctx.clone();
                let ipc_opt = self.borrow_inner().and_then(|st| st.ipc.clone());
                let (abort_queue, msg_hwnd) = match self.borrow_inner() {
                    Some(st) => (Arc::clone(&st.pending_edit_aborts), st.msg_hwnd.0 as isize),
                    None => (Arc::new(Mutex::new(VecDeque::new())), 0),
                };
                let pre_identity = comp_rc
                    .try_borrow()
                    .ok()
                    .and_then(|slot| slot_composition_identity(&slot))
                    .unwrap_or(0);
                let frame_seq = frame.hdr.seq;
                let executed = Rc::new(Cell::new(false));
                let ok_slot = Rc::new(Cell::new(false));
                let executed_c = Rc::clone(&executed);
                let ok_c = Rc::clone(&ok_slot);
                let ipc_c = ipc_opt.clone();
                let session = ClosureEditSession::new(move |ec| {
                    executed_c.set(true);
                    let status = match comp_rc.try_borrow_mut() {
                        Ok(mut guard) => {
                            match apply_edit_ops(&ctx_c, ec, &sink, &mut *guard, &ops) {
                                Ok(()) => OpStatus::Ok,
                                Err(_) => {
                                    let identity = slot_composition_identity(&guard)
                                        .unwrap_or(pre_identity);
                                    enqueue_edit_abort(
                                        &abort_queue,
                                        msg_hwnd,
                                        EditAbortNotice {
                                            ctx_id: cur_ctx_id,
                                            comp_identity: identity,
                                        },
                                    );
                                    OpStatus::Failed
                                }
                            }
                        }
                        Err(_) => {
                            enqueue_edit_abort(
                                &abort_queue,
                                msg_hwnd,
                                EditAbortNotice {
                                    ctx_id: cur_ctx_id,
                                    comp_identity: pre_identity,
                                },
                            );
                            OpStatus::Failed
                        }
                    };
                    ok_c.set(status == OpStatus::Ok);
                    if let Some(ipc) = &ipc_c {
                        if let Some(reply) =
                            encode_op_result(kind, frame_seq, cur_ctx_id, status)
                        {
                            let _ = ipc.send_notify(&reply);
                        }
                    }
                    if status == OpStatus::Ok {
                        Ok(())
                    } else {
                        Err(E_FAIL.into())
                    }
                });
                let res = unsafe {
                    ctx.RequestEditSession(tid, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)
                };
                let request_ok = matches!(&res, Ok(hr) if hr.is_ok());
                if !request_ok && !executed.get() {
                    if let Some(ipc) = &ipc_opt {
                        if let Some(reply) =
                            encode_op_result(kind, frame_seq, cur_ctx_id, OpStatus::Failed)
                        {
                            let _ = ipc.send_notify(&reply);
                        }
                    }
                }
                if let Some(failure) =
                    classify_push_edit_result(executed.get(), ok_slot.get(), request_ok)
                {
                    let reason = match failure {
                        PushEditFailure::SyncEditFailed => "commit_text_sync_edit_failed",
                        PushEditFailure::RequestFailed => "commit_text_request_failed",
                    };
                    self.reset_and_finish_stale_composition(Some(&ctx), reason);
                    if diag::is_enabled() {
                        diag::log_event("commit_text_session_failed", reason);
                    }
                }
            }
            MsgKind::ReadSurroundingText => {
                let Some(req) = decode_read_surrounding_req(&frame.body) else {
                    return;
                };
                let result_slot: Rc<RefCell<Option<ReadSurroundingResp>>> =
                    Rc::new(RefCell::new(None));
                let slot_c = Rc::clone(&result_slot);
                let ctx_c = ctx.clone();
                let executed = Rc::new(Cell::new(false));
                let executed_c = Rc::clone(&executed);
                let session = ClosureEditSession::new(move |ec| {
                    executed_c.set(true);
                    let resp = read_surrounding_text(&ctx_c, ec, req.before_n, req.after_n);
                    if let Ok(mut slot) = slot_c.try_borrow_mut() {
                        *slot = Some(resp);
                    }
                    Ok(())
                });
                let res = unsafe { ctx.RequestEditSession(tid, &session, TF_ES_SYNC | TF_ES_READ) };
                let request_ok = matches!(&res, Ok(hr) if hr.is_ok());
                let resp = if request_ok && executed.get() {
                    result_slot.try_borrow_mut().ok().and_then(|mut s| s.take())
                } else {
                    None
                }
                .unwrap_or(ReadSurroundingResp {
                    status: OpStatus::Unsupported,
                    flags: SURROUND_UNSUPPORTED,
                    before: Vec::new(),
                    selected: Vec::new(),
                    after: Vec::new(),
                });
                let ipc_opt = self.borrow_inner().and_then(|st| st.ipc.clone());
                if let Some(ipc) = &ipc_opt {
                    if let Some(reply) =
                        encode_read_surrounding_resp(frame.hdr.seq, cur_ctx_id, &resp)
                    {
                        let _ = ipc.send_notify(&reply);
                    }
                }
            }
            MsgKind::ReplaceSelection => {
                let Some(req) = decode_replace_selection_req(&frame.body) else {
                    return;
                };
                if let Some(mut st) = self.borrow_inner_mut() {
                    st.composing = false;
                }
                let status_slot = Rc::new(RefCell::new(OpStatus::Failed));
                let slot_c = Rc::clone(&status_slot);
                let ctx_c = ctx.clone();
                let executed = Rc::new(Cell::new(false));
                let executed_c = Rc::clone(&executed);
                let session = ClosureEditSession::new(move |ec| {
                    executed_c.set(true);
                    let s = match comp_rc.try_borrow_mut() {
                        Ok(mut guard) => replace_selection_checked(
                            &ctx_c,
                            ec,
                            &sink,
                            &mut *guard,
                            req.expect_hash,
                            &req.text,
                        ),
                        Err(_) => OpStatus::Failed,
                    };
                    if let Ok(mut slot) = slot_c.try_borrow_mut() {
                        *slot = s;
                    }
                    Ok(())
                });
                let res = unsafe {
                    ctx.RequestEditSession(tid, &session, TF_ES_SYNC | TF_ES_READWRITE)
                };
                let request_ok = matches!(&res, Ok(hr) if hr.is_ok());
                let st = if request_ok && executed.get() {
                    status_slot
                        .try_borrow()
                        .map(|s| *s)
                        .unwrap_or(OpStatus::Failed)
                } else {
                    OpStatus::Failed
                };
                let ipc_opt = self.borrow_inner().and_then(|st| st.ipc.clone());
                if let Some(ipc) = &ipc_opt {
                    if let Some(reply) = encode_op_result(kind, frame.hdr.seq, cur_ctx_id, st) {
                        let _ = ipc.send_notify(&reply);
                    }
                }
            }
            _ => {}
        }
    }

    /// P1-09 & P2-07：统一焦点栈切换，只有上下文真实变化/切空时才分离旧组合串、
    /// 递增 ctx_id、清除过期光标缓存与各类瞬时状态，并同步 Server Focus。
    fn switch_focus_context(&self, new_ctx: Option<ITfContext>, notify_server: bool) {
        let new_has_ctx = new_ctx.is_some();
        let (changed, old_ctx, old_sink, old_slot, old_tid) = {
            let Some(mut st) = self.borrow_inner_mut() else {
                return;
            };
            let same = match (st.focus_ctx.as_ref(), new_ctx.as_ref()) {
                (Some(a), Some(b)) => a.as_raw() == b.as_raw(),
                (None, None) => true,
                _ => false,
            };
            if same {
                (false, None, None, None, 0)
            } else {
                let old_ctx = st.focus_ctx.take();
                let old_slot =
                    std::mem::replace(&mut st.composition, Rc::new(RefCell::new(None)));
                let old_sink = st.comp_sink.clone();
                let old_tid = st.client_id;
                st.focus_ctx = new_ctx;
                st.ctx_id = st.ctx_id.wrapping_add(1).max(1);
                st.composing = false;
                st.last_key_was_digit = false;
                st.shift_tap.reset();
                st.pending_shift_toggle = None;
                space_suppress_reset(&mut st.space_commit_suppress);
                {
                    let mut cs = lock_caret_state(&st.caret_state);
                    cs.active_gen = cs.active_gen.wrapping_add(1);
                    cs.cur_ctx_id = st.ctx_id;
                    cs.msg_hwnd = st.msg_hwnd.0 as isize;
                    cs.nolayout_retries = 0;
                    cs.last_caret = None;
                    cs.pending.clear();
                }
                (true, old_ctx, old_sink, Some(old_slot), old_tid)
            }
        };
        if changed {
            if let Some(slot) = old_slot {
                let has_comp = slot.try_borrow().map(|g| g.is_some()).unwrap_or(false);
                if has_comp {
                    if let (Some(ctx), Some(sink)) = (old_ctx, old_sink) {
                        self.request_clear_composition_async(ctx, old_tid, sink, slot);
                    }
                }
            }
        }
        if new_has_ctx {
            self.ensure_ipc_lazy();
        }
        if notify_server {
            self.send_focus_state(new_has_ctx);
        }
    }

    /// OnTestKeyDown 零 IPC 快速判定：绝不吞 Ctrl/Alt/Win/空码导航键
    fn should_eat_key(&self, ctx: Option<&ITfContext>, vk: u16, mods: u8) -> bool {
        let Some(ctx) = ctx else {
            return false;
        };
        if context_is_disabled(ctx) {
            return false;
        }
        let Some(st) = self.borrow_inner() else {
            return false;
        };
        let connected = st.ipc.as_ref().map(|i| i.is_connected()).unwrap_or(false);
        let state = EatKeyState {
            connected,
            composing: st.composing,
            ascii_mode: st.ascii_mode,
            en_punct_mode: st.en_punct_mode,
            last_key_was_digit: st.last_key_was_digit,
        };
        should_eat_key_core(vk, mods, state)
    }

    fn handle_shift_keydown(&self, vk: u16, lparam: LPARAM, source: &str) {
        // 新窗口首次直接按 Shift 也先拉起 IPC，确保轻按切中英立刻连通 Server 并生效
        self.ensure_ipc_lazy();
        let mods = current_mods();
        let other_mods = mods & (MOD_CTRL | MOD_ALT | MOD_WIN);
        let side = shift_side_from(vk, lparam);
        let scan = ((lparam.0 >> 16) & 0xFF) as u16;
        let repeat = (lparam.0 & (1 << 30)) != 0;
        let mouse = mouse_buttons_down();
        let physical_left_down = is_down(VK_LSHIFT.0);
        let physical_right_down = is_down(VK_RSHIFT.0);
        let now_ms = monotonic_ms();
        let active_before = {
            let Some(mut st) = self.borrow_inner_mut() else {
                return;
            };
            let before = st.shift_tap.active_side();
            st.shift_tap.on_shift_down(
                now_ms,
                side,
                scan,
                repeat,
                other_mods,
                mouse,
                physical_left_down,
                physical_right_down,
            );
            before
        };
        if diag::is_enabled() {
            diag::log_event(
                "shift_keydown",
                &format!(
                    "src={source} side={side:?} scan={scan:#x} repeat={repeat} other_mods={other_mods:#x} mouse={mouse:#x} active_before={active_before:?}"
                ),
            );
        }
    }

    fn handle_shift_tap_keyup(
        &self,
        pic: Option<&ITfContext>,
        vk: u16,
        lparam: LPARAM,
        source: &str,
    ) {
        let now_ms = monotonic_ms();
        let side = shift_side_from(vk, lparam);
        let mouse = mouse_buttons_down();
        let outcome = {
            let Some(mut st) = self.borrow_inner_mut() else {
                return;
            };
            st.shift_tap.on_shift_up(now_ms, side, mouse)
        };
        let duration_ms = match outcome {
            ShiftUpOutcome::Triggered { duration_ms } => duration_ms,
            ShiftUpOutcome::Ignored(reason) => {
                if diag::is_enabled() {
                    diag::log_event(
                        "shift_tap_ignored",
                        &format!("reason={reason} src={source} side={side:?} mouse={mouse:#x}"),
                    );
                }
                return;
            }
        };
        if diag::is_enabled() {
            diag::log_event(
                "shift_tap_triggered",
                &format!("src={source} side={side:?} duration_ms={duration_ms}"),
            );
        }

        self.ensure_ipc_lazy();
        let (ready, connecting, server_build) = match self.borrow_inner() {
            Some(st) => match &st.ipc {
                Some(ipc) => (
                    ipc.is_ready(),
                    ipc.is_connecting_or_handshaking(),
                    ipc.server_build_id(),
                ),
                None => (false, false, 0),
            },
            None => (false, false, 0),
        };
        let cur_fg_hwnd = unsafe { GetForegroundWindow().0 as u64 };
        if !ready {
            let (queued, has_ctx) = {
                let Some(mut st) = self.borrow_inner_mut() else {
                    return;
                };
                let has_ctx = st.focus_ctx.is_some();
                let cur_ctx_id = st.ctx_id;
                if has_ctx {
                    pending_shift_toggle_record(
                        &mut st.pending_shift_toggle,
                        cur_ctx_id,
                        cur_fg_hwnd,
                        now_ms,
                    );
                }
                (st.pending_shift_toggle.is_some(), has_ctx)
            };
            if diag::is_enabled() {
                diag::log_event(
                    "shift_queued_wait_ready",
                    &format!(
                        "src={source} duration_ms={duration_ms} connecting_or_handshaking={connecting} server_build={server_build:#x} has_ctx={has_ctx} queued={queued}"
                    ),
                );
            }
            return;
        }
        let (total_count, had_pending) = {
            let Some(mut st) = self.borrow_inner_mut() else {
                return;
            };
            let has_ctx = st.focus_ctx.is_some();
            let cur_ctx_id = st.ctx_id;
            let pending = st.pending_shift_toggle.take();
            let had = pending.is_some();
            let total = pending_shift_toggle_merge_count(
                pending,
                has_ctx,
                cur_ctx_id,
                cur_fg_hwnd,
                now_ms,
            );
            (total, had)
        };
        if total_count % 2 == 0 {
            if diag::is_enabled() {
                diag::log_event(
                    "shift_tap_cancelled_by_pending",
                    &format!(
                        "src={source} duration_ms={duration_ms} total_count={total_count} had_pending={had_pending}"
                    ),
                );
            }
            return;
        }
        self.send_shift_toggle_ipc(pic, "shift_tap");
    }

    fn send_shift_toggle_ipc(&self, pic: Option<&ITfContext>, reason: &str) {
        // 仅在 IPC 已就绪时执行切模式，且以 Server 返回的 (ascii_mode, en_punct_mode) 为唯一权威源
        let (ctx_id, was_composing, ready, server_build, ipc_opt) = {
            let Some(st) = self.borrow_inner() else {
                return;
            };
            let (ready, build) = st
                .ipc
                .as_ref()
                .map(|i| (i.is_ready(), i.server_build_id()))
                .unwrap_or((false, 0));
            (
                st.ctx_id,
                st.composing,
                ready,
                build,
                st.ipc.clone(),
            )
        };
        if !ready {
            if diag::is_enabled() {
                diag::log_event(
                    "shift_ipc_skipped",
                    &format!("reason={reason} status=not_ready server_build={server_build:#x}"),
                );
            }
            return;
        }
        if diag::is_enabled() {
            diag::log_event(
                "shift_ipc_send",
                &format!(
                    "reason={reason} ctx_id={ctx_id} composing={was_composing} server_build={server_build:#x}"
                ),
            );
        }

        // 空码态轻按切中英：先刷新并上报最新光标坐标，再通知 Server 切模式，确保模式浮标精准出现在当前光标旁
        if !was_composing {
            self.request_async_caret_update();
        }

        let req = KeyEventReq {
            vk: VK_SHIFT.0,
            scan: 0,
            mods: 0,
            down: false,
            repeat: false,
        };
        let resp_raw = ipc_opt.as_ref().and_then(|ipc| {
            let seq = ipc.next_seq();
            let frame = encode_key_req(seq, ctx_id, &req)?;
            ipc.send_request(seq, &frame)
        });
        let Some((_, body)) = resp_raw else {
            if diag::is_enabled() {
                diag::log_event(
                    "shift_ipc_result",
                    &format!("reason={reason} status=no_response"),
                );
            }
            return;
        };
        let Some(resp) = decode_key_resp(&body) else {
            if diag::is_enabled() {
                diag::log_event(
                    "shift_ipc_result",
                    &format!("reason={reason} status=bad_response"),
                );
            }
            return;
        };
        let ops_len = resp.ops.len();
        let resp_ascii_mode = resp.ascii_mode;
        let resp_en_punct_mode = resp.en_punct_mode;
        let resp_composing = resp.composing;
        let resp_eaten = resp.eaten;
        let resp_ops = resp.ops;

        let (tm, tid, ascii_changed, sink_opt, comp_rc) = {
            let Some(mut st) = self.borrow_inner_mut() else {
                return;
            };
            let ascii_changed = st.ascii_mode != resp_ascii_mode;
            st.ascii_mode = resp_ascii_mode;
            st.en_punct_mode = resp_en_punct_mode;
            st.composing = resp_composing;
            st.last_key_was_digit = false;
            (
                st.thread_mgr.clone(),
                st.client_id,
                ascii_changed,
                st.comp_sink.clone(),
                Rc::clone(&st.composition),
            )
        };
        if ascii_changed {
            sync_conversion_compartment(tm.as_ref(), tid, resp_ascii_mode);
        }
        if diag::is_enabled() {
            diag::log_event(
                "shift_ipc_result",
                &format!(
                    "reason={reason} status=ok ascii_mode={resp_ascii_mode} en_punct_mode={resp_en_punct_mode} composing={resp_composing} ascii_changed={ascii_changed} ops={ops_len}"
                ),
            );
        }
        let _ = resp_eaten;

        // 若 Server 返回了上屏/清理操作（组字态切中英），优先同步执行；否则组字态本地平滑收尾
        let mut committed_by_server = false;
        if !resp_ops.is_empty() {
            if let (Some(ctx), Some(sink)) = (pic, sink_opt) {
                let ctx_c = ctx.clone();
                let ops = resp_ops;
                let comp_c = Rc::clone(&comp_rc);
                let edited_ok = Rc::new(Cell::new(false));
                let edited_ok_c = Rc::clone(&edited_ok);
                let session = ClosureEditSession::new(move |ec| {
                    let result = match comp_c.try_borrow_mut() {
                        Ok(mut guard) => apply_edit_ops(&ctx_c, ec, &sink, &mut *guard, &ops),
                        Err(_) => Err(E_FAIL.into()),
                    };
                    edited_ok_c.set(result.is_ok());
                    result
                });
                let res = unsafe {
                    ctx.RequestEditSession(tid, &session, TF_ES_SYNC | TF_ES_READWRITE)
                };
                committed_by_server =
                    matches!(&res, Ok(hr) if hr.is_ok()) && edited_ok.get();
                if !committed_by_server && diag::is_enabled() {
                    diag::log_event("shift_toggle_sync_edit_failed", &format!("reason={reason}"));
                }
            }
        }
        if was_composing && !committed_by_server {
            if let Some(ctx) = pic {
                let comp_c = Rc::clone(&comp_rc);
                let reason_log = reason.to_string();
                let session = ClosureEditSession::new(move |ec| {
                    let mut guard = match comp_c.try_borrow_mut() {
                        Ok(g) => g,
                        Err(_) => return Err(E_FAIL.into()),
                    };
                    let res = end_composition_keep_text(ec, &mut *guard);
                    if res.is_err() && diag::is_enabled() {
                        diag::log_event(
                            "shift_toggle_end_composition_failed",
                            &format!("reason={reason_log}"),
                        );
                    }
                    res
                });
                let res = unsafe {
                    ctx.RequestEditSession(tid, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)
                };
                if !matches!(&res, Ok(hr) if hr.is_ok()) && diag::is_enabled() {
                    diag::log_event(
                        "shift_toggle_end_composition_failed",
                        &format!("reason={reason}"),
                    );
                }
            }
        }
    }

    fn handle_ipc_ready(&self) {
        let now_ms = monotonic_ms();
        // 1) 先消费所有已入队推送，确保初始 SyncModePush 已同步到本地模式
        self.handle_ipc_pushes();
        // 2) 再正式切换连接状态为 READY，消除 Ready 与模式同步的竞态
        let (server_build, confirmed) = {
            let ipc_opt = self.borrow_inner().and_then(|st| st.ipc.clone());
            match ipc_opt {
                Some(ipc) => (ipc.server_build_id(), ipc.confirm_sta_ready()),
                None => (0, false),
            }
        };
        if !confirmed {
            if diag::is_enabled() {
                diag::log_event(
                    "handle_ipc_ready",
                    &format!("server_build={server_build:#x} confirmed=false"),
                );
            }
            return;
        }
        // 3) 仅当当前有焦点上下文且键盘处于焦点态时才重发焦点与光标
        let (has_ctx, keyboard_focused, cur_ctx_id, cur_fg_hwnd, pending) = {
            let Some(mut st) = self.borrow_inner_mut() else {
                return;
            };
            let fg_hwnd = unsafe { GetForegroundWindow().0 as u64 };
            (
                st.focus_ctx.is_some(),
                st.keyboard_focused,
                st.ctx_id,
                fg_hwnd,
                st.pending_shift_toggle.take(),
            )
        };
        let focused = has_ctx && keyboard_focused;
        if diag::is_enabled() {
            diag::log_event(
                "handle_ipc_ready",
                &format!(
                    "has_ctx={has_ctx} keyboard_focused={keyboard_focused} server_build={server_build:#x} confirmed={confirmed} pending_shift={}",
                    pending.is_some()
                ),
            );
        }
        if focused {
            self.send_focus_state(true);
            self.request_async_caret_update();
        }
        // 4) 校验 pending：绑定焦点、新鲜度与奇偶计数
        let Some(p) = pending else {
            return;
        };
        let age_ms = now_ms.saturating_sub(p.last_ms);
        if pending_shift_toggle_should_fire(&p, focused, cur_ctx_id, cur_fg_hwnd, now_ms) {
            if diag::is_enabled() {
                diag::log_event(
                    "pending_shift_consumed",
                    &format!("age_ms={age_ms} count={}", p.count),
                );
            }
            let ctx = self.borrow_inner().and_then(|st| st.focus_ctx.clone());
            self.send_shift_toggle_ipc(ctx.as_ref(), "pending_on_ready");
        } else if diag::is_enabled() {
            diag::log_event(
                "pending_shift_discarded",
                &format!(
                    "age_ms={age_ms} count={} has_ctx={has_ctx} ctx_id={cur_ctx_id} fg_hwnd={cur_fg_hwnd:#x}",
                    p.count
                ),
            );
        }
    }
}

impl ITfTextInputProcessor_Impl for StarlightTip_Impl {
    fn Activate(&self, ptim: Option<&ITfThreadMgr>, tid: u32) -> Result<()> {
        catch_unwind(AssertUnwindSafe(|| self.ActivateEx(ptim, tid, 0)))
            .unwrap_or_else(|_| Err(E_FAIL.into()))
    }

    fn Deactivate(&self) -> Result<()> {
        catch_unwind(AssertUnwindSafe(|| {
            if diag::is_enabled() {
                diag::log_event("Deactivate", "begin");
            }
            let (tm, tid, cookie, key_advised, msg_hwnd, old_ipc, old_ctx, old_sink, old_slot) = {
                let Some(mut st) = self.borrow_inner_mut() else {
                    return Ok(());
                };
                // 先关闭管道并等待读线程退出，再销毁消息窗口（禁止在 DllMain 做）
                let old_ipc = st.ipc.take();
                let old_ctx = st.focus_ctx.take();
                let old_tid = st.client_id;
                let old_sink = st.comp_sink.take();
                let old_slot =
                    std::mem::replace(&mut st.composition, Rc::new(RefCell::new(None)));
                st.keyboard_focused = false;
                st.composing = false;
                st.last_key_was_digit = false;
                st.pending_shift_toggle = None;
                st.shift_tap.reset();
                space_suppress_reset(&mut st.space_commit_suppress);
                let tm = st.thread_mgr.take();
                let cookie = st.tm_sink_cookie;
                st.tm_sink_cookie = TF_INVALID_COOKIE;
                let ka = st.key_sink_advised;
                st.key_sink_advised = false;
                let hw = st.msg_hwnd;
                st.msg_hwnd = HWND::default();
                {
                    let mut cs = lock_caret_state(&st.caret_state);
                    cs.active_gen = cs.active_gen.wrapping_add(1);
                    cs.cur_ctx_id = 0;
                    cs.msg_hwnd = 0;
                    cs.nolayout_retries = 0;
                    cs.last_caret = None;
                    cs.pending.clear();
                }
                (tm, old_tid, cookie, ka, hw, old_ipc, old_ctx, old_sink, old_slot)
            };
            drop(old_ipc);
            if let (Some(ctx), Some(sink)) = (old_ctx, old_sink) {
                let has_comp = old_slot.try_borrow().map(|g| g.is_some()).unwrap_or(false);
                if has_comp {
                    self.request_clear_composition_async(ctx, tid, sink, old_slot);
                }
            }

            if let Some(tm) = tm {
                if key_advised {
                    if let Ok(km) = tm.cast::<ITfKeystrokeMgr>() {
                        unsafe {
                            let _ = km.UnadviseKeyEventSink(tid);
                        }
                    }
                }
                if cookie != TF_INVALID_COOKIE {
                    if let Ok(src) = tm.cast::<ITfSource>() {
                        unsafe {
                            let _ = src.UnadviseSink(cookie);
                        }
                    }
                }
            }
            if !msg_hwnd.0.is_null() {
                unsafe {
                    SetWindowLongPtrW(msg_hwnd, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(msg_hwnd);
                }
            }
            Ok(())
        }))
        .unwrap_or_else(|_| Err(E_FAIL.into()))
    }
}

impl ITfTextInputProcessorEx_Impl for StarlightTip_Impl {
    fn ActivateEx(&self, ptim: Option<&ITfThreadMgr>, tid: u32, _dwflags: u32) -> Result<()> {
        catch_unwind(AssertUnwindSafe(|| {
            if diag::is_enabled() {
                diag::log_event("ActivateEx", &format!("tid={tid}"));
            }
            let Some(tm) = ptim else {
                return Err(E_FAIL.into());
            };
            let dll_hmod = self
                .borrow_inner()
                .map(|st| st.dll_hmodule)
                .unwrap_or(0);
            let msg_hwnd = ensure_msg_window(dll_hmod, self as *const _);

            let (tm_sink, key_sink, comp_sink): (
                ITfThreadMgrEventSink,
                ITfKeyEventSink,
                ITfCompositionSink,
            ) = unsafe { (self.cast()?, self.cast()?, self.cast()?) };

            let mut cookie = TF_INVALID_COOKIE;
            if let Ok(src) = tm.cast::<ITfSource>() {
                cookie = unsafe { src.AdviseSink(&ITfThreadMgrEventSink::IID, &tm_sink)? };
            }
            let mut key_advised = false;
            if let Ok(km) = tm.cast::<ITfKeystrokeMgr>() {
                unsafe {
                    km.AdviseKeyEventSink(tid, &key_sink, BOOL(1))?;
                }
                key_advised = true;
            }

            {
                let Some(mut st) = self.borrow_inner_mut() else {
                    return Err(E_FAIL.into());
                };
                st.thread_mgr = Some(tm.clone());
                st.client_id = tid;
                st.tm_sink_cookie = cookie;
                st.key_sink_advised = key_advised;
                st.msg_hwnd = msg_hwnd;
                st.comp_sink = Some(comp_sink);
                st.ascii_mode = false;
                st.en_punct_mode = false;
                st.composing = false;
                st.last_key_was_digit = false;
                st.shift_tap.reset();
                st.pending_shift_toggle = None;
                space_suppress_reset(&mut st.space_commit_suppress);
                {
                    let mut cs = lock_caret_state(&st.caret_state);
                    cs.active_gen = cs.active_gen.wrapping_add(1);
                    cs.cur_ctx_id = st.ctx_id;
                    cs.msg_hwnd = msg_hwnd.0 as isize;
                    cs.nolayout_retries = 0;
                    cs.last_caret = None;
                    cs.pending.clear();
                }
            }
            sync_conversion_compartment(Some(tm), tid, false);

            // 若激活时已有焦点文档，立刻同步焦点上下文
            if let Ok(doc) = unsafe { tm.GetFocus() } {
                let _ = ITfThreadMgrEventSink_Impl::OnSetFocus(self, Some(&doc), None);
            }
            Ok(())
        }))
        .unwrap_or_else(|_| Err(E_FAIL.into()))
    }
}

impl ITfThreadMgrEventSink_Impl for StarlightTip_Impl {
    fn OnInitDocumentMgr(&self, _pdim: Option<&ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }
    fn OnUninitDocumentMgr(&self, _pdim: Option<&ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnSetFocus(
        &self,
        pdimfocus: Option<&ITfDocumentMgr>,
        _pdimprevfocus: Option<&ITfDocumentMgr>,
    ) -> Result<()> {
        catch_unwind(AssertUnwindSafe(|| {
            let new_ctx = pdimfocus.and_then(|d| unsafe { d.GetTop().ok() });
            let has_ctx = new_ctx.is_some();
            if diag::is_enabled() {
                diag::log_event("OnSetFocus.thread", &format!("has_ctx={has_ctx}"));
            }
            let fg_foreground = unsafe { !GetForegroundWindow().0.is_null() };
            if let Some(mut st) = self.borrow_inner_mut() {
                st.keyboard_focused = has_ctx && fg_foreground;
            }
            self.switch_focus_context(new_ctx, true);
            Ok(())
        }))
        .unwrap_or(Ok(()))
    }

    fn OnPushContext(&self, _pic: Option<&ITfContext>) -> Result<()> {
        catch_unwind(AssertUnwindSafe(|| {
            let tm = self.borrow_inner().and_then(|st| st.thread_mgr.clone());
            let top_ctx = tm
                .as_ref()
                .and_then(|tm| unsafe { tm.GetFocus().ok() })
                .and_then(|doc| unsafe { doc.GetTop().ok() });
            self.switch_focus_context(top_ctx, true);
            Ok(())
        }))
        .unwrap_or(Ok(()))
    }

    fn OnPopContext(&self, _pic: Option<&ITfContext>) -> Result<()> {
        catch_unwind(AssertUnwindSafe(|| {
            let tm = self.borrow_inner().and_then(|st| st.thread_mgr.clone());
            let top_ctx = tm
                .as_ref()
                .and_then(|tm| unsafe { tm.GetFocus().ok() })
                .and_then(|doc| unsafe { doc.GetTop().ok() });
            self.switch_focus_context(top_ctx, true);
            Ok(())
        }))
        .unwrap_or(Ok(()))
    }
}

impl ITfKeyEventSink_Impl for StarlightTip_Impl {
    fn OnSetFocus(&self, fforeground: BOOL) -> Result<()> {
        catch_unwind(AssertUnwindSafe(|| {
            if diag::is_enabled() {
                diag::log_event(
                    "OnSetFocus.key",
                    &format!("foreground={}", fforeground.as_bool()),
                );
            }
            if !fforeground.as_bool() {
                let (old_ctx, old_tid, old_sink, old_slot) = {
                    let Some(mut st) = self.borrow_inner_mut() else {
                        return Ok(());
                    };
                    st.keyboard_focused = false;
                    st.pending_shift_toggle = None;
                    st.shift_tap.reset();
                    space_suppress_reset(&mut st.space_commit_suppress);
                    let old_tid = st.client_id;
                    let old_ctx = st.focus_ctx.clone();
                    let old_sink = st.comp_sink.clone();
                    let old_slot =
                        std::mem::replace(&mut st.composition, Rc::new(RefCell::new(None)));
                    st.composing = false;
                    st.last_key_was_digit = false;
                    (old_ctx, old_tid, old_sink, old_slot)
                };
                if let (Some(ctx), Some(sink)) = (old_ctx, old_sink) {
                    let has_comp = old_slot.try_borrow().map(|g| g.is_some()).unwrap_or(false);
                    if has_comp {
                        self.request_clear_composition_async(ctx, old_tid, sink, old_slot);
                    }
                }
                self.send_focus_state(false);
            } else {
                let focus_ctx = {
                    let Some(mut st) = self.borrow_inner_mut() else {
                        return Ok(());
                    };
                    st.keyboard_focused = true;
                    st.focus_ctx.clone()
                };
                if focus_ctx.is_some() {
                    self.send_focus_state(true);
                }
            }
            Ok(())
        }))
        .unwrap_or(Ok(()))
    }

    fn OnTestKeyDown(&self, pic: Option<&ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        catch_unwind(AssertUnwindSafe(|| {
            let vk = wparam.0 as u16;
            let mods = current_mods();
            if diag::is_enabled() {
                diag::log_event("OnTestKeyDown", &diag_key_detail(vk, mods));
            }
            let repeat = (lparam.0 & (1 << 30)) != 0;
            let suppress_now = match self.borrow_inner_mut() {
                Some(mut st) => space_suppress_on_keydown(vk, repeat, &mut st.space_commit_suppress),
                None => return Ok(BOOL(0)),
            };
            if suppress_now {
                return Ok(BOOL(1));
            }
            if is_shift_vk(vk) {
                self.handle_shift_keydown(vk, lparam, "test_down");
                return Ok(BOOL(0));
            }
            {
                let Some(mut st) = self.borrow_inner_mut() else {
                    return Ok(BOOL(0));
                };
                if should_invalidate_shift_tap_for_vk(vk) {
                    st.shift_tap.on_other_key_down();
                }
                st.shift_tap.on_mouse_state(mouse_buttons_down());
            }
            self.ensure_ipc_lazy();
            let eat = self.should_eat_key(pic, vk, mods);
            if let Some(mut st) = self.borrow_inner_mut() {
                if !eat && !is_modifier_vk(vk) {
                    st.last_key_was_digit = is_plain_digit_vk(vk, mods);
                } else if eat {
                    st.last_key_was_digit = false;
                }
            }
            Ok(BOOL::from(eat))
        }))
        .unwrap_or(Ok(BOOL(0)))
    }

    fn OnTestKeyUp(&self, pic: Option<&ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        catch_unwind(AssertUnwindSafe(|| {
            let vk = wparam.0 as u16;
            if diag::is_enabled() {
                diag::log_event("OnTestKeyUp", &diag_key_detail(vk, current_mods()));
            }
            if vk == VK_SPACE.0 {
                if let Some(mut st) = self.borrow_inner_mut() {
                    space_suppress_on_keyup(vk, &mut st.space_commit_suppress);
                }
            }
            if is_shift_vk(vk) {
                self.handle_shift_tap_keyup(pic, vk, lparam, "test_up");
            }
            Ok(BOOL(0))
        }))
        .unwrap_or(Ok(BOOL(0)))
    }

    fn OnKeyDown(&self, pic: Option<&ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        catch_unwind(AssertUnwindSafe(|| {
            let vk = wparam.0 as u16;
            let mods = current_mods();
            if diag::is_enabled() {
                diag::log_event("OnKeyDown", &diag_key_detail(vk, mods));
            }
            let repeat = (lparam.0 & (1 << 30)) != 0;
            let suppress_now = match self.borrow_inner_mut() {
                Some(mut st) => space_suppress_on_keydown(vk, repeat, &mut st.space_commit_suppress),
                None => return Ok(BOOL(0)),
            };
            if suppress_now {
                return Ok(BOOL(1));
            }
            if is_shift_vk(vk) {
                self.handle_shift_keydown(vk, lparam, "down");
                return Ok(BOOL(0));
            }
            {
                let Some(mut st) = self.borrow_inner_mut() else {
                    return Ok(BOOL(0));
                };
                if should_invalidate_shift_tap_for_vk(vk) {
                    st.shift_tap.on_other_key_down();
                }
                st.shift_tap.on_mouse_state(mouse_buttons_down());
            }
            // Ctrl+. 不在此本地翻转：统一透传给 Server，由 Server 翻转 en_punct_mode 并广播 SyncModePush
            if !self.should_eat_key(pic, vk, mods) {
                return Ok(BOOL(0));
            }
            let Some(ctx) = pic else {
                return Ok(BOOL(0));
            };

            let scan = ((lparam.0 >> 16) & 0xFF) as u16;

            let (req_seq, frame_opt, ctx_id, ipc_opt) = {
                let Some(st) = self.borrow_inner() else {
                    return Ok(BOOL(0));
                };
                let Some(ipc) = st.ipc.clone() else {
                    return Ok(BOOL(0));
                };
                let seq = ipc.next_seq();
                let req = KeyEventReq {
                    vk,
                    scan,
                    mods,
                    down: true,
                    repeat,
                };
                (seq, encode_key_req(seq, st.ctx_id, &req), st.ctx_id, ipc)
            };
            let Some(frame) = frame_opt else {
                return Ok(BOOL(0));
            };

            let resp_raw = ipc_opt.send_request(req_seq, &frame);
            let timed_out = resp_raw.is_none();
            let resp = resp_raw.and_then(|(_, body)| decode_key_resp(&body));
            let Some(resp) = resp else {
                // 超时/断连/坏响应：重置组字状态并安全结束旧 ITfComposition（保留文本），
                // 立刻放行给应用，绝不卡死键盘！
                self.reset_and_finish_stale_composition(
                    Some(ctx),
                    if timed_out {
                        "keydown_timeout"
                    } else {
                        "keydown_bad_response"
                    },
                );
                if ipc_opt.is_ready() {
                    self.send_clear_session();
                }
                return Ok(BOOL(0));
            };
            let resp_ops_non_empty = !resp.ops.is_empty();
            let resp_composing = resp.composing;
            let resp_eaten = resp.eaten;
            let resp_ascii_mode = resp.ascii_mode;
            let resp_en_punct_mode = resp.en_punct_mode;

            let (was_composing, tid, sink_opt, comp_rc, tm_opt) = {
                let Some(mut st) = self.borrow_inner_mut() else {
                    return Ok(BOOL(0));
                };
                let was_composing = st.composing;
                st.composing = resp_composing;
                let ascii_changed = st.ascii_mode != resp_ascii_mode;
                st.ascii_mode = resp_ascii_mode;
                st.en_punct_mode = resp_en_punct_mode;
                (
                    was_composing,
                    st.client_id,
                    st.comp_sink.clone(),
                    Rc::clone(&st.composition),
                    if ascii_changed {
                        st.thread_mgr.clone()
                    } else {
                        None
                    },
                )
            };
            if let Some(tm) = tm_opt {
                sync_conversion_compartment(Some(&tm), tid, resp_ascii_mode);
            }

            let mut edit_failed_for_ops = false;
            if resp_ops_non_empty || resp_composing {
                let caret_slot: Rc<RefCell<Option<TsfCaretProbe>>> =
                    Rc::new(RefCell::new(None));
                let caret_c = Rc::clone(&caret_slot);
                let ops = resp.ops;
                let ctx_c = ctx.clone();
                let need_caret = resp_composing;
                if let Some(sink) = sink_opt {
                    let executed = Rc::new(Cell::new(false));
                    let ok_slot = Rc::new(Cell::new(false));
                    let executed_c = Rc::clone(&executed);
                    let ok_c = Rc::clone(&ok_slot);
                    let session = ClosureEditSession::new(move |ec| {
                        executed_c.set(true);
                        let result = (|| -> Result<()> {
                            let mut comp_guard = match comp_rc.try_borrow_mut() {
                                Ok(g) => g,
                                Err(_) => return Err(E_FAIL.into()),
                            };
                            if !ops.is_empty() {
                                apply_edit_ops(&ctx_c, ec, &sink, &mut *comp_guard, &ops)?;
                            }
                            if need_caret {
                                let probe =
                                    probe_tsf_caret_rect(&ctx_c, ec, (*comp_guard).as_ref());
                                if let Ok(mut slot) = caret_c.try_borrow_mut() {
                                    *slot = Some(probe);
                                }
                            }
                            Ok(())
                        })();
                        ok_c.set(result.is_ok());
                        result
                    });
                    let res = unsafe {
                        ctx.RequestEditSession(tid, &session, TF_ES_SYNC | TF_ES_READWRITE)
                    };
                    let request_ok = matches!(&res, Ok(hr) if hr.is_ok());
                    let edit_ok = request_ok && executed.get() && ok_slot.get();
                    if resp_ops_non_empty && !edit_ok {
                        edit_failed_for_ops = true;
                    }
                    if !edit_ok && diag::is_enabled() {
                        diag::log_event(
                            "keydown_sync_edit_result",
                            &format!(
                                "ok={edit_ok} ops={resp_ops_non_empty} composing={resp_composing}"
                            ),
                        );
                    }
                } else if resp_ops_non_empty {
                    edit_failed_for_ops = true;
                }
                if !edit_failed_for_ops {
                    let taken = caret_slot
                        .try_borrow_mut()
                        .ok()
                        .and_then(|mut slot| slot.take());
                    if let Some(probe) = taken {
                        let resolved = resolve_caret_on_ui_thread(probe);
                        self.emit_caret_rect(
                            ctx_id,
                            resolved.rc,
                            resolved.retry_nolayout,
                            resolved.is_window_fallback,
                        );
                    }
                }
            }

            if edit_failed_for_ops {
                self.reset_and_finish_stale_composition(Some(ctx), "keydown_edit_failed");
                if diag::is_enabled() {
                    diag::log_event(
                        "keydown_edit_failed_pass_through",
                        &format!("ctx_id={ctx_id}"),
                    );
                }
                self.send_clear_session();
                return Ok(BOOL(0));
            }

            if was_composing && vk == VK_SPACE.0 && !resp_composing && resp_eaten {
                if let Some(mut st) = self.borrow_inner_mut() {
                    space_suppress_on_commit(
                        &mut st.space_commit_suppress,
                        was_composing,
                        vk,
                        resp_composing,
                        resp_eaten,
                    );
                }
            }

            // P1-5：Ctrl+. 切换中英文标点时，空码态主动上报最新光标位置，让服务端 Mode Toast 定位到当前光标
            if is_ctrl_period(vk, mods) && resp_eaten && !was_composing && !resp_composing {
                self.request_async_caret_update();
            }

            Ok(BOOL::from(resp_eaten))
        }))
        .unwrap_or(Ok(BOOL(0)))
    }

    fn OnKeyUp(&self, pic: Option<&ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        catch_unwind(AssertUnwindSafe(|| {
            let vk = wparam.0 as u16;
            if diag::is_enabled() {
                diag::log_event("OnKeyUp", &diag_key_detail(vk, current_mods()));
            }
            if vk == VK_SPACE.0 {
                if let Some(mut st) = self.borrow_inner_mut() {
                    space_suppress_on_keyup(vk, &mut st.space_commit_suppress);
                }
            }
            if is_shift_vk(vk) {
                self.handle_shift_tap_keyup(pic, vk, lparam, "keyup");
            }
            Ok(BOOL(0))
        }))
        .unwrap_or(Ok(BOOL(0)))
    }

    fn OnPreservedKey(&self, _pic: Option<&ITfContext>, _rguid: *const GUID) -> Result<BOOL> {
        if diag::is_enabled() {
            diag::log_event("OnPreservedKey", "");
        }
        Ok(BOOL(0))
    }
}

impl ITfCompositionSink_Impl for StarlightTip_Impl {
    fn OnCompositionTerminated(&self, _ecwrite: u32, pcomposition: Option<&ITfComposition>) -> Result<()> {
        catch_unwind(AssertUnwindSafe(|| {
            let incoming_identity = pcomposition.map(composition_identity).unwrap_or(0);
            let matched = {
                let Some(mut st) = self.borrow_inner_mut() else {
                    return Ok(());
                };
                let current_identity = st
                    .composition
                    .try_borrow()
                    .ok()
                    .and_then(|slot| slot_composition_identity(&slot));
                if !composition_identity_matches(current_identity, incoming_identity) {
                    if diag::is_enabled() {
                        diag::log_event(
                            "composition_terminated_ignored_identity_mismatch",
                            &format!(
                                "incoming={incoming_identity:#x} current={:#x}",
                                current_identity.unwrap_or(0)
                            ),
                        );
                    }
                    false
                } else {
                    if let Ok(mut slot) = st.composition.try_borrow_mut() {
                        *slot = None;
                    }
                    st.composing = false;
                    st.last_key_was_digit = false;
                    true
                }
            };
            if matched {
                // 通知 Server 清空未上屏拼音并隐藏悬浮候选窗（防僵尸候选窗）
                self.send_clear_session();
            }
            Ok(())
        }))
        .unwrap_or(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use starlight_protocol::MOD_SHIFT;

    fn state() -> EatKeyState {
        EatKeyState {
            connected: true,
            composing: false,
            ascii_mode: false,
            en_punct_mode: false,
            last_key_was_digit: false,
        }
    }

    #[test]
    fn space_commit_suppress_eats_repeat_and_resets() {
        let mut suppress = false;
        // 组字态按 Space 成功上屏并结束组字后置位
        space_suppress_on_commit(&mut suppress, true, VK_SPACE.0, false, true);
        assert!(suppress);
        // 长按自动重复的空格被直接吃掉
        assert!(space_suppress_on_keydown(VK_SPACE.0, true, &mut suppress));
        assert!(suppress);
        // 非重复空格不吞（不构成自动重复）
        assert!(!space_suppress_on_keydown(VK_SPACE.0, false, &mut suppress));
        // 松开空格后复位，之后单击/长按均正常放行
        space_suppress_on_keyup(VK_SPACE.0, &mut suppress);
        assert!(!suppress);
        assert!(!space_suppress_on_keydown(VK_SPACE.0, false, &mut suppress));
        assert!(!space_suppress_on_keydown(VK_SPACE.0, true, &mut suppress));

        // 任意非空格按下同样复位
        space_suppress_on_commit(&mut suppress, true, VK_SPACE.0, false, true);
        assert!(suppress);
        assert!(!space_suppress_on_keydown(b'A' as u16, false, &mut suppress));
        assert!(!suppress);

        // 非“组字态空格上屏结束”条件不置位
        let mut not_set = false;
        space_suppress_on_commit(&mut not_set, false, VK_SPACE.0, false, true);
        space_suppress_on_commit(&mut not_set, true, VK_SPACE.0, true, true);
        space_suppress_on_commit(&mut not_set, true, VK_SPACE.0, false, false);
        space_suppress_on_commit(&mut not_set, true, b'A' as u16, false, true);
        assert!(!not_set);

        // 失焦/切上下文/Deactivate 通过 reset 复位
        space_suppress_on_commit(&mut not_set, true, VK_SPACE.0, false, true);
        assert!(not_set);
        space_suppress_reset(&mut not_set);
        assert!(!not_set);
        assert!(!space_suppress_on_keydown(VK_SPACE.0, true, &mut not_set));
    }

    #[test]
    fn timeout_reset_clears_composing_suppress_and_detaches_composition_slot() {
        let original_slot: Rc<RefCell<Option<ITfComposition>>> = Rc::new(RefCell::new(None));
        let mut slot = Rc::clone(&original_slot);
        let mut composing = true;
        let mut suppress = true;
        let mut last_digit = true;

        let detached = reset_after_composition_abort(
            &mut composing,
            &mut suppress,
            &mut last_digit,
            &mut slot,
        );

        assert!(!composing);
        assert!(!suppress);
        assert!(!last_digit);
        assert!(!space_suppress_on_keydown(VK_SPACE.0, true, &mut suppress));
        // 旧槽位被分离交给安全收尾会话，新槽位必须是全新对象，绝不复用旧 ITfComposition 句柄
        assert!(Rc::ptr_eq(&detached, &original_slot));
        assert!(!Rc::ptr_eq(&slot, &original_slot));
        assert!(slot.borrow().is_none());
    }

    #[test]
    fn commit_text_failure_resets_and_detaches_old_composition_slot() {
        assert_eq!(
            classify_push_edit_result(true, false, true),
            Some(PushEditFailure::SyncEditFailed)
        );
        assert_eq!(
            classify_push_edit_result(false, false, false),
            Some(PushEditFailure::RequestFailed)
        );
        assert_eq!(classify_push_edit_result(true, true, true), None);
        assert_eq!(classify_push_edit_result(false, false, true), None);

        let original_slot: Rc<RefCell<Option<ITfComposition>>> = Rc::new(RefCell::new(None));
        let mut slot = Rc::clone(&original_slot);
        let mut composing = true;
        let mut suppress = true;
        let mut last_digit = true;
        let detached = reset_after_composition_abort(
            &mut composing,
            &mut suppress,
            &mut last_digit,
            &mut slot,
        );
        assert!(!composing);
        assert!(!suppress);
        assert!(!last_digit);
        assert!(Rc::ptr_eq(&detached, &original_slot));
        assert!(!Rc::ptr_eq(&slot, &original_slot));
        assert!(slot.borrow().is_none());
    }

    #[test]
    fn composition_identity_mismatch_refuses_to_clear_new_composition() {
        assert!(composition_identity_matches(Some(0x1000), 0x1000));
        assert!(composition_identity_matches(None, 0));
        // 旧组合迟到清理不得误伤身份不同的新组合
        assert!(!composition_identity_matches(Some(0x2000), 0x1000));
        assert!(!composition_identity_matches(Some(0x2000), 0));
        assert!(!composition_identity_matches(None, 0x1000));

        let queue: Arc<Mutex<VecDeque<EditAbortNotice>>> = Arc::new(Mutex::new(VecDeque::new()));
        let notice = EditAbortNotice {
            ctx_id: 7,
            comp_identity: 0x1234,
        };
        enqueue_edit_abort(&queue, 0, notice);
        assert_eq!(lock_edit_aborts(&queue).pop_front(), Some(notice));
        assert!(lock_edit_aborts(&queue).is_empty());
    }

    #[test]
    fn shift_side_from_extracts_left_and_right() {
        assert_eq!(
            shift_side_from(VK_LSHIFT.0, LPARAM(0x2A << 16)),
            ShiftSide::Left
        );
        assert_eq!(shift_side_from(VK_RSHIFT.0, LPARAM(0)), ShiftSide::Right);
        assert_eq!(
            shift_side_from(VK_SHIFT.0, LPARAM(0x36 << 16)),
            ShiftSide::Right
        );
        assert_eq!(
            shift_side_from(VK_SHIFT.0, LPARAM(0x2A << 16)),
            ShiftSide::Left
        );
    }

    #[test]
    fn shift_tap_clean_short_press_toggles() {
        let mut t = ShiftTapTracker::new();
        t.on_shift_down(1000, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert_eq!(
            t.on_shift_up(1200, ShiftSide::Left, 0),
            ShiftUpOutcome::Triggered { duration_ms: 200 }
        );
        // 同一物理抬起重复回调不再触发
        assert_eq!(
            t.on_shift_up(1300, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("already_consumed")
        );
        // 下一次独立轻按仍可触发
        t.on_shift_down(2000, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert_eq!(
            t.on_shift_up(2100, ShiftSide::Left, 0),
            ShiftUpOutcome::Triggered { duration_ms: 100 }
        );
    }

    #[test]
    fn shift_tap_long_press_is_not_tap() {
        let mut t = ShiftTapTracker::new();
        t.on_shift_down(0, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert_eq!(
            t.on_shift_up(SHIFT_TAP_MAX_MS, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("long_press")
        );
        t.on_shift_down(10, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert_eq!(
            t.on_shift_up(10 + SHIFT_TAP_MAX_MS - 1, ShiftSide::Left, 0),
            ShiftUpOutcome::Triggered {
                duration_ms: SHIFT_TAP_MAX_MS - 1
            }
        );
    }

    #[test]
    fn shift_tap_invalidated_by_ctrl_alt_win_at_press() {
        for other in [MOD_CTRL, MOD_ALT, MOD_WIN, MOD_CTRL | MOD_ALT] {
            let mut t = ShiftTapTracker::new();
            t.on_shift_down(100, ShiftSide::Left, 0x2A, false, other, 0, true, false);
            assert_eq!(
                t.on_shift_up(120, ShiftSide::Left, 0),
                ShiftUpOutcome::Ignored("invalidated"),
                "other_mods={other:#x}"
            );
            // 失效后可以重新开始一次干净轻按
            t.on_shift_down(200, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
            assert_eq!(
                t.on_shift_up(220, ShiftSide::Left, 0),
                ShiftUpOutcome::Triggered { duration_ms: 20 }
            );
        }
    }

    #[test]
    fn shift_tap_invalidated_by_other_key_during_hold() {
        let mut t = ShiftTapTracker::new();
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        t.on_other_key_down();
        assert_eq!(
            t.on_shift_up(150, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("invalidated")
        );
        // 抬起之后到来的其他按键不应污染下一次轻按
        t.on_other_key_down();
        t.on_shift_down(200, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert_eq!(
            t.on_shift_up(230, ShiftSide::Left, 0),
            ShiftUpOutcome::Triggered { duration_ms: 30 }
        );
    }

    #[test]
    fn shift_tap_invalidated_by_mouse_pressed_during_hold() {
        let mut t = ShiftTapTracker::new();
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        t.on_mouse_state(0x01);
        t.on_mouse_state(0x00);
        assert_eq!(
            t.on_shift_up(160, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("invalidated")
        );

        let mut t = ShiftTapTracker::new();
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        // 抬起瞬间鼠标仍处于按下状态（Shift+拖动框选）
        assert_eq!(
            t.on_shift_up(160, ShiftSide::Left, 0x01),
            ShiftUpOutcome::Ignored("mouse_down")
        );
    }

    #[test]
    fn shift_tap_invalidated_when_mouse_already_down_at_press() {
        let mut t = ShiftTapTracker::new();
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0x02, true, false);
        assert_eq!(
            t.on_shift_up(130, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("invalidated")
        );
    }

    #[test]
    fn shift_tap_overlapping_left_and_right_invalidates() {
        // 先抬右 Shift：side_mismatch，左 Shift 仍保持按下并最终以 invalidated 结束
        let mut t = ShiftTapTracker::new();
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        t.on_shift_down(120, ShiftSide::Right, 0x36, false, 0, 0, true, true);
        assert_eq!(t.active_side(), Some(ShiftSide::Left));
        assert_eq!(
            t.on_shift_up(150, ShiftSide::Right, 0),
            ShiftUpOutcome::Ignored("side_mismatch")
        );
        assert_eq!(
            t.on_shift_up(180, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("invalidated")
        );
        // 交叠后重新干净轻按右 Shift 可正常触发
        t.on_shift_down(300, ShiftSide::Right, 0x36, false, 0, 0, false, true);
        assert_eq!(
            t.on_shift_up(350, ShiftSide::Right, 0),
            ShiftUpOutcome::Triggered { duration_ms: 50 }
        );

        // 先抬左 Shift：invalidated；随后右 Shift 抬起因已清理而 no_down
        let mut t = ShiftTapTracker::new();
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        t.on_shift_down(110, ShiftSide::Right, 0x36, false, 0, 0, true, true);
        assert_eq!(
            t.on_shift_up(140, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("invalidated")
        );
        assert_eq!(
            t.on_shift_up(160, ShiftSide::Right, 0),
            ShiftUpOutcome::Ignored("no_down")
        );
    }

    #[test]
    fn shift_tap_four_callbacks_dedup_prevent_double_toggle() {
        let mut t = ShiftTapTracker::new();
        // OnTestKeyDown + OnKeyDown 同一物理按下：不重置起始时间
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        t.on_shift_down(250, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert_eq!(
            t.on_shift_up(400, ShiftSide::Left, 0),
            ShiftUpOutcome::Triggered { duration_ms: 300 }
        );
        // OnTestKeyUp + OnKeyUp 同一物理抬起：只消费一次
        assert_eq!(
            t.on_shift_up(401, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("already_consumed")
        );
        // 下一次独立轻按恢复可触发
        t.on_shift_down(1000, ShiftSide::Right, 0x36, false, 0, 0, false, true);
        assert_eq!(
            t.on_shift_up(1100, ShiftSide::Right, 0),
            ShiftUpOutcome::Triggered { duration_ms: 100 }
        );
    }

    #[test]
    fn shift_tap_exempts_synthetic_ime_keys() {
        assert!(is_ime_synthetic_vk(VK_PROCESSKEY_VK));
        assert!(is_ime_synthetic_vk(VK_PACKET_VK));
        assert!(!should_invalidate_shift_tap_for_vk(VK_PROCESSKEY_VK));
        assert!(!should_invalidate_shift_tap_for_vk(VK_PACKET_VK));
        assert!(should_invalidate_shift_tap_for_vk(b'A' as u16));

        let mut t = ShiftTapTracker::new();
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        for vk in [VK_PROCESSKEY_VK, VK_PACKET_VK] {
            if should_invalidate_shift_tap_for_vk(vk) {
                t.on_other_key_down();
            }
        }
        assert_eq!(
            t.on_shift_up(200, ShiftSide::Left, 0),
            ShiftUpOutcome::Triggered { duration_ms: 100 }
        );

        // 真正的其它按键仍会使轻按失效
        t.on_shift_down(300, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        if should_invalidate_shift_tap_for_vk(b'A' as u16) {
            t.on_other_key_down();
        }
        assert_eq!(
            t.on_shift_up(350, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("invalidated")
        );
    }

    #[test]
    fn shift_tap_reset_and_stray_up_are_safe() {
        let mut t = ShiftTapTracker::new();
        assert_eq!(
            t.on_shift_up(50, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("no_down")
        );
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        t.reset();
        assert_eq!(t.active_side(), None);
        assert_eq!(
            t.on_shift_up(120, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("no_down")
        );
    }

    #[test]
    fn pending_shift_toggle_timeout_boundary() {
        assert!(pending_shift_toggle_is_fresh(999, 400));
        assert!(!pending_shift_toggle_is_fresh(1000, 400));
        assert!(pending_shift_toggle_is_fresh(1599, 1000));
        assert!(!pending_shift_toggle_is_fresh(1600, 1000));
        assert!(!pending_shift_toggle_is_fresh(2000, 1000));
        // 单调时钟回退保护
        assert!(pending_shift_toggle_is_fresh(900, 1000));
    }

    #[test]
    fn shift_tap_repeat_without_down_is_ignored() {
        let mut t = ShiftTapTracker::new();
        // 路径 1：无起始按下的 repeat=true 绝不开启候选
        t.on_shift_down(100, ShiftSide::Left, 0x2A, true, 0, 0, false, false);
        assert_eq!(t.active_side(), None);
        assert!(!t.left_down);
        assert!(!t.right_down);
        assert_eq!(t.press_gen, 0);
        assert_eq!(
            t.on_shift_up(120, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("no_down")
        );
        // 之后正常轻按仍可触发
        t.on_shift_down(200, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert_eq!(
            t.on_shift_up(250, ShiftSide::Left, 0),
            ShiftUpOutcome::Triggered { duration_ms: 50 }
        );
    }

    #[test]
    fn shift_tap_repeat_other_side_never_marks_down_without_press() {
        let mut t = ShiftTapTracker::new();
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        t.on_shift_down(120, ShiftSide::Right, 0x36, true, 0, 0, true, false);
        assert!(!t.right_down);
        assert!(t.overlap_locked);
        assert_eq!(
            t.on_shift_up(150, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("invalidated")
        );
    }

    #[test]
    fn shift_tap_stale_opposite_side_cleared_by_physical_state() {
        let mut t = ShiftTapTracker::new();
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        t.on_shift_down(120, ShiftSide::Right, 0x36, false, 0, 0, true, true);
        assert_eq!(
            t.on_shift_up(150, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("invalidated")
        );
        // 右侧物理已松开但宿主漏报抬起
        assert!(t.right_down && t.overlap_locked);
        t.on_shift_down(200, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert!(!t.right_down);
        assert!(!t.overlap_locked);
        assert_eq!(
            t.on_shift_up(250, ShiftSide::Left, 0),
            ShiftUpOutcome::Triggered { duration_ms: 50 }
        );
    }

    #[test]
    fn shift_tap_leaked_up_then_new_press_after_max_ms() {
        let mut t = ShiftTapTracker::new();
        // 路径 2：宿主漏报上一次抬起，>450ms 后同侧非 repeat 新按下视为新一轮物理按下
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert_eq!(t.press_gen, 1);
        t.on_shift_down(100 + SHIFT_TAP_MAX_MS, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert_eq!(t.press_gen, 2);
        assert!(t.left_down);
        assert_eq!(t.down_at_ms, Some(100 + SHIFT_TAP_MAX_MS));
        assert_eq!(
            t.on_shift_up(100 + SHIFT_TAP_MAX_MS + 80, ShiftSide::Left, 0),
            ShiftUpOutcome::Triggered { duration_ms: 80 }
        );
    }

    #[test]
    fn shift_tap_sustained_overlap_left_repress_never_triggers() {
        let mut t = ShiftTapTracker::new();
        // 路径 3：左按 → 右按 → 左抬 → 左再按 → 左抬（右一直按住）
        t.on_shift_down(100, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        t.on_shift_down(120, ShiftSide::Right, 0x36, false, 0, 0, true, true);
        assert!(t.left_down && t.right_down && t.overlap_locked);
        assert_eq!(
            t.on_shift_up(150, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("invalidated")
        );
        assert!(t.overlap_locked, "右仍按住时交叠锁不得解除");
        t.on_shift_down(200, ShiftSide::Left, 0x2A, false, 0, 0, true, true);
        assert!(t.overlap_locked);
        assert_eq!(
            t.on_shift_up(220, ShiftSide::Left, 0),
            ShiftUpOutcome::Ignored("invalidated")
        );
        assert!(t.overlap_locked, "最后一次左抬绝不误触发且交叠锁仍在");
        assert_eq!(
            t.on_shift_up(300, ShiftSide::Right, 0),
            ShiftUpOutcome::Ignored("no_down")
        );
        assert!(!t.overlap_locked && !t.left_down && !t.right_down);
        // 双键全部松开后恢复正常轻按
        t.on_shift_down(400, ShiftSide::Left, 0x2A, false, 0, 0, true, false);
        assert_eq!(
            t.on_shift_up(450, ShiftSide::Left, 0),
            ShiftUpOutcome::Triggered { duration_ms: 50 }
        );
    }

    #[test]
    fn pending_shift_toggle_binds_focus_and_parity() {
        let mut p = None;
        pending_shift_toggle_record(&mut p, 7, 0xAA, 100);
        assert_eq!(
            p,
            Some(PendingShiftToggle {
                ctx_id: 7,
                fg_hwnd: 0xAA,
                count: 1,
                last_ms: 100,
            })
        );
        // 2 次冷启动轻按 → 偶数抵消，不触发切换
        pending_shift_toggle_record(&mut p, 7, 0xAA, 300);
        let two = p.unwrap();
        assert_eq!(two.count, 2);
        assert_eq!(two.last_ms, 300);
        assert!(!pending_shift_toggle_should_fire(&two, true, 7, 0xAA, 400));
        // 3 次冷启动轻按 → 奇数补发一次
        let mut p = Some(two);
        pending_shift_toggle_record(&mut p, 7, 0xAA, 500);
        let three = p.unwrap();
        assert_eq!(three.count, 3);
        assert!(pending_shift_toggle_should_fire(&three, true, 7, 0xAA, 600));
    }

    #[test]
    fn pending_shift_toggle_cross_focus_invalidated() {
        let mut p = None;
        pending_shift_toggle_record(&mut p, 7, 0xAA, 100);
        pending_shift_toggle_record(&mut p, 7, 0xAA, 150);
        pending_shift_toggle_record(&mut p, 7, 0xAA, 200);
        let bound = p.unwrap();
        assert_eq!(bound.count, 3);
        assert!(pending_shift_toggle_should_fire(&bound, true, 7, 0xAA, 250));
        // ctx 变化、前台窗口变化、焦点丢失、过期均立刻作废
        assert!(!pending_shift_toggle_should_fire(&bound, true, 8, 0xAA, 250));
        assert!(!pending_shift_toggle_should_fire(&bound, true, 7, 0xBB, 250));
        assert!(!pending_shift_toggle_should_fire(&bound, false, 7, 0xAA, 250));
        assert!(!pending_shift_toggle_should_fire(&bound, true, 7, 0xAA, 800));
        // 跨焦点/换窗口的新轻按新建 pending，不合并旧焦点计数
        let mut p = Some(bound);
        pending_shift_toggle_record(&mut p, 8, 0xAA, 250);
        assert_eq!(
            p,
            Some(PendingShiftToggle {
                ctx_id: 8,
                fg_hwnd: 0xAA,
                count: 1,
                last_ms: 250,
            })
        );
        pending_shift_toggle_record(&mut p, 8, 0xCC, 260);
        assert_eq!(
            p,
            Some(PendingShiftToggle {
                ctx_id: 8,
                fg_hwnd: 0xCC,
                count: 1,
                last_ms: 260,
            })
        );
        // 过期后新建
        pending_shift_toggle_record(&mut p, 8, 0xCC, 260 + PENDING_SHIFT_TOGGLE_MAX_MS);
        assert_eq!(
            p,
            Some(PendingShiftToggle {
                ctx_id: 8,
                fg_hwnd: 0xCC,
                count: 1,
                last_ms: 260 + PENDING_SHIFT_TOGGLE_MAX_MS,
            })
        );
    }

    #[test]
    fn pending_shift_toggle_merge_with_sync_tap_parity() {
        let one = Some(PendingShiftToggle {
            ctx_id: 3,
            fg_hwnd: 0x10,
            count: 1,
            last_ms: 100,
        });
        // 1 pending + 1 本次 = 2 → 两次抵消不发切换
        let total = pending_shift_toggle_merge_count(one, true, 3, 0x10, 200);
        assert_eq!(total, 2);
        assert_eq!(total % 2, 0);
        // 2 pending + 1 本次 = 3 → 发一次
        let two = Some(PendingShiftToggle {
            ctx_id: 3,
            fg_hwnd: 0x10,
            count: 2,
            last_ms: 100,
        });
        let total = pending_shift_toggle_merge_count(two, true, 3, 0x10, 200);
        assert_eq!(total % 2, 1);
        // 焦点不匹配/无焦点/已过期 → 不合并，仅按本次 1 次处理
        assert_eq!(pending_shift_toggle_merge_count(one, true, 4, 0x10, 200), 1);
        assert_eq!(pending_shift_toggle_merge_count(one, true, 3, 0x11, 200), 1);
        assert_eq!(pending_shift_toggle_merge_count(one, false, 3, 0x10, 200), 1);
        assert_eq!(pending_shift_toggle_merge_count(one, true, 3, 0x10, 800), 1);
    }

    #[test]
    fn should_eat_key_never_steals_ide_shortcuts() {
        let s = state();
        // Ctrl+Space / Alt+Q / Alt+C / Ctrl+C 等快捷键绝不吞
        assert!(!should_eat_key_core(0x20, MOD_CTRL, s));
        assert!(!should_eat_key_core(b'Q' as u16, MOD_ALT, s));
        assert!(!should_eat_key_core(b'C' as u16, MOD_ALT, s));
        assert!(!should_eat_key_core(b'C' as u16, MOD_CTRL, s));
        assert!(!should_eat_key_core(b'Q' as u16, MOD_ALT | MOD_SHIFT, s));
        // Win 组合键也不吞
        assert!(!should_eat_key_core(0xBE, MOD_WIN | MOD_CTRL, s));
        // 未连接 IPC 时一律不吞
        let disconnected = EatKeyState {
            connected: false,
            ..s
        };
        assert!(!should_eat_key_core(0xBC, 0, disconnected));
        assert!(!should_eat_key_core(b'A' as u16, 0, disconnected));
    }

    #[test]
    fn should_eat_key_ctrl_period_is_passed_to_server() {
        let s = state();
        // 中文态：吞下 Ctrl+. 并透传给 Server 处理
        assert!(should_eat_key_core(0xBE, MOD_CTRL, s));
        // 英文态：放行给 IDE 快捷修复
        assert!(!should_eat_key_core(
            0xBE,
            MOD_CTRL,
            EatKeyState {
                ascii_mode: true,
                ..s
            }
        ));
        // 其它组合修饰下的句号键不抢
        assert!(!should_eat_key_core(0xBE, MOD_CTRL | MOD_SHIFT, s));
        assert!(!should_eat_key_core(0xBE, MOD_CTRL | MOD_ALT, s));
    }

    #[test]
    fn should_eat_key_punct_uses_is_cn_punct_key() {
        let s = state();
        for vk in [0xBC, 0xBE, 0xBA, 0xDE, 0xDB, 0xDD, 0xDC, 0xC0] {
            assert!(should_eat_key_core(vk, 0, s), "vk={vk:#x}");
        }
        for vk in [0xBF, 0x31, 0xBA, 0xDE, 0x39, 0x30, 0x36, 0x34, 0xC0] {
            assert!(should_eat_key_core(vk, MOD_SHIFT, s), "vk={vk:#x}");
            assert_eq!(should_eat_key_core(vk, MOD_SHIFT, s), is_cn_punct_key(vk, true));
        }
    }

    #[test]
    fn should_eat_key_respects_en_punct_mode_and_ascii_mode() {
        let s = state();
        let en_punct = EatKeyState {
            en_punct_mode: true,
            ..s
        };
        for vk in [0xBC, 0xBE, 0xBA, 0xDE, 0xDB, 0xDD, 0xDC, 0xC0] {
            assert!(!should_eat_key_core(vk, 0, en_punct), "vk={vk:#x}");
        }
        assert!(!should_eat_key_core(0x31, MOD_SHIFT, en_punct));
        // 组字态下即使 en_punct_mode 为真仍由 Server 处理，返回 eaten=true 由 Server 决定是否出标点
        let composing_en = EatKeyState {
            composing: true,
            en_punct_mode: true,
            ..s
        };
        assert!(should_eat_key_core(0xBC, 0, composing_en));
        // 英文直输空码态不吞字母与标点
        let ascii = EatKeyState {
            ascii_mode: true,
            ..s
        };
        assert!(!should_eat_key_core(b'A' as u16, 0, ascii));
        assert!(!should_eat_key_core(0xBC, 0, ascii));
    }

    #[test]
    fn should_eat_key_keeps_number_followed_punct_halfwidth() {
        let s = EatKeyState {
            last_key_was_digit: true,
            ..state()
        };
        assert!(!should_eat_key_core(0xBE, 0, s));
        assert!(!should_eat_key_core(0xBC, 0, s));
        assert!(!should_eat_key_core(0xBA, MOD_SHIFT, s));
        // 其它标点仍走中文全角
        assert!(should_eat_key_core(0xBA, 0, s));
        assert!(should_eat_key_core(0xBF, MOD_SHIFT, s));
    }

    #[test]
    fn should_eat_key_shift_and_composing_navigation() {
        let s = state();
        // Shift 本身永远不吃
        assert!(!should_eat_key_core(VK_SHIFT.0, MOD_SHIFT, s));
        // 大写字母（Shift+A）不吞
        assert!(!should_eat_key_core(b'A' as u16, MOD_SHIFT, s));
        // 组字态吞导航与 F2/F3，空码态 F2/F3 放行
        let composing = EatKeyState {
            composing: true,
            ..s
        };
        assert!(should_eat_key_core(VK_DELETE.0, MOD_CTRL, composing));
        assert!(!should_eat_key_core(VK_DELETE.0, MOD_CTRL, s));
        assert!(should_eat_key_core(VK_F2.0, 0, composing));
        assert!(!should_eat_key_core(VK_F2.0, 0, s));
    }

    #[test]
    fn should_eat_key_empty_state_alpha_and_caps() {
        let s = state();
        assert!(should_eat_key_core(b'A' as u16, 0, s));
        assert!(should_eat_key_core(b'Z' as u16, 0, s));
        // Caps Lock 开启时空码态不吞字母（保持英文直输语义）
        let caps = EatKeyState {
            ..s
        };
        assert!(!should_eat_key_core(b'A' as u16, MOD_CAPS, caps));
        // ASCII 模式下大小写字母均放行
        let ascii = EatKeyState {
            ascii_mode: true,
            ..s
        };
        assert!(!should_eat_key_core(b'A' as u16, 0, ascii));
        assert!(!should_eat_key_core(b'A' as u16, MOD_SHIFT, ascii));
    }
}
