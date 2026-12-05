//! 完整文档编辑模型（彻底修复 P0-03、P0-01、P0-02、P1-13、P1-16）：
//! - 任意位置光标、选区、范围替换、Undo/Redo、精确行范围（供 Mode 1/2 绑定票据）
//! - UTF-16 代理对合成（完整支持 `😀`、`𠮷` 等补充平面字符）
//! - Windows 原生剪贴板读写（支持 Ctrl+C/X/V 与 Mode 2 失效票据真复制）

use std::ops::Range;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};

const CF_UNICODETEXT_U32: u32 = 13;

#[derive(Clone, Debug)]
struct DocSnapshot {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct TextDoc {
    pub text: String,
    pub cursor: usize,
    pub anchor: Option<usize>,
    pub revision: u64,
    pub scroll_y: f32,
    /// 仅在输入/选区/光标移动后请求一次光标跟随，避免滚轮浏览长文时被强拉回光标（修复 P1 #8）
    pub follow_caret: bool,
    undo_stack: Vec<DocSnapshot>,
    redo_stack: Vec<DocSnapshot>,
}

impl TextDoc {
    pub fn new(initial: impl Into<String>) -> Self {
        let text = initial.into();
        let cursor = text.len();
        Self {
            text,
            cursor,
            anchor: None,
            revision: 1,
            scroll_y: 0.0,
            follow_caret: true,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn clamp_boundary(&self, idx: usize) -> usize {
        let mut i = idx.min(self.text.len());
        while i > 0 && !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        let a = self.anchor?;
        if a == self.cursor {
            None
        } else {
            Some(a.min(self.cursor)..a.max(self.cursor))
        }
    }

    pub fn selected_text(&self) -> Option<&str> {
        let r = self.selection()?;
        Some(&self.text[r])
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= 128 {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(DocSnapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        });
        self.redo_stack.clear();
    }

    pub fn set_cursor(&mut self, byte_idx: usize, keep_selection: bool) {
        let idx = self.clamp_boundary(byte_idx);
        if keep_selection {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = idx;
        self.follow_caret = true;
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    pub fn select_all(&mut self) {
        if !self.text.is_empty() {
            self.anchor = Some(0);
            self.cursor = self.text.len();
            self.follow_caret = true;
        }
    }

    pub fn prev_char_boundary(&self, idx: usize) -> usize {
        let idx = self.clamp_boundary(idx);
        if idx == 0 {
            return 0;
        }
        self.text[..idx]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    pub fn next_char_boundary(&self, idx: usize) -> usize {
        let idx = self.clamp_boundary(idx);
        if idx >= self.text.len() {
            return self.text.len();
        }
        let ch = self.text[idx..].chars().next().unwrap();
        idx + ch.len_utf8()
    }

    pub fn move_left(&mut self, shift: bool) {
        if !shift {
            if let Some(r) = self.selection() {
                self.cursor = r.start;
                self.anchor = None;
                self.follow_caret = true;
                return;
            }
        }
        let next = self.prev_char_boundary(self.cursor);
        self.set_cursor(next, shift);
    }

    pub fn move_right(&mut self, shift: bool) {
        if !shift {
            if let Some(r) = self.selection() {
                self.cursor = r.end;
                self.anchor = None;
                self.follow_caret = true;
                return;
            }
        }
        let next = self.next_char_boundary(self.cursor);
        self.set_cursor(next, shift);
    }

    pub fn move_home(&mut self, shift: bool) {
        let line_start = self.text[..self.cursor]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        self.set_cursor(line_start, shift);
    }

    pub fn move_end(&mut self, shift: bool) {
        let line_end = self.text[self.cursor..]
            .find('\n')
            .map(|i| self.cursor + i)
            .unwrap_or(self.text.len());
        self.set_cursor(line_end, shift);
    }

    pub fn insert_str(&mut self, s: &str) -> bool {
        if s.is_empty() {
            return false;
        }
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        self.push_undo();
        if let Some(r) = self.selection() {
            self.text.replace_range(r.clone(), &normalized);
            self.cursor = r.start + normalized.len();
            self.anchor = None;
        } else {
            self.text.insert_str(self.cursor, &normalized);
            self.cursor += normalized.len();
        }
        self.revision += 1;
        self.follow_caret = true;
        true
    }

    pub fn backspace(&mut self) -> bool {
        if let Some(r) = self.selection() {
            self.push_undo();
            self.text.replace_range(r.clone(), "");
            self.cursor = r.start;
            self.anchor = None;
            self.revision += 1;
            self.follow_caret = true;
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        let prev = self.prev_char_boundary(self.cursor);
        self.push_undo();
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.revision += 1;
        self.follow_caret = true;
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        if let Some(r) = self.selection() {
            self.push_undo();
            self.text.replace_range(r.clone(), "");
            self.cursor = r.start;
            self.anchor = None;
            self.revision += 1;
            self.follow_caret = true;
            return true;
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let next = self.next_char_boundary(self.cursor);
        self.push_undo();
        self.text.replace_range(self.cursor..next, "");
        self.revision += 1;
        self.follow_caret = true;
        true
    }

    pub fn replace_range(&mut self, range: Range<usize>, replacement: &str) -> bool {
        if range.start > range.end
            || range.end > self.text.len()
            || !self.text.is_char_boundary(range.start)
            || !self.text.is_char_boundary(range.end)
        {
            return false;
        }
        self.push_undo();
        self.text.replace_range(range.clone(), replacement);
        self.cursor = range.start + replacement.len();
        self.anchor = None;
        self.revision += 1;
        self.follow_caret = true;
        true
    }

    /// 返回 Mode 1 就地润色/翻译/续写绑定的目标字节范围（优先选区，否则当前光标所在非空行或当前行）
    pub fn target_inline_range(&self) -> Range<usize> {
        if let Some(r) = self.selection() {
            return r;
        }
        let start = self.text[..self.cursor]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let end = self.text[self.cursor..]
            .find('\n')
            .map(|i| self.cursor + i)
            .unwrap_or(self.text.len());
        start..end
    }

    pub fn undo(&mut self) -> bool {
        let Some(snap) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(DocSnapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        });
        self.text = snap.text;
        self.cursor = self.clamp_boundary(snap.cursor);
        self.anchor = snap.anchor.map(|a| self.clamp_boundary(a));
        self.revision += 1;
        self.follow_caret = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(snap) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(DocSnapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        });
        self.text = snap.text;
        self.cursor = self.clamp_boundary(snap.cursor);
        self.anchor = snap.anchor.map(|a| self.clamp_boundary(a));
        self.revision += 1;
        self.follow_caret = true;
        true
    }

    /// 将 UTF-16 码元偏移映射为 UTF-8 字节偏移（供 DirectWrite HitTestPoint / HitTestTextPosition 互转）
    pub fn utf16_offset_to_byte(text: &str, utf16_pos: usize) -> usize {
        let mut units = 0usize;
        for (byte_idx, ch) in text.char_indices() {
            if units >= utf16_pos {
                return byte_idx;
            }
            units += ch.len_utf16();
        }
        text.len()
    }

    pub fn byte_to_utf16_offset(text: &str, byte_idx: usize) -> usize {
        let clamped = byte_idx.min(text.len());
        text[..clamped].encode_utf16().count()
    }
}

/// UTF-16 代理对合成器（彻底解决 WM_CHAR 输入 `😀` / `𠮷` 丢字符问题）
#[derive(Default, Debug)]
pub struct SurrogateDecoder {
    high: Option<u16>,
}

impl SurrogateDecoder {
    pub fn push_utf16(&mut self, code_unit: u16) -> Option<char> {
        if (0xD800..=0xDBFF).contains(&code_unit) {
            self.high = Some(code_unit);
            return None;
        }
        if (0xDC00..=0xDFFF).contains(&code_unit) {
            if let Some(hi) = self.high.take() {
                let cp = 0x10000 + (((hi as u32 - 0xD800) << 10) | (code_unit as u32 - 0xDC00));
                return char::from_u32(cp);
            }
            return None;
        }
        self.high = None;
        char::from_u32(code_unit as u32)
    }
}

struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct GlobalLockGuard(HGLOBAL);
impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalUnlock(self.0);
        }
    }
}

struct HGlobalGuard(Option<HGLOBAL>);
impl HGlobalGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}
impl Drop for HGlobalGuard {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            unsafe {
                let _ = GlobalFree(h);
            }
        }
    }
}

/// 写剪贴板（修复 P2 #1：先分配并填完内存，再 EmptyClipboard；失败时 RAII 自动 GlobalFree 零泄漏）
pub fn clipboard_set_text(hwnd: HWND, text: &str) -> bool {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let Some(bytes) = wide.len().checked_mul(std::mem::size_of::<u16>()) else {
        return false;
    };
    unsafe {
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            return false;
        };
        let mut hguard = HGlobalGuard(Some(hmem));
        {
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                return false;
            }
            let _lock = GlobalLockGuard(hmem);
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        }
        if OpenClipboard(hwnd).is_err() {
            return false;
        }
        let _clip = ClipboardGuard;
        if EmptyClipboard().is_err() {
            return false;
        }
        if SetClipboardData(CF_UNICODETEXT_U32, HANDLE(hmem.0)).is_ok() {
            hguard.disarm(); // 所有权已移交系统剪贴板
            true
        } else {
            false
        }
    }
}

/// 读剪贴板（修复 P0 #1：严格使用 GlobalSize 界定合法 u16 边界，缺 NUL 终止符拒读，零越界 UB！）
pub fn clipboard_get_text(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return None;
        }
        let _clip = ClipboardGuard;
        let handle = GetClipboardData(CF_UNICODETEXT_U32).ok()?;
        let hmem = HGLOBAL(handle.0);
        let byte_size = GlobalSize(hmem);
        let max_u16 = (byte_size / std::mem::size_of::<u16>()).min(65_536);
        if max_u16 == 0 {
            return None;
        }
        let ptr = GlobalLock(hmem) as *const u16;
        if ptr.is_null() {
            return None;
        }
        let _lock = GlobalLockGuard(hmem);
        let full = std::slice::from_raw_parts(ptr, max_u16);
        let nul_pos = full.iter().position(|&c| c == 0)?;
        Some(String::from_utf16_lossy(&full[..nul_pos]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_middle_edit_selection_undo_and_surrogates() {
        let mut doc = TextDoc::new("第一行\n你好世界");
        assert_eq!(doc.target_inline_range(), "第一行\n".len()..doc.text.len());

        // 移动光标到「你」和「好」中间插入
        doc.move_left(false);
        doc.move_left(false);
        doc.move_left(false);
        doc.insert_str("可爱");
        assert_eq!(doc.text, "第一行\n你可爱好世界");

        // 选中「可爱」并替换
        doc.move_left(true);
        doc.move_left(true);
        assert_eq!(doc.selected_text(), Some("可爱"));
        doc.insert_str("超棒");
        assert_eq!(doc.text, "第一行\n你超棒好世界");

        // Undo 恢复
        assert!(doc.undo());
        assert_eq!(doc.text, "第一行\n你可爱好世界");
        assert!(doc.redo());
        assert_eq!(doc.text, "第一行\n你超棒好世界");

        // 末尾空行时，target_inline_range 精确落在空行而非误取上一行
        doc.move_end(false);
        doc.insert_str("\n");
        let r = doc.target_inline_range();
        assert_eq!(r, doc.text.len()..doc.text.len());

        // UTF-16 代理对合成（😀 = U+1F600 = 0xD83D 0xDE00）
        let mut dec = SurrogateDecoder::default();
        assert_eq!(dec.push_utf16(0xD83D), None);
        assert_eq!(dec.push_utf16(0xDE00), Some('😀'));
    }
}
