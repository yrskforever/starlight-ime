//! TSF 编辑会话（ITfEditSession）、组字/上屏、4 级光标矩形兜底、周边读取与选区安全替换

use std::cell::RefCell;

use starlight_protocol::{
    hash_utf16, CaretRectMsg, EditOp, OpStatus, ReadSurroundingResp, CARET_FLAG_FALLBACK,
    CARET_FLAG_NOLAYOUT, SURROUND_TRUNCATED, SURROUND_UNSUPPORTED,
};
use windows::core::{implement, Interface, Result};
use windows::Win32::Foundation::{BOOL, E_FAIL, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, MonitorFromPoint, MONITOR_DEFAULTTONULL};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::LogicalToPhysicalPointForPerMonitorDPI;
use windows::Win32::UI::TextServices::{
    ITfComposition, ITfCompositionSink, ITfContext, ITfContextComposition, ITfEditSession,
    ITfEditSession_Impl, ITfInsertAtSelection, ITfRange, TF_AE_END, TF_AE_NONE,
    TF_ANCHOR_END, TF_ANCHOR_START, TF_DEFAULT_SELECTION, TF_E_NOLAYOUT, TF_E_NOLOCK,
    TF_IAS_QUERYONLY, TF_SELECTION, TF_SELECTIONSTYLE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetGUIThreadInfo, GetWindowRect, GUITHREADINFO,
};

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

fn rect_on_any_monitor(rc: RECT) -> bool {
    if rc.right <= 0 && rc.bottom <= 0 && rc.left == 0 && rc.top == 0 {
        return false;
    }
    if (rc.right - rc.left) < 0 || (rc.bottom - rc.top) <= 0 {
        return false;
    }
    let pt = POINT {
        x: rc.left,
        y: rc.top,
    };
    unsafe { !MonitorFromPoint(pt, MONITOR_DEFAULTTONULL).is_invalid() }
}

fn to_physical_rect(hwnd: HWND, mut rc: RECT) -> RECT {
    if !hwnd.0.is_null() {
        unsafe {
            let mut tl = POINT {
                x: rc.left,
                y: rc.top,
            };
            let mut br = POINT {
                x: rc.right,
                y: rc.bottom,
            };
            if LogicalToPhysicalPointForPerMonitorDPI(hwnd, &mut tl).as_bool()
                && LogicalToPhysicalPointForPerMonitorDPI(hwnd, &mut br).as_bool()
            {
                rc.left = tl.x;
                rc.top = tl.y;
                rc.right = br.x;
                rc.bottom = br.y;
            }
        }
    }
    rc
}

/// 4 级光标屏幕物理坐标兜底链（兼容记事本 / VS Code / Chrome / Edge / 微信）
pub fn query_caret_rect(
    ctx: &ITfContext,
    ec: u32,
    comp: Option<&ITfComposition>,
) -> (CaretRectMsg, bool) {
    let mut need_retry_nolayout = false;
    let view = unsafe { ctx.GetActiveView().ok() };
    let view_hwnd = view
        .as_ref()
        .and_then(|v| unsafe { v.GetWnd().ok() })
        .unwrap_or_default();

    // 第 1 级：优先对折叠到尾部的光标范围调 ITfContextView::GetTextExt，避免整段多行组字锚点偏移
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
                    if !clipped.as_bool() {
                        let phys = to_physical_rect(view_hwnd, rc);
                        if rect_on_any_monitor(phys) {
                            return (
                                CaretRectMsg {
                                    left: phys.left,
                                    top: phys.top,
                                    right: phys.right.max(phys.left + 2),
                                    bottom: phys.bottom,
                                    flags: 0,
                                },
                                false,
                            );
                        }
                    }
                    // 第 2 级：空 range 返回 (0,0)/零高或被裁剪时，ShiftStart(-1) 取前一字符右边缘
                    if let Ok(prev_r) = unsafe { caret_range.Clone() } {
                        let mut shifted = 0i32;
                        let _ = unsafe { prev_r.ShiftStart(ec, -1, &mut shifted, std::ptr::null()) };
                        if shifted != 0 {
                            let mut prc = RECT::default();
                            let mut pclipped = BOOL(0);
                            if unsafe { v.GetTextExt(ec, &prev_r, &mut prc, &mut pclipped) }.is_ok()
                                && !pclipped.as_bool()
                            {
                                let pphys = to_physical_rect(view_hwnd, prc);
                                if rect_on_any_monitor(pphys) {
                                    return (
                                        CaretRectMsg {
                                            left: pphys.right,
                                            top: pphys.top,
                                            right: pphys.right + 2,
                                            bottom: pphys.bottom,
                                            flags: CARET_FLAG_FALLBACK,
                                        },
                                        false,
                                    );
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

    // 第 3 级：GetGUIThreadInfo(tid).rcCaret + ClientToScreen
    let mut gti = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut gti) }.is_ok() {
        let caret_hwnd = if !gti.hwndCaret.0.is_null() {
            gti.hwndCaret
        } else {
            gti.hwndFocus
        };
        if !caret_hwnd.0.is_null() && (gti.rcCaret.bottom > gti.rcCaret.top) {
            let mut tl = POINT {
                x: gti.rcCaret.left,
                y: gti.rcCaret.top,
            };
            let mut br = POINT {
                x: gti.rcCaret.right,
                y: gti.rcCaret.bottom,
            };
            unsafe {
                let _ = ClientToScreen(caret_hwnd, &mut tl);
                let _ = ClientToScreen(caret_hwnd, &mut br);
            }
            let phys = to_physical_rect(
                caret_hwnd,
                RECT {
                    left: tl.x,
                    top: tl.y,
                    right: br.x,
                    bottom: br.y,
                },
            );
            if rect_on_any_monitor(phys) {
                return (
                    CaretRectMsg {
                        left: phys.left,
                        top: phys.top,
                        right: phys.right.max(phys.left + 2),
                        bottom: phys.bottom,
                        flags: CARET_FLAG_FALLBACK
                            | if need_retry_nolayout { CARET_FLAG_NOLAYOUT } else { 0 },
                    },
                    need_retry_nolayout,
                );
            }
        }
    }

    // 第 4 级：焦点窗口左下角
    let fallback_hwnd = if !view_hwnd.0.is_null() {
        view_hwnd
    } else {
        gti.hwndFocus
    };
    let mut wrc = RECT::default();
    if !fallback_hwnd.0.is_null() && unsafe { GetWindowRect(fallback_hwnd, &mut wrc) }.is_ok() {
        let phys = to_physical_rect(fallback_hwnd, wrc);
        return (
            CaretRectMsg {
                left: phys.left + 24,
                top: (phys.bottom - 56).max(phys.top + 24),
                right: phys.left + 26,
                bottom: (phys.bottom - 32).max(phys.top + 48),
                flags: CARET_FLAG_FALLBACK
                    | if need_retry_nolayout { CARET_FLAG_NOLAYOUT } else { 0 },
            },
            need_retry_nolayout,
        );
    }

    (
        CaretRectMsg {
            left: 200,
            top: 200,
            right: 202,
            bottom: 224,
            flags: CARET_FLAG_FALLBACK | if need_retry_nolayout { CARET_FLAG_NOLAYOUT } else { 0 },
        },
        need_retry_nolayout,
    )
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
}
