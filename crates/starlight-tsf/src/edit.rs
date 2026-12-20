//! TSF 编辑会话（ITfEditSession）、组字/上屏、5 级光标矩形兜底（含 IMM32 纯读补全）、周边读取与选区安全替换

use std::cell::RefCell;

use starlight_protocol::{
    hash_utf16, CaretRectMsg, EditOp, OpStatus, ReadSurroundingResp, CARET_FLAG_FALLBACK,
    CARET_FLAG_NOLAYOUT, SURROUND_TRUNCATED, SURROUND_UNSUPPORTED,
};
use windows::core::{implement, Interface, Result};
use windows::Win32::Foundation::{BOOL, E_FAIL, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, LOGFONTW,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForWindow, LogicalToPhysicalPointForPerMonitorDPI,
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::Ime::{
    ImmGetCandidateWindow, ImmGetCompositionFontW, ImmGetCompositionWindow, ImmGetContext,
    ImmReleaseContext, CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_DEFAULT, CFS_EXCLUDE,
    CFS_FORCE_POSITION, CFS_POINT, CFS_RECT, COMPOSITIONFORM, HIMC,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::TextServices::{
    ITfComposition, ITfCompositionSink, ITfContext, ITfContextComposition, ITfEditSession,
    ITfEditSession_Impl, ITfInsertAtSelection, ITfRange, TF_AE_END, TF_AE_NONE,
    TF_ANCHOR_END, TF_ANCHOR_START, TF_DEFAULT_SELECTION, TF_E_NOLAYOUT, TF_E_NOLOCK,
    TF_IAS_QUERYONLY, TF_SELECTION, TF_SELECTIONSTYLE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetGUIThreadInfo, GetWindowRect, GUITHREADINFO,
};

use crate::diag;

#[implement(ITfEditSession)]
pub struct ClosureEditSession {
    func: RefCell<Option<Box<dyn FnOnce(u32) -> Result<()>>>>,
}

impl ClosureEditSession {
    pub fn new<F: FnOnce(u32) -> Result<()> + 'static>(f: F) -> ITfEditSession {
        Self {
            func: RefCell::new(Some(Box::new(f))),
        }
        .into()
    }
}

impl ITfEditSession_Impl for ClosureEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Ok(mut slot) = self.func.try_borrow_mut() else {
                return Err(E_FAIL.into());
            };
            if let Some(f) = slot.take() {
                f(ec)
            } else {
                Ok(())
            }
        }))
        .unwrap_or_else(|_| Err(E_FAIL.into()))
    }
}

fn current_selection_range(ctx: &ITfContext, ec: u32) -> Option<ITfRange> {
    let mut sel = [TF_SELECTION::default(); 1];
    let mut fetched = 0u32;
    let hr = unsafe { ctx.GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel, &mut fetched) };
    // 直接接管 TF_SELECTION.range 的原始 COM 引用所有权，避免 ManuallyDrop 包装导致永久泄漏
    let owned = unsafe { std::mem::ManuallyDrop::take(&mut sel[0].range) };
    if hr.is_ok() && fetched > 0 {
        owned
    } else {
        drop(owned);
        None
    }
}

fn set_caret_at_range_end(ctx: &ITfContext, ec: u32, range: &ITfRange) {
    unsafe {
        if let Ok(cloned) = range.Clone() {
            let _ = cloned.Collapse(ec, TF_ANCHOR_END);
            let sel = [TF_SELECTION {
                range: std::mem::ManuallyDrop::new(Some(cloned)),
                style: TF_SELECTIONSTYLE {
                    ase: TF_AE_NONE,
                    fInterimChar: BOOL(0),
                },
            }];
            let _ = ctx.SetSelection(ec, &sel);
            // 释放手动包装的 COM 引用避免泄漏
            let mut s0 = sel;
            let _ = std::mem::ManuallyDrop::take(&mut s0[0].range);
        }
    }
}

fn ensure_composition(
    ctx: &ITfContext,
    ec: u32,
    sink: &ITfCompositionSink,
    comp_slot: &mut Option<ITfComposition>,
) -> Result<ITfComposition> {
    if let Some(c) = comp_slot.as_ref() {
        return Ok(c.clone());
    }
    let range = if let Some(r) = current_selection_range(ctx, ec) {
        r
    } else {
        let ins: ITfInsertAtSelection = ctx.cast()?;
        unsafe { ins.InsertTextAtSelection(ec, TF_IAS_QUERYONLY, &[])? }
    };
    let ctx_comp: ITfContextComposition = ctx.cast()?;
    let comp = unsafe { ctx_comp.StartComposition(ec, &range, sink)? };
    *comp_slot = Some(comp.clone());
    Ok(comp)
}

/// 在写编辑会话中顺序应用来自 Server 的 EditOp（SetComposition / CommitText / ClearComposition）
pub fn apply_edit_ops(
    ctx: &ITfContext,
    ec: u32,
    sink: &ITfCompositionSink,
    comp_slot: &mut Option<ITfComposition>,
    ops: &[EditOp],
) -> Result<()> {
    for op in ops {
        match op {
            EditOp::SetComposition { text, caret } => {
                if text.is_empty() {
                    if let Some(comp) = comp_slot.take() {
                        unsafe {
                            if let Ok(r) = comp.GetRange() {
                                let _ = r.SetText(ec, 0, &[]);
                            }
                            let _ = comp.EndComposition(ec);
                        }
                    }
                    continue;
                }
                let comp = ensure_composition(ctx, ec, sink, comp_slot)?;
                unsafe {
                    let r = comp.GetRange()?;
                    r.SetText(ec, 0, text)?;
                    // 将插入光标置于指定码元偏移处
                    if let Ok(caret_r) = r.Clone() {
                        let _ = caret_r.Collapse(ec, TF_ANCHOR_START);
                        let mut shifted = 0i32;
                        let target = (*caret as usize).min(text.len()) as i32;
                        if target > 0 {
                            let _ = caret_r.ShiftStart(ec, target, &mut shifted, std::ptr::null());
                            let _ = caret_r.Collapse(ec, TF_ANCHOR_START);
                        }
                        let sel = [TF_SELECTION {
                            range: std::mem::ManuallyDrop::new(Some(caret_r)),
                            style: TF_SELECTIONSTYLE {
                                ase: TF_AE_END,
                                fInterimChar: BOOL(0),
                            },
                        }];
                        let _ = ctx.SetSelection(ec, &sel);
                        let mut s0 = sel;
                        let _ = std::mem::ManuallyDrop::take(&mut s0[0].range);
                    }
                }
            }
            EditOp::CommitText { text } => {
                // 统一走 StartComposition -> SetText -> EndComposition，兼容 CUAS 且支持 Ctrl+Z 一步撤销
                let comp = ensure_composition(ctx, ec, sink, comp_slot)?;
                unsafe {
                    let r = comp.GetRange()?;
                    r.SetText(ec, 0, text)?;
                    set_caret_at_range_end(ctx, ec, &r);
                    let _ = comp.EndComposition(ec);
                }
                *comp_slot = None;
            }
            EditOp::ClearComposition => {
                if let Some(comp) = comp_slot.take() {
                    unsafe {
                        if let Ok(r) = comp.GetRange() {
                            let _ = r.SetText(ec, 0, &[]);
                            set_caret_at_range_end(ctx, ec, &r);
                        }
                        let _ = comp.EndComposition(ec);
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndCompositionOutcome {
    Ended,
    Retryable,
}

/// 仅把 TF_E_NOLOCK 视为可重试的临时锁失败；其余失败（如组合已被宿主终止）视为终态。
pub(crate) fn classify_end_composition_result(result: &Result<()>) -> EndCompositionOutcome {
    match result {
        Ok(()) => EndCompositionOutcome::Ended,
        Err(e) if e.code() == TF_E_NOLOCK => EndCompositionOutcome::Retryable,
        Err(_) => EndCompositionOutcome::Ended,
    }
}

/// 断开连接时在本地平滑结束组字，保留已输入的拼音原文，不丢用户内容。
/// 成功或目标已处于终态时移除槽位并返回 Ok；仅临时锁失败时保留句柄并返回 Err 供调用方重试。
pub fn end_composition_keep_text(
    ec: u32,
    comp_slot: &mut Option<ITfComposition>,
) -> Result<()> {
    let Some(comp) = comp_slot.as_ref() else {
        return Ok(());
    };
    let result = unsafe { comp.EndComposition(ec) };
    match classify_end_composition_result(&result) {
        EndCompositionOutcome::Ended => {
            *comp_slot = None;
            Ok(())
        }
        EndCompositionOutcome::Retryable => result,
    }
}

const WINDOW_SLACK_PX: i32 = 64;
const CLIENT_SLACK_PX: i32 = 8;

/// 纯 TSF 光标探测结果（仅可在 ITfEditSession 内产生，不含任何 IMM32 调用）
#[derive(Debug, Clone, Copy)]
pub enum TsfCaretProbe {
    Hit {
        rc: CaretRectMsg,
        tier: &'static str,
        pt_padded: bool,
        clipped: bool,
        raw: RECT,
        view_hwnd: isize,
        dpi: u32,
    },
    Miss {
        view_hwnd: isize,
        need_retry_nolayout: bool,
    },
}

/// UI 线程补全后的最终光标解析结果
#[derive(Debug, Clone, Copy)]
pub struct ResolvedCaret {
    pub rc: CaretRectMsg,
    pub retry_nolayout: bool,
    pub is_window_fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ViewWindowGeo {
    pub win_phys: RECT,
    pub client_origin_phys: POINT,
    pub client_w: i32,
    pub client_h: i32,
}

struct ImmContextGuard {
    hwnd: HWND,
    himc: HIMC,
}

impl ImmContextGuard {
    fn acquire(hwnd: HWND) -> Option<Self> {
        if hwnd.0.is_null() {
            return None;
        }
        let himc = unsafe { ImmGetContext(hwnd) };
        if himc.is_invalid() {
            return None;
        }
        Some(Self { hwnd, himc })
    }
}

impl Drop for ImmContextGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ImmReleaseContext(self.hwnd, self.himc);
        }
    }
}

pub(crate) fn scale_dip(dip: i32, dpi: u32) -> i32 {
    ((dip as i64 * dpi.clamp(96, 480) as i64 + 48) / 96) as i32
}

pub(crate) fn default_line_height_px(dpi: u32) -> i32 {
    scale_dip(24, dpi)
}

/// Win32 `SetThreadDpiAwarenessContext` 仅在失败时返回 NULL；
/// 严禁使用 `windows-rs` 的 `is_invalid()`，因为它会把合法的 `DPI_AWARENESS_CONTEXT_UNAWARE (-1)` 误判为无效！
#[inline]
pub(crate) fn is_valid_dpi_context(ctx: DPI_AWARENESS_CONTEXT) -> bool {
    !ctx.0.is_null()
}

/// 仅在只接收物理坐标的纯查询（`MonitorFromPoint` / `GetDpiForMonitor`）期间临时切到 PMv2，
/// 防止 DPI-Unaware / System-Aware 宿主线程按虚拟化逻辑桌面误判右/下侧真实物理光标；Drop 时恢复原值。
struct ThreadDpiPmV2Guard {
    prev: DPI_AWARENESS_CONTEXT,
}

impl ThreadDpiPmV2Guard {
    fn enter() -> Self {
        let prev =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        Self { prev }
    }
}

impl Drop for ThreadDpiPmV2Guard {
    fn drop(&mut self) {
        if is_valid_dpi_context(self.prev) {
            unsafe {
                let _ = SetThreadDpiAwarenessContext(self.prev);
            }
        }
    }
}

fn effective_dpi_for_point(hwnd: HWND, phys_pt: POINT) -> u32 {
    {
        let _dpi_guard = ThreadDpiPmV2Guard::enter();
        let mon = unsafe { MonitorFromPoint(phys_pt, MONITOR_DEFAULTTONEAREST) };
        if !mon.is_invalid() {
            let mut dx = 0u32;
            let mut dy = 0u32;
            if unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_ok()
                && dx >= 96
            {
                return dx.clamp(96, 480);
            }
        }
    }
    if !hwnd.0.is_null() {
        let wd = unsafe { GetDpiForWindow(hwnd) };
        if wd > 0 {
            return wd.clamp(96, 480);
        }
    }
    96
}

fn client_origin_physical(hwnd: HWND) -> Option<POINT> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut pt = POINT { x: 0, y: 0 };
    if !unsafe { ClientToScreen(hwnd, &mut pt) }.as_bool() {
        return None;
    }
    let _ = unsafe { LogicalToPhysicalPointForPerMonitorDPI(hwnd, &mut pt) };
    Some(pt)
}

fn view_window_geo(hwnd: HWND) -> Option<ViewWindowGeo> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut wrc = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut wrc) }.is_err() {
        return None;
    }
    let mut crc = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut crc) }.is_err() {
        return None;
    }
    let win_phys = to_physical_rect(hwnd, wrc);
    // 跳过 0x0 / 极小隐藏代理窗口，避免 near_win 误杀合法屏幕坐标
    if win_phys.right.saturating_sub(win_phys.left) < 16
        || win_phys.bottom.saturating_sub(win_phys.top) < 16
    {
        return None;
    }
    let origin = client_origin_physical(hwnd).unwrap_or(POINT {
        x: win_phys.left,
        y: win_phys.top,
    });
    Some(ViewWindowGeo {
        win_phys,
        client_origin_phys: origin,
        client_w: (crc.right - crc.left).max(0),
        client_h: (crc.bottom - crc.top).max(0),
    })
}

fn point_on_any_monitor(pt: POINT) -> bool {
    let _dpi_guard = ThreadDpiPmV2Guard::enter();
    unsafe { !MonitorFromPoint(pt, MONITOR_DEFAULTTONULL).is_invalid() }
}

/// 处理 exclusive 右下边界的逻辑->物理点映射；
/// 仅当 w == 0 && h == 0 时映射点本身；其余按维度独立映射 inclusive 边界，避免竖线光标丢失 DPI 缩放。
pub(crate) fn apply_inclusive_br_mapping(
    rc: RECT,
    map_pt: impl Fn(POINT) -> Option<POINT>,
) -> RECT {
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w < 0 || h < 0 {
        return rc;
    }
    if w == 0 && h == 0 {
        if let Some(tl) = map_pt(POINT {
            x: rc.left,
            y: rc.top,
        }) {
            return RECT {
                left: tl.x,
                top: tl.y,
                right: tl.x,
                bottom: tl.y,
            };
        }
        return rc;
    }
    let br_query = POINT {
        x: if w > 0 { rc.right - 1 } else { rc.left },
        y: if h > 0 { rc.bottom - 1 } else { rc.top },
    };
    if let (Some(tl), Some(br)) = (
        map_pt(POINT {
            x: rc.left,
            y: rc.top,
        }),
        map_pt(br_query),
    ) {
        return RECT {
            left: tl.x,
            top: tl.y,
            right: if w > 0 { br.x + 1 } else { tl.x },
            bottom: if h > 0 { br.y + 1 } else { tl.y },
        };
    }
    rc
}

fn to_physical_rect(hwnd: HWND, rc: RECT) -> RECT {
    let target = if !hwnd.0.is_null() {
        hwnd
    } else {
        unsafe { GetFocus() }
    };
    if target.0.is_null() {
        return rc;
    }
    apply_inclusive_br_mapping(rc, |mut pt| {
        if unsafe { LogicalToPhysicalPointForPerMonitorDPI(target, &mut pt) }.as_bool() {
            Some(pt)
        } else {
            None
        }
    })
}

fn client_rect_to_physical(hwnd: HWND, rc: RECT) -> Option<RECT> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut tl = POINT {
        x: rc.left,
        y: rc.top,
    };
    let mut br = POINT {
        x: rc.right,
        y: rc.bottom,
    };
    if !unsafe { ClientToScreen(hwnd, &mut tl) }.as_bool()
        || !unsafe { ClientToScreen(hwnd, &mut br) }.as_bool()
    {
        return None;
    }
    Some(to_physical_rect(
        hwnd,
        RECT {
            left: tl.x,
            top: tl.y,
            right: br.x,
            bottom: br.y,
        },
    ))
}

pub(crate) fn point_in_client_slack(rc: RECT, client: RECT, slack: i32) -> bool {
    rc.left >= client.left - slack
        && rc.left <= client.right + slack
        && rc.top >= client.top - slack
        && rc.top <= client.bottom + slack
}

pub(crate) fn clamp_rect_to_window(rc: RECT, win: RECT) -> Option<RECT> {
    if rc.right < rc.left || rc.bottom < rc.top || win.right <= win.left || win.bottom <= win.top {
        return None;
    }
    if rc.right < win.left || rc.left > win.right || rc.bottom < win.top || rc.top > win.bottom {
        return None;
    }
    let left = rc.left.clamp(win.left, win.right);
    let right = rc.right.clamp(left, win.right);
    let top = rc.top.clamp(win.top, win.bottom);
    let bottom = rc.bottom.clamp(top, win.bottom);
    Some(RECT {
        left,
        top,
        right,
        bottom,
    })
}

/// 处理 TSF GetTextExt 返回值：
/// - 若不在视图窗口外扩 64px 内，但原始值落在 [0, client_w]x[0, client_h] 客户区内，尝试按客户区坐标平移后复验；
/// - 若 `clipped == true`，不再整段丢弃，而是 clamp 到视图窗口物理矩形内。
pub(crate) fn resolve_tsf_candidate_rect(
    raw: RECT,
    mapped_phys: RECT,
    clipped: bool,
    geo: Option<&ViewWindowGeo>,
    client_to_phys: impl Fn(RECT) -> Option<RECT>,
) -> Option<RECT> {
    if raw.right < raw.left || raw.bottom < raw.top {
        return None;
    }
    let mut candidate = mapped_phys;
    if let Some(g) = geo {
        let near_win = |r: &RECT| {
            r.left >= g.win_phys.left - WINDOW_SLACK_PX
                && r.left <= g.win_phys.right + WINDOW_SLACK_PX
                && r.top >= g.win_phys.top - WINDOW_SLACK_PX
                && r.top <= g.win_phys.bottom + WINDOW_SLACK_PX
        };
        if !near_win(&candidate) {
            let mut repaired = false;
            if (raw.left != 0 || raw.top != 0)
                && raw.left >= 0
                && raw.left <= g.client_w
                && raw.top >= 0
                && raw.top <= g.client_h
            {
                if let Some(shifted) = client_to_phys(raw) {
                    if near_win(&shifted) {
                        candidate = shifted;
                        repaired = true;
                    }
                }
            }
            if !repaired {
                return None;
            }
        }
        if clipped {
            candidate = clamp_rect_to_window(candidate, g.win_phys)?;
        }
    }
    Some(candidate)
}

/// 规范化物理像素光标矩形，支持 0 高度点矩形按字体高度/DPI 默认行高补齐。
/// 返回 `(规范化矩形, 是否进行了高度补齐)`。
pub(crate) fn normalize_caret_rect(
    phys: RECT,
    dpi: u32,
    font_height_px: Option<i32>,
    client_origin: Option<POINT>,
    on_monitor: impl Fn(POINT) -> bool,
) -> Option<(RECT, bool)> {
    if phys.right < phys.left || phys.bottom < phys.top {
        return None;
    }
    let w = phys.right - phys.left;
    let h = phys.bottom - phys.top;
    // 拒收屏幕原点假点 (0,0,0,0)/(0,0,1,0)/(0,0,2,2)，但保留真有行高 (h>2) 的左上角输入框
    if phys.left == 0 && phys.top == 0 && w <= 2 && h <= 2 {
        return None;
    }
    // 拒收窗口化游戏把未初始化客户区 (0,0) 转成屏幕坐标的假点
    if h < 4 && w <= 2 && client_origin == Some(POINT {
        x: phys.left,
        y: phys.top,
    }) {
        return None;
    }
    if !on_monitor(POINT {
        x: phys.left,
        y: phys.top,
    }) {
        return None;
    }
    let right = phys.right.max(phys.left + 2);
    let (bottom, padded) = if h < 4 {
        let pad_h = font_height_px
            .filter(|&fh| (10..=96).contains(&fh))
            .unwrap_or_else(|| default_line_height_px(dpi));
        (phys.top + pad_h, true)
    } else {
        (phys.bottom, false)
    };
    Some((
        RECT {
            left: phys.left,
            top: phys.top,
            right,
            bottom,
        },
        padded,
    ))
}

pub(crate) fn extract_candidate_client_rect(form: &CANDIDATEFORM, dpi: u32) -> Option<RECT> {
    let style = form.dwStyle;
    if style == CFS_DEFAULT {
        return None;
    }
    let mask = CFS_CANDIDATEPOS | CFS_EXCLUDE;
    if (style & mask) == 0 {
        return None;
    }
    let pt = form.ptCurrentPos;
    let pt_nonzero = pt.x != 0 || pt.y != 0;
    if (style & CFS_EXCLUDE) != 0 {
        let rc = form.rcArea;
        let h = rc.bottom - rc.top;
        let max_h = default_line_height_px(dpi) * 4;
        let not_zero_rect = !(rc.left == 0 && rc.top == 0 && rc.right == 0 && rc.bottom == 0);
        if rc.right >= rc.left && not_zero_rect && (4..=max_h).contains(&h) {
            let left = if pt_nonzero { pt.x } else { rc.left };
            return Some(RECT {
                left,
                top: rc.top,
                right: left,
                bottom: rc.bottom,
            });
        }
        return pt_nonzero.then_some(RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x,
            bottom: pt.y,
        });
    }
    if (style & CFS_CANDIDATEPOS) != 0 && pt_nonzero {
        return Some(RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x,
            bottom: pt.y,
        });
    }
    None
}

pub(crate) fn extract_composition_client_rect(form: &COMPOSITIONFORM, dpi: u32) -> Option<RECT> {
    let style = form.dwStyle;
    if style == CFS_DEFAULT {
        return None;
    }
    let mask = CFS_FORCE_POSITION | CFS_POINT | CFS_RECT;
    if (style & mask) == 0 {
        return None;
    }
    let pt = form.ptCurrentPos;
    let pt_nonzero = pt.x != 0 || pt.y != 0;
    if (style & (CFS_FORCE_POSITION | CFS_POINT)) != 0 || pt_nonzero {
        return pt_nonzero.then_some(RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x,
            bottom: pt.y,
        });
    }
    if (style & CFS_RECT) != 0 {
        let rc = form.rcArea;
        if rc.right < rc.left || rc.bottom < rc.top || (rc.left == 0 && rc.top == 0) {
            return None;
        }
        let h = rc.bottom - rc.top;
        let max_h = default_line_height_px(dpi) * 2;
        if (4..=max_h).contains(&h) {
            return Some(RECT {
                left: rc.left,
                top: rc.top,
                right: rc.left,
                bottom: rc.bottom,
            });
        }
        return Some(RECT {
            left: rc.left,
            top: rc.top,
            right: rc.left,
            bottom: rc.top,
        });
    }
    None
}

fn imm_font_height_phys(hwnd: HWND, himc: HIMC) -> Option<i32> {
    let mut lf = LOGFONTW::default();
    if !unsafe { ImmGetCompositionFontW(himc, &mut lf) }.as_bool() {
        return None;
    }
    let raw_h_u = lf.lfHeight.unsigned_abs();
    if raw_h_u == 0 || raw_h_u > 256 {
        return None;
    }
    let raw_h = raw_h_u as i32;
    let mut origin = POINT { x: 0, y: 0 };
    let mut bottom = POINT { x: 0, y: raw_h };
    if unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool()
        && unsafe { ClientToScreen(hwnd, &mut bottom) }.as_bool()
    {
        let mapped = to_physical_rect(
            hwnd,
            RECT {
                left: origin.x,
                top: origin.y,
                right: origin.x + 1,
                bottom: bottom.y,
            },
        );
        let phys_h = mapped.bottom - mapped.top;
        if (10..=96).contains(&phys_h) {
            return Some(phys_h);
        }
    }
    None
}

fn intersect_rect(a: RECT, b: RECT) -> Option<RECT> {
    let left = a.left.max(b.left);
    let top = a.top.max(b.top);
    let right = a.right.min(b.right);
    let bottom = a.bottom.min(b.bottom);
    if right > left && bottom > top {
        Some(RECT {
            left,
            top,
            right,
            bottom,
        })
    } else {
        None
    }
}

/// 第 5 级终极兜底：窗口与显示器 rcWork 交集底部居中偏上（绝不钉死左下角）。
pub(crate) fn compute_window_fallback_rect(
    win_phys: RECT,
    monitor_work: Option<RECT>,
    dpi: u32,
) -> (CaretRectMsg, bool) {
    let mut work_clip = false;
    let eff = match monitor_work.and_then(|w| intersect_rect(win_phys, w)) {
        Some(inter) if (inter.right - inter.left) >= 100 && (inter.bottom - inter.top) >= 100 => {
            work_clip = true;
            inter
        }
        _ => win_phys,
    };
    let line_h = scale_dip(24, dpi);
    let approx_cand_w = scale_dip(420, dpi);
    let margin_x = scale_dip(24, dpi);
    let eff_w = (eff.right - eff.left).max(1);
    let eff_h = (eff.bottom - eff.top).max(1);

    let offset_x = ((eff_w - approx_cand_w) / 2)
        .max(margin_x)
        .min((eff_w - margin_x).max(0));
    let left = eff.left + offset_x;

    let bottom_offset = scale_dip(80, dpi).min(eff_h / 4);
    let mut bottom = (eff.bottom - bottom_offset).max(eff.top + line_h);
    let top = (bottom - line_h).max(eff.top);
    bottom = bottom.max(top + line_h);

    (
        CaretRectMsg {
            left,
            top,
            right: left + 2,
            bottom,
            flags: CARET_FLAG_FALLBACK,
        },
        work_clip,
    )
}

fn log_caret_resolved(
    tier: &str,
    sub: &str,
    hwnd: HWND,
    dpi: u32,
    raw: RECT,
    rc: CaretRectMsg,
    retry: bool,
) {
    if diag::is_enabled() {
        diag::log_event(
            "caret_rect_resolved",
            &format!(
                "tier={tier} sub={sub} hwnd=0x{:x} dpi={dpi} raw={},{},{},{} phys={},{},{},{} flags=0x{:02x} retry={}",
                hwnd.0 as usize,
                raw.left,
                raw.top,
                raw.right,
                raw.bottom,
                rc.left,
                rc.top,
                rc.right,
                rc.bottom,
                rc.flags,
                u8::from(retry),
            ),
        );
    }
}

/// 仅在 `ITfEditSession` 内执行的纯 TSF 光标探测（L1 `GetTextExt` / L2 `ShiftStart(-1)`）。
/// 严禁在此函数内调用任何 IMM32 API。
pub fn probe_tsf_caret_rect(
    ctx: &ITfContext,
    ec: u32,
    comp: Option<&ITfComposition>,
) -> TsfCaretProbe {
    let mut need_retry_nolayout = false;
    let view = unsafe { ctx.GetActiveView().ok() };
    let view_hwnd = view
        .as_ref()
        .and_then(|v| unsafe { v.GetWnd().ok() })
        .unwrap_or_default();
    let geo = view_window_geo(view_hwnd);
    let client_origin = geo
        .as_ref()
        .map(|g| g.client_origin_phys)
        .or_else(|| client_origin_physical(view_hwnd));

    if let Some(v) = view.as_ref() {
        let range = comp
            .and_then(|c| unsafe { c.GetRange().ok() })
            .or_else(|| current_selection_range(ctx, ec));
        if let Some(r) = range {
            let caret_range = match unsafe { r.Clone() } {
                Ok(cloned) if unsafe { cloned.Collapse(ec, TF_ANCHOR_END) }.is_ok() => cloned,
                _ => r,
            };
            let mut rc = RECT::default();
            let mut clipped = BOOL(0);
            match unsafe { v.GetTextExt(ec, &caret_range, &mut rc, &mut clipped) } {
                Ok(()) => {
                    let is_clipped = clipped.as_bool();
                    let mapped = to_physical_rect(view_hwnd, rc);
                    if let Some(candidate) = resolve_tsf_candidate_rect(
                        rc,
                        mapped,
                        is_clipped,
                        geo.as_ref(),
                        |raw_rc| client_rect_to_physical(view_hwnd, raw_rc),
                    ) {
                        let dpi = effective_dpi_for_point(
                            view_hwnd,
                            POINT {
                                x: candidate.left,
                                y: candidate.top,
                            },
                        );
                        if let Some((norm, padded)) = normalize_caret_rect(
                            candidate,
                            dpi,
                            None,
                            client_origin,
                            point_on_any_monitor,
                        ) {
                            return TsfCaretProbe::Hit {
                                rc: CaretRectMsg {
                                    left: norm.left,
                                    top: norm.top,
                                    right: norm.right,
                                    bottom: norm.bottom,
                                    flags: 0,
                                },
                                tier: "tsf_text_ext",
                                pt_padded: padded,
                                clipped: is_clipped,
                                raw: rc,
                                view_hwnd: view_hwnd.0 as isize,
                                dpi,
                            };
                        }
                    }

                    // L2：空 range 返回假点或越界时，ShiftStart(-1) 取前一字符右边缘
                    if let Ok(prev_r) = unsafe { caret_range.Clone() } {
                        let mut shifted = 0i32;
                        let _ = unsafe { prev_r.ShiftStart(ec, -1, &mut shifted, std::ptr::null()) };
                        if shifted != 0 {
                            let mut prc = RECT::default();
                            let mut pclipped = BOOL(0);
                            if unsafe { v.GetTextExt(ec, &prev_r, &mut prc, &mut pclipped) }.is_ok()
                            {
                                let p_is_clipped = pclipped.as_bool();
                                let pmapped = to_physical_rect(view_hwnd, prc);
                                if let Some(pcand) = resolve_tsf_candidate_rect(
                                    prc,
                                    pmapped,
                                    p_is_clipped,
                                    geo.as_ref(),
                                    |raw_rc| client_rect_to_physical(view_hwnd, raw_rc),
                                ) {
                                    let edge_x = if p_is_clipped {
                                        if let Some(g) = geo.as_ref() {
                                            pcand
                                                .right
                                                .min((g.win_phys.right - 2).max(g.win_phys.left))
                                        } else {
                                            pcand.right
                                        }
                                    } else {
                                        pcand.right
                                    };
                                    let edge_rc = RECT {
                                        left: edge_x,
                                        top: pcand.top,
                                        right: edge_x + 2,
                                        bottom: pcand.bottom,
                                    };
                                    let dpi = effective_dpi_for_point(
                                        view_hwnd,
                                        POINT {
                                            x: edge_rc.left,
                                            y: edge_rc.top,
                                        },
                                    );
                                    if let Some((norm, padded)) = normalize_caret_rect(
                                        edge_rc,
                                        dpi,
                                        None,
                                        client_origin,
                                        point_on_any_monitor,
                                    ) {
                                        return TsfCaretProbe::Hit {
                                            rc: CaretRectMsg {
                                                left: norm.left,
                                                top: norm.top,
                                                right: norm.right,
                                                bottom: norm.bottom,
                                                flags: CARET_FLAG_FALLBACK,
                                            },
                                            tier: "tsf_prev_char",
                                            pt_padded: padded,
                                            clipped: p_is_clipped,
                                            raw: prc,
                                            view_hwnd: view_hwnd.0 as isize,
                                            dpi,
                                        };
                                    }
                                }
                            }
                        }
                    }
                }
                Err(e) if e.code() == TF_E_NOLAYOUT => {
                    need_retry_nolayout = true;
                }
                Err(_) => {}
            }
        }
    }

    TsfCaretProbe::Miss {
        view_hwnd: view_hwnd.0 as isize,
        need_retry_nolayout,
    }
}

fn push_unique_hwnd(out: &mut [HWND; 4], len: &mut usize, hwnd: HWND) {
    if hwnd.0.is_null() || *len >= out.len() {
        return;
    }
    if out[..*len].iter().any(|h| h.0 == hwnd.0) {
        return;
    }
    out[*len] = hwnd;
    *len += 1;
}

fn probe_imm32_for_hwnd(hwnd: HWND) -> Option<(CaretRectMsg, &'static str, String, RECT, u32)> {
    let guard = ImmContextGuard::acquire(hwnd)?;
    let font_h = imm_font_height_phys(hwnd, guard.himc);
    let mut client_rc = RECT::default();
    let has_client = unsafe { GetClientRect(hwnd, &mut client_rc) }.is_ok();
    let win_dpi = {
        let wd = unsafe { GetDpiForWindow(hwnd) };
        if wd > 0 {
            wd.clamp(96, 480)
        } else {
            96
        }
    };

    // L3a：优先 CandidateWindow (slot 0..4)
    for slot in 0u32..4 {
        let mut form = CANDIDATEFORM::default();
        if unsafe { ImmGetCandidateWindow(guard.himc, slot, &mut form) }.as_bool() {
            if let Some(raw) = extract_candidate_client_rect(&form, win_dpi) {
                if !has_client || point_in_client_slack(raw, client_rc, CLIENT_SLACK_PX) {
                    if let Some(phys) = client_rect_to_physical(hwnd, raw) {
                        let dpi = effective_dpi_for_point(
                            hwnd,
                            POINT {
                                x: phys.left,
                                y: phys.top,
                            },
                        );
                        if let Some((norm, _)) =
                            normalize_caret_rect(phys, dpi, font_h, None, point_on_any_monitor)
                        {
                            return Some((
                                CaretRectMsg {
                                    left: norm.left,
                                    top: norm.top,
                                    right: norm.right,
                                    bottom: norm.bottom,
                                    flags: CARET_FLAG_FALLBACK,
                                },
                                "imm32_cand",
                                format!("style=0x{:x}_slot={slot}", form.dwStyle),
                                raw,
                                dpi,
                            ));
                        }
                    }
                }
            }
        }
    }

    // L3b：其次 CompositionWindow
    let mut comp_form = COMPOSITIONFORM::default();
    if unsafe { ImmGetCompositionWindow(guard.himc, &mut comp_form) }.as_bool() {
        if let Some(raw) = extract_composition_client_rect(&comp_form, win_dpi) {
            if !has_client || point_in_client_slack(raw, client_rc, CLIENT_SLACK_PX) {
                if let Some(phys) = client_rect_to_physical(hwnd, raw) {
                    let dpi = effective_dpi_for_point(
                        hwnd,
                        POINT {
                            x: phys.left,
                            y: phys.top,
                        },
                    );
                    if let Some((norm, _)) =
                        normalize_caret_rect(phys, dpi, font_h, None, point_on_any_monitor)
                    {
                        return Some((
                            CaretRectMsg {
                                left: norm.left,
                                top: norm.top,
                                right: norm.right,
                                bottom: norm.bottom,
                                flags: CARET_FLAG_FALLBACK,
                            },
                            "imm32_comp",
                            format!("style=0x{:x}", comp_form.dwStyle),
                            raw,
                            dpi,
                        ));
                    }
                }
            }
        }
    }

    None
}

fn monitor_work_for_hwnd(hwnd: HWND) -> Option<RECT> {
    let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if mon.is_invalid() {
        return None;
    }
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        Some(to_physical_rect(hwnd, mi.rcWork))
    } else {
        None
    }
}

fn primary_monitor_work() -> Option<RECT> {
    let mon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST) };
    if mon.is_invalid() {
        return None;
    }
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        Some(to_physical_rect(HWND::default(), mi.rcWork))
    } else {
        None
    }
}

/// 必须在 `ITfEditSession` 之外的 UI 线程调用：
/// - 命中 L1/L2 直接返回；
/// - 否则依次执行 L3 IMM32 纯读、L4 GetGUIThreadInfo.rcCaret、L5 窗口底部居中偏上兜底。
pub fn resolve_caret_on_ui_thread(probe: TsfCaretProbe) -> ResolvedCaret {
    match probe {
        TsfCaretProbe::Hit {
            rc,
            tier,
            pt_padded,
            clipped,
            raw,
            view_hwnd,
            dpi,
        } => {
            let sub = format!("pt_pad={}_clip={}", u8::from(pt_padded), u8::from(clipped));
            log_caret_resolved(tier, &sub, HWND(view_hwnd as *mut _), dpi, raw, rc, false);
            ResolvedCaret {
                rc,
                retry_nolayout: false,
                is_window_fallback: false,
            }
        }
        TsfCaretProbe::Miss {
            view_hwnd: view_hwnd_raw,
            need_retry_nolayout,
        } => {
            let view_hwnd = HWND(view_hwnd_raw as *mut _);
            let mut gti = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let has_gti = unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut gti) }.is_ok();

            let mut candidates = [HWND::default(); 4];
            let mut cand_len = 0usize;
            push_unique_hwnd(&mut candidates, &mut cand_len, view_hwnd);
            if has_gti {
                push_unique_hwnd(&mut candidates, &mut cand_len, gti.hwndFocus);
                push_unique_hwnd(&mut candidates, &mut cand_len, gti.hwndCaret);
            }
            if cand_len == 0 {
                push_unique_hwnd(&mut candidates, &mut cand_len, unsafe { GetFocus() });
            }

            // L3：IMM32 纯读（命中后 retry_nolayout 必须为 false，防旧 last_caret 覆盖与空转重试）
            for &hwnd in &candidates[..cand_len] {
                if let Some((rc, tier, sub, raw, dpi)) = probe_imm32_for_hwnd(hwnd) {
                    log_caret_resolved(tier, &sub, hwnd, dpi, raw, rc, false);
                    return ResolvedCaret {
                        rc,
                        retry_nolayout: false,
                        is_window_fallback: false,
                    };
                }
            }

            let nolayout_flag = if need_retry_nolayout {
                CARET_FLAG_NOLAYOUT
            } else {
                0
            };

            // L4：GetGUIThreadInfo(tid).rcCaret + ClientToScreen
            if has_gti {
                let caret_hwnd = if !gti.hwndCaret.0.is_null() {
                    gti.hwndCaret
                } else {
                    gti.hwndFocus
                };
                let grc = gti.rcCaret;
                let gw = grc.right - grc.left;
                let gh = grc.bottom - grc.top;
                let valid_gui_raw = !caret_hwnd.0.is_null()
                    && grc.right >= grc.left
                    && grc.bottom >= grc.top
                    && !(grc.left == 0 && grc.top == 0 && grc.right == 0 && grc.bottom == 0)
                    && !(grc.left == 0 && grc.top == 0 && gw <= 2 && gh <= 2);
                if valid_gui_raw {
                    if let Some(phys) = client_rect_to_physical(caret_hwnd, grc) {
                        let dpi = effective_dpi_for_point(
                            caret_hwnd,
                            POINT {
                                x: phys.left,
                                y: phys.top,
                            },
                        );
                        if let Some((norm, padded)) =
                            normalize_caret_rect(phys, dpi, None, None, point_on_any_monitor)
                        {
                            let rc = CaretRectMsg {
                                left: norm.left,
                                top: norm.top,
                                right: norm.right,
                                bottom: norm.bottom,
                                flags: CARET_FLAG_FALLBACK | nolayout_flag,
                            };
                            let sub = format!("pt_pad={}", u8::from(padded));
                            log_caret_resolved(
                                "gui_caret",
                                &sub,
                                caret_hwnd,
                                dpi,
                                grc,
                                rc,
                                need_retry_nolayout,
                            );
                            return ResolvedCaret {
                                rc,
                                retry_nolayout: need_retry_nolayout,
                                is_window_fallback: false,
                            };
                        }
                    }
                }
            }

            // L5：焦点窗口底部居中偏上兜底
            let fallback_hwnd = if !view_hwnd.0.is_null() {
                view_hwnd
            } else if has_gti && !gti.hwndFocus.0.is_null() {
                gti.hwndFocus
            } else {
                unsafe { GetFocus() }
            };
            let mut wrc = RECT::default();
            if !fallback_hwnd.0.is_null()
                && unsafe { GetWindowRect(fallback_hwnd, &mut wrc) }.is_ok()
            {
                let win_phys = to_physical_rect(fallback_hwnd, wrc);
                let dpi = effective_dpi_for_point(
                    fallback_hwnd,
                    POINT {
                        x: (win_phys.left + win_phys.right) / 2,
                        y: (win_phys.top + win_phys.bottom) / 2,
                    },
                );
                let work = monitor_work_for_hwnd(fallback_hwnd);
                let (mut rc, work_clip) = compute_window_fallback_rect(win_phys, work, dpi);
                rc.flags |= nolayout_flag;
                let sub = format!("work_clip={}", u8::from(work_clip));
                log_caret_resolved(
                    "win_fallback",
                    &sub,
                    fallback_hwnd,
                    dpi,
                    win_phys,
                    rc,
                    need_retry_nolayout,
                );
                return ResolvedCaret {
                    rc,
                    retry_nolayout: need_retry_nolayout,
                    is_window_fallback: true,
                };
            }

            if let Some(work) = primary_monitor_work() {
                let dpi = effective_dpi_for_point(
                    HWND::default(),
                    POINT {
                        x: (work.left + work.right) / 2,
                        y: (work.top + work.bottom) / 2,
                    },
                );
                let (mut rc, work_clip) = compute_window_fallback_rect(work, Some(work), dpi);
                rc.flags |= nolayout_flag;
                let sub = format!("work_clip={}", u8::from(work_clip));
                log_caret_resolved(
                    "screen_fallback",
                    &sub,
                    HWND::default(),
                    dpi,
                    work,
                    rc,
                    need_retry_nolayout,
                );
                return ResolvedCaret {
                    rc,
                    retry_nolayout: need_retry_nolayout,
                    is_window_fallback: true,
                };
            }

            let rc = CaretRectMsg {
                left: 200,
                top: 200,
                right: 202,
                bottom: 224,
                flags: CARET_FLAG_FALLBACK | nolayout_flag,
            };
            log_caret_resolved(
                "screen_fallback",
                "work_clip=0",
                HWND::default(),
                96,
                RECT::default(),
                rc,
                need_retry_nolayout,
            );
            ResolvedCaret {
                rc,
                retry_nolayout: need_retry_nolayout,
                is_window_fallback: true,
            }
        }
    }
}

fn read_range_utf16(range: &ITfRange, ec: u32, max_units: usize) -> Vec<u16> {
    let cap = max_units.min(512);
    let mut buf = vec![0u16; cap];
    let mut fetched = 0u32;
    if unsafe { range.GetText(ec, 0, &mut buf, &mut fetched) }.is_ok() {
        buf.truncate((fetched as usize).min(cap));
        buf
    } else {
        Vec::new()
    }
}

/// 预留原语 ⑤：安全读取当前选区及前后各最多 512 码元上下文
pub fn read_surrounding_text(
    ctx: &ITfContext,
    ec: u32,
    before_n: u32,
    after_n: u32,
) -> ReadSurroundingResp {
    let Some(sel_range) = current_selection_range(ctx, ec) else {
        return ReadSurroundingResp {
            status: OpStatus::Unsupported,
            flags: SURROUND_UNSUPPORTED,
            before: Vec::new(),
            selected: Vec::new(),
            after: Vec::new(),
        };
    };

    let mut flags = 0u8;
    let selected = read_range_utf16(&sel_range, ec, 512);
    if selected.len() >= 512 {
        flags |= SURROUND_TRUNCATED;
    }

    let bn = (before_n as usize).min(512) as i32;
    let mut before = Vec::new();
    if bn > 0 {
        if let Ok(br) = unsafe { sel_range.Clone() } {
            unsafe {
                let _ = br.Collapse(ec, TF_ANCHOR_START);
                let mut shifted = 0i32;
                let _ = br.ShiftStart(ec, -bn, &mut shifted, std::ptr::null());
                if shifted < 0 {
                    before = read_range_utf16(&br, ec, (-shifted) as usize);
                }
            }
        }
    }

    let an = (after_n as usize).min(512) as i32;
    let mut after = Vec::new();
    if an > 0 {
        if let Ok(ar) = unsafe { sel_range.Clone() } {
            unsafe {
                let _ = ar.Collapse(ec, TF_ANCHOR_END);
                let mut shifted = 0i32;
                let _ = ar.ShiftEnd(ec, an, &mut shifted, std::ptr::null());
                if shifted > 0 {
                    after = read_range_utf16(&ar, ec, shifted as usize);
                }
            }
        }
    }

    ReadSurroundingResp {
        status: OpStatus::Ok,
        flags,
        before,
        selected,
        after,
    }
}

/// 预留原语 ⑥：校验 expect_hash 后通过组字通道替换当前选区（兼容 CUAS 且可一步 Ctrl+Z 撤销）
pub fn replace_selection_checked(
    ctx: &ITfContext,
    ec: u32,
    sink: &ITfCompositionSink,
    comp_slot: &mut Option<ITfComposition>,
    expect_hash: u64,
    replacement: &[u16],
) -> OpStatus {
    // 若正在组字先结束，避免新旧组字重叠
    if let Some(comp) = comp_slot.take() {
        unsafe {
            let _ = comp.EndComposition(ec);
        }
    }

    let Some(sel_range) = current_selection_range(ctx, ec) else {
        return OpStatus::Unsupported;
    };
    let current = read_range_utf16(&sel_range, ec, 512);
    if expect_hash != 0 && hash_utf16(&current) != expect_hash {
        return OpStatus::HashMismatch;
    }

    let Ok(ctx_comp) = ctx.cast::<ITfContextComposition>() else {
        return OpStatus::Unsupported;
    };
    unsafe {
        let Ok(comp) = ctx_comp.StartComposition(ec, &sel_range, sink) else {
            return OpStatus::Failed;
        };
        let Ok(r) = comp.GetRange() else {
            let _ = comp.EndComposition(ec);
            return OpStatus::Failed;
        };
        if r.SetText(ec, 0, replacement).is_err() {
            let _ = comp.EndComposition(ec);
            return OpStatus::Failed;
        }
        set_caret_at_range_end(ctx, ec, &r);
        let _ = comp.EndComposition(ec);
    }
    OpStatus::Ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::Error;

    #[test]
    fn end_composition_result_classification() {
        let ok: Result<()> = Ok(());
        assert_eq!(
            classify_end_composition_result(&ok),
            EndCompositionOutcome::Ended
        );

        let nolock: Result<()> = Err(Error::from_hresult(TF_E_NOLOCK));
        assert_eq!(
            classify_end_composition_result(&nolock),
            EndCompositionOutcome::Retryable
        );

        let already_ended: Result<()> = Err(Error::from_hresult(E_FAIL));
        assert_eq!(
            classify_end_composition_result(&already_ended),
            EndCompositionOutcome::Ended
        );

        let mut empty_slot: Option<ITfComposition> = None;
        assert!(end_composition_keep_text(0, &mut empty_slot).is_ok());
    }

    #[test]
    fn default_line_height_scales_and_clamps_dpi() {
        assert_eq!(default_line_height_px(96), 24);
        assert_eq!(default_line_height_px(120), 30);
        assert_eq!(default_line_height_px(144), 36);
        assert_eq!(default_line_height_px(192), 48);
        assert_eq!(default_line_height_px(0), 24);
        assert_eq!(default_line_height_px(999), 120);
    }

    #[test]
    fn normalize_caret_rect_pads_zero_height_and_thin_points() {
        let always_on = |_| true;
        // 0 高点矩形按 DPI 补齐行高和 +2 宽度
        let (r, padded) = normalize_caret_rect(
            RECT {
                left: 500,
                top: 800,
                right: 500,
                bottom: 800,
            },
            144,
            None,
            None,
            always_on,
        )
        .unwrap();
        assert!(padded);
        assert_eq!(
            r,
            RECT {
                left: 500,
                top: 800,
                right: 502,
                bottom: 836,
            }
        );

        // 1px 占位点按字体高度补齐（若在 10..=96 内）
        let (r2, padded2) = normalize_caret_rect(
            RECT {
                left: 500,
                top: 800,
                right: 501,
                bottom: 801,
            },
            96,
            Some(28),
            None,
            always_on,
        )
        .unwrap();
        assert!(padded2);
        assert_eq!(r2.bottom - r2.top, 28);
        assert_eq!(r2.right - r2.left, 2);

        // 正常 20px 高矩形保持原高
        let (r3, padded3) = normalize_caret_rect(
            RECT {
                left: 100,
                top: 200,
                right: 110,
                bottom: 220,
            },
            192,
            Some(40),
            None,
            always_on,
        )
        .unwrap();
        assert!(!padded3);
        assert_eq!(r3.bottom - r3.top, 20);

        // 副屏负坐标 0 高点放行
        let (r4, padded4) = normalize_caret_rect(
            RECT {
                left: -800,
                top: 400,
                right: -800,
                bottom: 400,
            },
            96,
            None,
            None,
            always_on,
        )
        .unwrap();
        assert!(padded4);
        assert_eq!(r4.left, -800);
        assert_eq!(r4.bottom, 424);
    }

    #[test]
    fn normalize_caret_rect_rejects_fake_origin_inverted_and_offscreen() {
        let always_on = |_| true;
        for fake in [
            RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            RECT {
                left: 0,
                top: 0,
                right: 1,
                bottom: 0,
            },
            RECT {
                left: 0,
                top: 0,
                right: 2,
                bottom: 2,
            },
        ] {
            assert!(normalize_caret_rect(fake, 96, None, None, always_on).is_none());
        }

        // 有真实行高的左上角输入框不被误杀
        assert!(normalize_caret_rect(
            RECT {
                left: 0,
                top: 0,
                right: 2,
                bottom: 24,
            },
            96,
            None,
            None,
            always_on,
        )
        .is_some());

        // client_origin 命中的 0 高点被拒收
        assert!(normalize_caret_rect(
            RECT {
                left: 120,
                top: 80,
                right: 120,
                bottom: 80,
            },
            96,
            None,
            Some(POINT { x: 120, y: 80 }),
            always_on,
        )
        .is_none());

        // 倒置矩形被拒收
        assert!(normalize_caret_rect(
            RECT {
                left: 200,
                top: 200,
                right: 199,
                bottom: 220,
            },
            96,
            None,
            None,
            always_on,
        )
        .is_none());

        // 越界点被拒收
        assert!(normalize_caret_rect(
            RECT {
                left: -32000,
                top: -32000,
                right: -32000,
                bottom: -32000,
            },
            96,
            None,
            None,
            |_| false,
        )
        .is_none());
    }

    #[test]
    fn extract_candidate_client_rect_filters_styles_and_handles_exclude() {
        // CFS_DEFAULT 拒收
        let def = CANDIDATEFORM {
            dwStyle: CFS_DEFAULT,
            ptCurrentPos: POINT { x: 100, y: 200 },
            ..Default::default()
        };
        assert_eq!(extract_candidate_client_rect(&def, 96), None);

        // CFS_CANDIDATEPOS 零点拒收与有效点
        let cand_zero = CANDIDATEFORM {
            dwStyle: CFS_CANDIDATEPOS,
            ptCurrentPos: POINT { x: 0, y: 0 },
            ..Default::default()
        };
        assert_eq!(extract_candidate_client_rect(&cand_zero, 96), None);

        let cand_ok = CANDIDATEFORM {
            dwStyle: CFS_CANDIDATEPOS,
            ptCurrentPos: POINT { x: 300, y: 400 },
            ..Default::default()
        };
        assert_eq!(
            extract_candidate_client_rect(&cand_ok, 96),
            Some(RECT {
                left: 300,
                top: 400,
                right: 300,
                bottom: 400,
            })
        );

        // CFS_EXCLUDE 有效单行 rcArea 保留行高
        let exc_ok = CANDIDATEFORM {
            dwStyle: CFS_EXCLUDE,
            ptCurrentPos: POINT { x: 320, y: 400 },
            rcArea: RECT {
                left: 300,
                top: 400,
                right: 450,
                bottom: 428,
            },
            ..Default::default()
        };
        assert_eq!(
            extract_candidate_client_rect(&exc_ok, 96),
            Some(RECT {
                left: 320,
                top: 400,
                right: 320,
                bottom: 428,
            })
        );

        // CFS_EXCLUDE 超大 rcArea 回退 ptCurrentPos
        let exc_big = CANDIDATEFORM {
            dwStyle: CFS_EXCLUDE,
            ptCurrentPos: POINT { x: 320, y: 410 },
            rcArea: RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 500,
            },
            ..Default::default()
        };
        assert_eq!(
            extract_candidate_client_rect(&exc_big, 96),
            Some(RECT {
                left: 320,
                top: 410,
                right: 320,
                bottom: 410,
            })
        );

        // CFS_EXCLUDE pt==(0,0) 回退有效 rcArea
        let exc_zero_pt = CANDIDATEFORM {
            dwStyle: CFS_EXCLUDE,
            ptCurrentPos: POINT { x: 0, y: 0 },
            rcArea: RECT {
                left: 260,
                top: 700,
                right: 420,
                bottom: 726,
            },
            ..Default::default()
        };
        assert_eq!(
            extract_candidate_client_rect(&exc_zero_pt, 96),
            Some(RECT {
                left: 260,
                top: 700,
                right: 260,
                bottom: 726,
            })
        );
    }

    #[test]
    fn extract_composition_client_rect_filters_styles_and_large_rect() {
        let def = COMPOSITIONFORM {
            dwStyle: CFS_DEFAULT,
            ptCurrentPos: POINT { x: 100, y: 200 },
            ..Default::default()
        };
        assert_eq!(extract_composition_client_rect(&def, 96), None);

        for style in [CFS_POINT, CFS_FORCE_POSITION] {
            let zero = COMPOSITIONFORM {
                dwStyle: style,
                ptCurrentPos: POINT { x: 0, y: 0 },
                ..Default::default()
            };
            assert_eq!(extract_composition_client_rect(&zero, 96), None);

            let ok = COMPOSITIONFORM {
                dwStyle: style,
                ptCurrentPos: POINT { x: 250, y: 600 },
                ..Default::default()
            };
            assert_eq!(
                extract_composition_client_rect(&ok, 96),
                Some(RECT {
                    left: 250,
                    top: 600,
                    right: 250,
                    bottom: 600,
                })
            );
        }

        // CFS_RECT 有非零 pt 优先 pt
        let rect_with_pt = COMPOSITIONFORM {
            dwStyle: CFS_RECT,
            ptCurrentPos: POINT { x: 180, y: 520 },
            rcArea: RECT {
                left: 100,
                top: 500,
                right: 400,
                bottom: 530,
            },
        };
        assert_eq!(
            extract_composition_client_rect(&rect_with_pt, 96),
            Some(RECT {
                left: 180,
                top: 520,
                right: 180,
                bottom: 520,
            })
        );

        // CFS_RECT 零 pt + 单行 rcArea 保留高度
        let rect_line = COMPOSITIONFORM {
            dwStyle: CFS_RECT,
            ptCurrentPos: POINT { x: 0, y: 0 },
            rcArea: RECT {
                left: 100,
                top: 500,
                right: 400,
                bottom: 528,
            },
        };
        assert_eq!(
            extract_composition_client_rect(&rect_line, 96),
            Some(RECT {
                left: 100,
                top: 500,
                right: 100,
                bottom: 528,
            })
        );

        // CFS_RECT 零 pt + 超大 rcArea 退化为左上角点矩形
        let rect_big = COMPOSITIONFORM {
            dwStyle: CFS_RECT,
            ptCurrentPos: POINT { x: 0, y: 0 },
            rcArea: RECT {
                left: 100,
                top: 500,
                right: 900,
                bottom: 900,
            },
        };
        assert_eq!(
            extract_composition_client_rect(&rect_big, 96),
            Some(RECT {
                left: 100,
                top: 500,
                right: 100,
                bottom: 500,
            })
        );
    }

    #[test]
    fn window_fallback_rect_centers_bottom_and_triggers_above_popup() {
        let wrc = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        let (msg, work_clip) = compute_window_fallback_rect(wrc, Some(work), 96);
        assert!(work_clip);
        assert_eq!(msg.left, 750);
        assert_eq!(msg.top, 928);
        assert_eq!(msg.bottom, 952);
        assert!(msg.bottom + 24 + 74 + 14 > work.bottom);

        // 4K@192DPI
        let w4k = RECT {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2160,
        };
        let work4k = RECT {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2064,
        };
        let (m4k, wc4k) = compute_window_fallback_rect(w4k, Some(work4k), 192);
        assert!(wc4k);
        assert!(m4k.left >= work4k.left && m4k.right <= work4k.right);
        assert!(m4k.bottom > m4k.top && m4k.bottom <= work4k.bottom);

        // 副屏负坐标窗口
        let sec = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let (msec, wcsec) = compute_window_fallback_rect(sec, Some(sec), 96);
        assert!(wcsec);
        assert!(msec.left >= sec.left && msec.right <= sec.right);
        assert!(msec.bottom > msec.top && msec.bottom <= sec.bottom);

        // 极小窗口 300x140
        let tiny = RECT {
            left: 100,
            top: 100,
            right: 400,
            bottom: 240,
        };
        let (mtiny, _) = compute_window_fallback_rect(tiny, Some(tiny), 96);
        assert!(mtiny.left >= tiny.left && mtiny.right <= tiny.right);
        assert!(mtiny.top >= tiny.top && mtiny.bottom <= tiny.bottom);
        assert!(mtiny.bottom > mtiny.top);
    }

    #[test]
    fn tsf_clipped_clamp_and_client_coord_repair() {
        let geo = ViewWindowGeo {
            win_phys: RECT {
                left: 500,
                top: 200,
                right: 1780,
                bottom: 920,
            },
            client_origin_phys: POINT { x: 508, y: 230 },
            client_w: 1264,
            client_h: 682,
        };

        // 引擎误报客户区坐标 (100, 600, 100, 624)：不在窗口外扩 64px 内，但在客户区内 -> 平移复验命中
        let raw = RECT {
            left: 100,
            top: 600,
            right: 100,
            bottom: 624,
        };
        let fixed = resolve_tsf_candidate_rect(raw, raw, false, Some(&geo), |r| {
            Some(RECT {
                left: r.left + 508,
                top: r.top + 230,
                right: r.right + 508,
                bottom: r.bottom + 230,
            })
        })
        .unwrap();
        assert_eq!(
            fixed,
            RECT {
                left: 608,
                top: 830,
                right: 608,
                bottom: 854,
            }
        );

        // clipped=true 且部分越界 -> clamp 到视图窗口矩形内
        let clipped_rc = RECT {
            left: 1770,
            top: 900,
            right: 1800,
            bottom: 950,
        };
        let clamped =
            resolve_tsf_candidate_rect(clipped_rc, clipped_rc, true, Some(&geo), |_| None).unwrap();
        assert_eq!(
            clamped,
            RECT {
                left: 1770,
                top: 900,
                right: 1780,
                bottom: 920,
            }
        );

        // clipped=true 且完全越界 -> None
        let out_rc = RECT {
            left: 2000,
            top: 1000,
            right: 2010,
            bottom: 1024,
        };
        assert!(resolve_tsf_candidate_rect(out_rc, out_rc, true, Some(&geo), |_| None).is_none());

        // inclusive br 映射与 0 高度保持
        let scaled = apply_inclusive_br_mapping(
            RECT {
                left: 100,
                top: 200,
                right: 120,
                bottom: 220,
            },
            |p| {
                Some(POINT {
                    x: (p.x * 3) / 2,
                    y: (p.y * 3) / 2,
                })
            },
        );
        assert_eq!(
            scaled,
            RECT {
                left: 150,
                top: 300,
                right: 179,
                bottom: 329,
            }
        );

        // 窗口化游戏未初始化原点 (0,0,0,24) 严禁触发客户区平移洗白或放行到屏幕左上角
        let fake_origin_tall = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 24,
        };
        assert!(resolve_tsf_candidate_rect(
            fake_origin_tall,
            fake_origin_tall,
            false,
            Some(&geo),
            |r| Some(RECT {
                left: r.left + 508,
                top: r.top + 230,
                right: r.right + 508,
                bottom: r.bottom + 230,
            }),
        )
        .is_none());

        // 竖线光标 (w==0, h>0) 在 1.5x 与 2x 缩放下仍保留 DPI 缩放
        let caret_vline = RECT {
            left: 100,
            top: 200,
            right: 100,
            bottom: 220,
        };
        let vline_15 = apply_inclusive_br_mapping(caret_vline, |p| {
            Some(POINT {
                x: (p.x * 3) / 2,
                y: (p.y * 3) / 2,
            })
        });
        assert_eq!(
            vline_15,
            RECT {
                left: 150,
                top: 300,
                right: 150,
                bottom: 329,
            }
        );
        let vline_20 = apply_inclusive_br_mapping(caret_vline, |p| {
            Some(POINT {
                x: p.x * 2,
                y: p.y * 2,
            })
        });
        assert_eq!(
            vline_20,
            RECT {
                left: 200,
                top: 400,
                right: 200,
                bottom: 439,
            }
        );

        let pt_scaled = apply_inclusive_br_mapping(
            RECT {
                left: 100,
                top: 200,
                right: 100,
                bottom: 200,
            },
            |p| {
                Some(POINT {
                    x: p.x * 2,
                    y: p.y * 2,
                })
            },
        );
        assert_eq!(
            pt_scaled,
            RECT {
                left: 200,
                top: 400,
                right: 200,
                bottom: 400,
            }
        );
    }

    #[test]
    fn valid_dpi_context_accepts_unaware_handle_and_rejects_null() {
        use windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_UNAWARE;
        assert!(is_valid_dpi_context(DPI_AWARENESS_CONTEXT_UNAWARE));
        assert!(is_valid_dpi_context(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2));
        assert!(!is_valid_dpi_context(DPI_AWARENESS_CONTEXT(
            std::ptr::null_mut()
        )));
    }
}
