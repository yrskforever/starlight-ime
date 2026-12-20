//! Starlight IME 零依赖二进制 IPC 协议（TSF 极薄外壳 <-> Starlight UI Server）
//!
//! 帧结构（小端序）：
//!   [0..4)   len:   u32  — 整帧字节数（含 16B 头部），最大 MAX_FRAME_LEN (64 KiB)
//!   [4]      kind:  u8   — 消息类型（MsgKind）
//!   [5]      flags: u8   — 标志位（FLAG_RESPONSE = 0x01）
//!   [6..8)   ver:   u16  — 协议版本（PROTO_VERSION = 2）
//!   [8..12)  seq:   u32  — 请求序列号（应答原样回传）
//!   [12..16) ctx:   u32  — 当前 TSF 焦点上下文代际 ID（防焦点切换后错写）
//!   [16..len)       body — 载荷（字符串统一以 u32 码元数 + UTF-16LE 存储，TSF 侧零转码）

pub const PROTO_VERSION: u16 = 2;
pub const MIN_COMPAT_PROTO_VERSION: u16 = PROTO_VERSION;
pub const BUILD_ID: u64 = 0x2026_1220_0001;
pub const HEADER_LEN: usize = 16;
pub const MAX_FRAME_LEN: usize = 64 * 1024;
pub const MAX_EDIT_OPS: usize = 16;
pub const FLAG_RESPONSE: u8 = 0x01;

/// Starlight IME TSF Text Service 固定标识（x64 / x86 共用）
pub const CLSID_STARLIGHT_STR: &str = "{8B4F2C10-5E9A-4D73-9C41-7A2E6F8D3B19}";
pub const PROFILE_STARLIGHT_STR: &str = "{9C6A3D21-6F0B-4E84-AD52-8B3F709E4C2A}";
pub const CLSID_STARLIGHT_PARTS: (u32, u16, u16, [u8; 8]) = (
    0x8B4F2C10,
    0x5E9A,
    0x4D73,
    [0x9C, 0x41, 0x7A, 0x2E, 0x6F, 0x8D, 0x3B, 0x19],
);
pub const PROFILE_STARLIGHT_PARTS: (u32, u16, u16, [u8; 8]) = (
    0x9C6A3D21,
    0x6F0B,
    0x4E84,
    [0xAD, 0x52, 0x8B, 0x3F, 0x70, 0x9E, 0x4C, 0x2A],
);

pub const PIPE_PREFIX: &str = r"\\.\pipe\starlight-ime.";
pub const SERVER_MUTEX_NAME: &str = r"Local\StarlightIME.Server";
pub const LAUNCH_MUTEX_NAME: &str = r"Local\StarlightIME.LaunchGuard";

/// 修饰键位掩码（KeyEvent.mods）
pub const MOD_SHIFT: u8 = 0x01;
pub const MOD_CTRL: u8 = 0x02;
pub const MOD_ALT: u8 = 0x04;
pub const MOD_WIN: u8 = 0x08;
pub const MOD_CAPS: u8 = 0x10;

/// CaretRect 标志位
pub const CARET_FLAG_NOLAYOUT: u8 = 0x01;
pub const CARET_FLAG_FALLBACK: u8 = 0x02;

/// ReadSurroundingText 返回标志
pub const SURROUND_TRUNCATED: u8 = 0x01;
pub const SURROUND_UNSUPPORTED: u8 = 0x02;

/// 判断虚拟键 + Shift 是否对应中文全角标点键位（空码态/组字态共用同一权威表）：
/// - 不按 Shift：`, . ; ' [ ] \ ``（`0xC0` 不按 Shift → `·`）
/// - 按住 Shift：`? ! : " ( ) < > ^ _ $ ~`（`0xC0` 按 Shift → `～`）
pub fn is_cn_punct_key(vk: u16, shift: bool) -> bool {
    if shift {
        matches!(
            vk,
            0xBF | 0x31 | 0xBA | 0xDE | 0x39 | 0x30 | 0xBC | 0xBE | 0x36 | 0xBD | 0x34 | 0xC0
        )
    } else {
        matches!(vk, 0xBC | 0xBE | 0xBA | 0xDE | 0xDB | 0xDD | 0xDC | 0xC0)
    }
}

/// FNV-1a 64-bit UTF-16 切片哈希（用于 ReplaceSelection 写回前的选区一致性校验）
pub fn hash_utf16(units: &[u16]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &u in units {
        h ^= (u & 0xFF) as u64;
        h = h.wrapping_mul(0x100000001b3);
        h ^= (u >> 8) as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn hash_str_as_utf16(s: &str) -> u64 {
    let units: Vec<u16> = s.encode_utf16().collect();
    hash_utf16(&units)
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MsgKind {
    Hello = 0x01,
    Shutdown = 0x02,
    KeyEvent = 0x10,
    CaretRect = 0x11,
    Focus = 0x12,
    ClearSession = 0x13,
    SetComposition = 0x20,
    CommitText = 0x21,
    ReadSurroundingText = 0x22,
    ReplaceSelection = 0x23,
    SyncMode = 0x24,
    Unsupported = 0xFF,
}

impl MsgKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0x01 => Some(Self::Hello),
            0x02 => Some(Self::Shutdown),
            0x10 => Some(Self::KeyEvent),
            0x11 => Some(Self::CaretRect),
            0x12 => Some(Self::Focus),
            0x13 => Some(Self::ClearSession),
            0x20 => Some(Self::SetComposition),
            0x21 => Some(Self::CommitText),
            0x22 => Some(Self::ReadSurroundingText),
            0x23 => Some(Self::ReplaceSelection),
            0x24 => Some(Self::SyncMode),
            0xFF => Some(Self::Unsupported),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameHeader {
    pub len: u32,
    pub kind: u8,
    pub flags: u8,
    pub ver: u16,
    pub seq: u32,
    pub ctx: u32,
}

impl FrameHeader {
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[0..4].copy_from_slice(&self.len.to_le_bytes());
        out[4] = self.kind;
        out[5] = self.flags;
        out[6..8].copy_from_slice(&self.ver.to_le_bytes());
        out[8..12].copy_from_slice(&self.seq.to_le_bytes());
        out[12..16].copy_from_slice(&self.ctx.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < HEADER_LEN {
            return None;
        }
        let len = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
        if (len as usize) < HEADER_LEN || (len as usize) > MAX_FRAME_LEN {
            return None;
        }
        Some(Self {
            len,
            kind: bytes[4],
            flags: bytes[5],
            ver: u16::from_le_bytes(bytes[6..8].try_into().ok()?),
            seq: u32::from_le_bytes(bytes[8..12].try_into().ok()?),
            ctx: u32::from_le_bytes(bytes[12..16].try_into().ok()?),
        })
    }

    pub fn is_response(&self) -> bool {
        (self.flags & FLAG_RESPONSE) != 0
    }
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpStatus {
    Ok = 0,
    StaleContext = 1,
    HashMismatch = 2,
    Unsupported = 3,
    Failed = 4,
}

impl OpStatus {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Ok,
            1 => Self::StaleContext,
            2 => Self::HashMismatch,
            3 => Self::Unsupported,
            _ => Self::Failed,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EditOp {
    SetComposition { text: Vec<u16>, caret: u32 },
    CommitText { text: Vec<u16> },
    ClearComposition,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HelloReq {
    pub pid: u32,
    pub arch: u8, // 64 or 32
    pub is_appcontainer: bool,
    pub caps: u32,
    pub build_id: u64,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HelloResp {
    pub server_pid: u32,
    pub ascii_mode: bool,
    pub en_punct_mode: bool,
    pub build_id: u64,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct KeyEventReq {
    pub vk: u16,
    pub scan: u16,
    pub mods: u8,
    pub down: bool,
    pub repeat: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct KeyEventResp {
    pub eaten: bool,
    pub composing: bool,
    pub ascii_mode: bool,
    pub en_punct_mode: bool,
    pub ops: Vec<EditOp>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CaretRectMsg {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub flags: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FocusMsg {
    pub hwnd: u64,
    pub has_ctx: bool,
    pub input_scope: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SetCompositionPush {
    pub text: Vec<u16>,
    pub caret: u32,
    pub composing: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CommitTextPush {
    pub text: Vec<u16>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReadSurroundingReq {
    pub before_n: u32,
    pub after_n: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ReadSurroundingResp {
    pub status: OpStatus,
    pub flags: u8,
    pub before: Vec<u16>,
    pub selected: Vec<u16>,
    pub after: Vec<u16>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ReplaceSelectionReq {
    pub expect_hash: u64,
    pub text: Vec<u16>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct OpResultResp {
    pub status: OpStatus,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SyncModePush {
    pub ascii_mode: bool,
    pub en_punct_mode: bool,
}

// ── 轻量字节写入 / 读取器（零第三方依赖）──

pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn with_header(kind: MsgKind, is_resp: bool, seq: u32, ctx: u32) -> Self {
        let mut buf = Vec::with_capacity(64);
        buf.resize(HEADER_LEN, 0);
        let hdr = FrameHeader {
            len: HEADER_LEN as u32,
            kind: kind as u8,
            flags: if is_resp { FLAG_RESPONSE } else { 0 },
            ver: PROTO_VERSION,
            seq,
            ctx,
        };
        buf[..HEADER_LEN].copy_from_slice(&hdr.encode());
        Self { buf }
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    pub fn bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }
    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn utf16(&mut self, units: &[u16]) {
        self.u32(units.len() as u32);
        for &u in units {
            self.buf.extend_from_slice(&u.to_le_bytes());
        }
    }

    pub fn finish(mut self) -> Option<Vec<u8>> {
        if self.buf.len() > MAX_FRAME_LEN {
            return None;
        }
        let len = self.buf.len() as u32;
        self.buf[0..4].copy_from_slice(&len.to_le_bytes());
        Some(self.buf)
    }
}

pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(body: &'a [u8]) -> Self {
        Self { data: body, pos: 0 }
    }

    pub fn u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }
    pub fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    pub fn u16(&mut self) -> Option<u16> {
        let s = self.data.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_le_bytes(s.try_into().ok()?))
    }
    pub fn u32(&mut self) -> Option<u32> {
        let s = self.data.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_le_bytes(s.try_into().ok()?))
    }
    pub fn i32(&mut self) -> Option<i32> {
        let s = self.data.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(i32::from_le_bytes(s.try_into().ok()?))
    }
    pub fn u64(&mut self) -> Option<u64> {
        let s = self.data.get(self.pos..self.pos + 8)?;
        self.pos += 8;
        Some(u64::from_le_bytes(s.try_into().ok()?))
    }
    pub fn utf16(&mut self) -> Option<Vec<u16>> {
        let count = self.u32()? as usize;
        let byte_len = count.checked_mul(2)?;
        let end = self.pos.checked_add(byte_len)?;
        let s = self.data.get(self.pos..end)?;
        self.pos += byte_len;
        let mut out = Vec::with_capacity(count);
        for chunk in s.chunks_exact(2) {
            out.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        Some(out)
    }
}

// ── 编解码辅助函数 ──

pub fn encode_hello_req(seq: u32, ctx: u32, req: &HelloReq) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::Hello, false, seq, ctx);
    w.u32(req.pid);
    w.u8(req.arch);
    w.bool(req.is_appcontainer);
    w.u32(req.caps);
    w.u64(req.build_id);
    w.finish()
}
pub fn decode_hello_req(body: &[u8]) -> Option<HelloReq> {
    let mut r = Reader::new(body);
    let pid = r.u32()?;
    let arch = r.u8()?;
    let is_appcontainer = r.bool()?;
    let caps = r.u32()?;
    let build_id = r.u64().unwrap_or(0);
    Some(HelloReq {
        pid,
        arch,
        is_appcontainer,
        caps,
        build_id,
    })
}

pub fn encode_hello_resp(seq: u32, ctx: u32, resp: &HelloResp) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::Hello, true, seq, ctx);
    w.u32(resp.server_pid);
    w.bool(resp.ascii_mode);
    w.bool(resp.en_punct_mode);
    w.u64(resp.build_id);
    w.finish()
}
pub fn decode_hello_resp(body: &[u8]) -> Option<HelloResp> {
    let mut r = Reader::new(body);
    let server_pid = r.u32()?;
    let ascii_mode = r.bool()?;
    let en_punct_mode = r.bool().unwrap_or(ascii_mode);
    let build_id = r.u64().unwrap_or(0);
    Some(HelloResp {
        server_pid,
        ascii_mode,
        en_punct_mode,
        build_id,
    })
}

pub fn encode_shutdown(seq: u32) -> Option<Vec<u8>> {
    Writer::with_header(MsgKind::Shutdown, false, seq, 0).finish()
}

pub fn encode_key_req(seq: u32, ctx: u32, req: &KeyEventReq) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::KeyEvent, false, seq, ctx);
    w.u16(req.vk);
    w.u16(req.scan);
    w.u8(req.mods);
    w.bool(req.down);
    w.bool(req.repeat);
    w.finish()
}
pub fn decode_key_req(body: &[u8]) -> Option<KeyEventReq> {
    let mut r = Reader::new(body);
    Some(KeyEventReq {
        vk: r.u16()?,
        scan: r.u16()?,
        mods: r.u8()?,
        down: r.bool()?,
        repeat: r.bool()?,
    })
}

pub fn encode_key_resp(seq: u32, ctx: u32, resp: &KeyEventResp) -> Option<Vec<u8>> {
    if resp.ops.len() > MAX_EDIT_OPS {
        return None;
    }
    let mut w = Writer::with_header(MsgKind::KeyEvent, true, seq, ctx);
    w.bool(resp.eaten);
    w.bool(resp.composing);
    w.bool(resp.ascii_mode);
    w.u8(resp.ops.len() as u8);
    for op in &resp.ops {
        match op {
            EditOp::SetComposition { text, caret } => {
                w.u8(1);
                w.u32(*caret);
                w.utf16(text);
            }
            EditOp::CommitText { text } => {
                w.u8(2);
                w.utf16(text);
            }
            EditOp::ClearComposition => {
                w.u8(3);
            }
        }
    }
    // 尾部追加扩展字段：保证已加载旧版 v1 DLL 的运行中进程读完 ops 不错位
    w.bool(resp.en_punct_mode);
    w.finish()
}
pub fn decode_key_resp(body: &[u8]) -> Option<KeyEventResp> {
    let mut r = Reader::new(body);
    let eaten = r.bool()?;
    let composing = r.bool()?;
    let ascii_mode = r.bool()?;
    let count = r.u8()? as usize;
    if count > MAX_EDIT_OPS {
        return None;
    }
    let mut ops = Vec::with_capacity(count);
    for _ in 0..count {
        match r.u8()? {
            1 => {
                let caret = r.u32()?;
                let text = r.utf16()?;
                ops.push(EditOp::SetComposition { text, caret });
            }
            2 => {
                let text = r.utf16()?;
                ops.push(EditOp::CommitText { text });
            }
            3 => ops.push(EditOp::ClearComposition),
            _ => return None,
        }
    }
    let en_punct_mode = r.bool().unwrap_or(ascii_mode);
    Some(KeyEventResp {
        eaten,
        composing,
        ascii_mode,
        en_punct_mode,
        ops,
    })
}

pub fn encode_caret_rect(seq: u32, ctx: u32, msg: &CaretRectMsg) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::CaretRect, false, seq, ctx);
    w.i32(msg.left);
    w.i32(msg.top);
    w.i32(msg.right);
    w.i32(msg.bottom);
    w.u8(msg.flags);
    w.finish()
}
pub fn decode_caret_rect(body: &[u8]) -> Option<CaretRectMsg> {
    let mut r = Reader::new(body);
    Some(CaretRectMsg {
        left: r.i32()?,
        top: r.i32()?,
        right: r.i32()?,
        bottom: r.i32()?,
        flags: r.u8()?,
    })
}

pub fn encode_focus(seq: u32, ctx: u32, msg: &FocusMsg) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::Focus, false, seq, ctx);
    w.u64(msg.hwnd);
    w.bool(msg.has_ctx);
    w.u32(msg.input_scope);
    w.finish()
}
pub fn decode_focus(body: &[u8]) -> Option<FocusMsg> {
    let mut r = Reader::new(body);
    Some(FocusMsg {
        hwnd: r.u64()?,
        has_ctx: r.bool()?,
        input_scope: r.u32()?,
    })
}

pub fn encode_set_composition_push(seq: u32, ctx: u32, msg: &SetCompositionPush) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::SetComposition, false, seq, ctx);
    w.u32(msg.caret);
    w.bool(msg.composing);
    w.utf16(&msg.text);
    w.finish()
}
pub fn decode_set_composition_push(body: &[u8]) -> Option<SetCompositionPush> {
    let mut r = Reader::new(body);
    let caret = r.u32()?;
    let composing = r.bool()?;
    let text = r.utf16()?;
    Some(SetCompositionPush {
        text,
        caret,
        composing,
    })
}

pub fn encode_commit_push(seq: u32, ctx: u32, msg: &CommitTextPush) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::CommitText, false, seq, ctx);
    w.utf16(&msg.text);
    w.finish()
}
pub fn decode_commit_push(body: &[u8]) -> Option<CommitTextPush> {
    let mut r = Reader::new(body);
    Some(CommitTextPush { text: r.utf16()? })
}

pub fn encode_read_surrounding_req(seq: u32, ctx: u32, req: &ReadSurroundingReq) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::ReadSurroundingText, false, seq, ctx);
    w.u32(req.before_n);
    w.u32(req.after_n);
    w.finish()
}
pub fn decode_read_surrounding_req(body: &[u8]) -> Option<ReadSurroundingReq> {
    let mut r = Reader::new(body);
    Some(ReadSurroundingReq {
        before_n: r.u32()?,
        after_n: r.u32()?,
    })
}

pub fn encode_read_surrounding_resp(seq: u32, ctx: u32, resp: &ReadSurroundingResp) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::ReadSurroundingText, true, seq, ctx);
    w.u8(resp.status as u8);
    w.u8(resp.flags);
    w.utf16(&resp.before);
    w.utf16(&resp.selected);
    w.utf16(&resp.after);
    w.finish()
}
pub fn decode_read_surrounding_resp(body: &[u8]) -> Option<ReadSurroundingResp> {
    let mut r = Reader::new(body);
    Some(ReadSurroundingResp {
        status: OpStatus::from_u8(r.u8()?),
        flags: r.u8()?,
        before: r.utf16()?,
        selected: r.utf16()?,
        after: r.utf16()?,
    })
}

pub fn encode_replace_selection_req(seq: u32, ctx: u32, req: &ReplaceSelectionReq) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::ReplaceSelection, false, seq, ctx);
    w.u64(req.expect_hash);
    w.utf16(&req.text);
    w.finish()
}
pub fn decode_replace_selection_req(body: &[u8]) -> Option<ReplaceSelectionReq> {
    let mut r = Reader::new(body);
    Some(ReplaceSelectionReq {
        expect_hash: r.u64()?,
        text: r.utf16()?,
    })
}

pub fn encode_op_result(kind: MsgKind, seq: u32, ctx: u32, status: OpStatus) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(kind, true, seq, ctx);
    w.u8(status as u8);
    w.finish()
}
pub fn decode_op_result(body: &[u8]) -> Option<OpResultResp> {
    let mut r = Reader::new(body);
    Some(OpResultResp {
        status: OpStatus::from_u8(r.u8()?),
    })
}

pub fn encode_clear_session(seq: u32, ctx: u32) -> Option<Vec<u8>> {
    Writer::with_header(MsgKind::ClearSession, false, seq, ctx).finish()
}

pub fn encode_sync_mode(seq: u32, ctx: u32, msg: &SyncModePush) -> Option<Vec<u8>> {
    let mut w = Writer::with_header(MsgKind::SyncMode, false, seq, ctx);
    w.bool(msg.ascii_mode);
    w.bool(msg.en_punct_mode);
    w.finish()
}
pub fn decode_sync_mode(body: &[u8]) -> Option<SyncModePush> {
    let mut r = Reader::new(body);
    let ascii_mode = r.bool()?;
    let en_punct_mode = r.bool().unwrap_or(ascii_mode);
    Some(SyncModePush {
        ascii_mode,
        en_punct_mode,
    })
}

pub fn to_utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub fn from_utf16(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_primitives_and_reject_oversized() {
        let key_req = KeyEventReq {
            vk: 0x41,
            scan: 0x1E,
            mods: MOD_SHIFT,
            down: true,
            repeat: false,
        };
        let frame = encode_key_req(42, 7, &key_req).unwrap();
        let hdr = FrameHeader::decode(&frame).unwrap();
        assert_eq!(hdr.kind, MsgKind::KeyEvent as u8);
        assert_eq!(hdr.seq, 42);
        assert_eq!(hdr.ctx, 7);
        assert!(!hdr.is_response());
        assert_eq!(decode_key_req(&frame[HEADER_LEN..]).unwrap(), key_req);

        let key_resp = KeyEventResp {
            eaten: true,
            composing: true,
            ascii_mode: false,
            en_punct_mode: true,
            ops: vec![
                EditOp::SetComposition {
                    text: to_utf16("ni'hao"),
                    caret: 6,
                },
                EditOp::CommitText {
                    text: to_utf16("你好喵~"),
                },
            ],
        };
        let frame = encode_key_resp(42, 7, &key_resp).unwrap();
        let hdr = FrameHeader::decode(&frame).unwrap();
        assert!(hdr.is_response());
        assert_eq!(decode_key_resp(&frame[HEADER_LEN..]).unwrap(), key_resp);

        let sr = ReadSurroundingResp {
            status: OpStatus::Ok,
            flags: SURROUND_TRUNCATED,
            before: to_utf16("星光"),
            selected: to_utf16("汽水晴空"),
            after: to_utf16("输入法"),
        };
        let frame = encode_read_surrounding_resp(9, 3, &sr).unwrap();
        assert_eq!(decode_read_surrounding_resp(&frame[HEADER_LEN..]).unwrap(), sr);

        let h = hash_str_as_utf16("汽水晴空");
        let rep = ReplaceSelectionReq {
            expect_hash: h,
            text: to_utf16("汽水晴空 · 晶透立牌"),
        };
        let frame = encode_replace_selection_req(10, 3, &rep).unwrap();
        assert_eq!(decode_replace_selection_req(&frame[HEADER_LEN..]).unwrap(), rep);

        let clear = encode_clear_session(11, 3).unwrap();
        let chdr = FrameHeader::decode(&clear).unwrap();
        assert_eq!(chdr.kind, MsgKind::ClearSession as u8);
        assert_eq!(chdr.ctx, 3);

        let sm = SyncModePush {
            ascii_mode: true,
            en_punct_mode: true,
        };
        let smf = encode_sync_mode(12, 0, &sm).unwrap();
        let shdr = FrameHeader::decode(&smf).unwrap();
        assert_eq!(shdr.kind, MsgKind::SyncMode as u8);
        assert_eq!(shdr.ver, PROTO_VERSION);
        assert_eq!(decode_sync_mode(&smf[HEADER_LEN..]).unwrap(), sm);

        // 超长帧与畸形头部必须拒绝
        let huge = vec![0x41u16; MAX_FRAME_LEN];
        assert!(encode_commit_push(1, 1, &CommitTextPush { text: huge }).is_none());
        let bad_hdr = FrameHeader {
            len: (MAX_FRAME_LEN + 4) as u32,
            kind: MsgKind::CommitText as u8,
            flags: 0,
            ver: PROTO_VERSION,
            seq: 1,
            ctx: 1,
        }
        .encode();
        assert!(FrameHeader::decode(&bad_hdr).is_none());
    }

    #[test]
    fn roundtrip_hello_resp_and_mode_flags() {
        for (ascii_mode, en_punct_mode) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let resp = HelloResp {
                server_pid: 0xDEAD_BEEF,
                ascii_mode,
                en_punct_mode,
                build_id: BUILD_ID,
            };
            let frame = encode_hello_resp(5, 0, &resp).unwrap();
            let hdr = FrameHeader::decode(&frame).unwrap();
            assert!(hdr.is_response());
            assert_eq!(hdr.kind, MsgKind::Hello as u8);
            assert_eq!(hdr.ver, PROTO_VERSION);
            assert_eq!(decode_hello_resp(&frame[HEADER_LEN..]).unwrap(), resp);

            let push = SyncModePush {
                ascii_mode,
                en_punct_mode,
            };
            let frame = encode_sync_mode(6, 0, &push).unwrap();
            assert_eq!(decode_sync_mode(&frame[HEADER_LEN..]).unwrap(), push);
        }
    }

    #[test]
    fn hello_build_id_backward_compat_and_roundtrip() {
        let req = HelloReq {
            pid: 0x1234_5678,
            arch: 64,
            is_appcontainer: true,
            caps: 0x0F0F_00FF,
            build_id: BUILD_ID,
        };
        let frame = encode_hello_req(21, 9, &req).unwrap();
        let body = &frame[HEADER_LEN..];
        assert_eq!(decode_hello_req(body).unwrap(), req);
        assert_eq!(decode_hello_req(body).unwrap().build_id, BUILD_ID);
        let old_body = &body[..body.len() - 8];
        let old_req = decode_hello_req(old_body).expect("legacy HelloReq without build_id");
        assert_eq!(old_req.build_id, 0);
        assert_eq!(
            old_req,
            HelloReq {
                pid: req.pid,
                arch: req.arch,
                is_appcontainer: req.is_appcontainer,
                caps: req.caps,
                build_id: 0,
            }
        );

        let resp = HelloResp {
            server_pid: 0xDEAD_BEEF,
            ascii_mode: true,
            en_punct_mode: false,
            build_id: BUILD_ID,
        };
        let frame = encode_hello_resp(22, 9, &resp).unwrap();
        let body = &frame[HEADER_LEN..];
        assert_eq!(decode_hello_resp(body).unwrap(), resp);
        assert_eq!(decode_hello_resp(body).unwrap().build_id, BUILD_ID);
        let old_body = &body[..body.len() - 8];
        let old_resp = decode_hello_resp(old_body).expect("legacy HelloResp without build_id");
        assert_eq!(old_resp.build_id, 0);
        assert_eq!(
            old_resp,
            HelloResp {
                server_pid: resp.server_pid,
                ascii_mode: resp.ascii_mode,
                en_punct_mode: resp.en_punct_mode,
                build_id: 0,
            }
        );
        assert_eq!(MIN_COMPAT_PROTO_VERSION, PROTO_VERSION);
    }

    #[test]
    fn roundtrip_key_resp_en_punct_flag() {
        for en_punct_mode in [false, true] {
            let resp = KeyEventResp {
                eaten: true,
                composing: false,
                ascii_mode: !en_punct_mode,
                en_punct_mode,
                ops: vec![EditOp::ClearComposition],
            };
            let frame = encode_key_resp(77, 3, &resp).unwrap();
            let decoded = decode_key_resp(&frame[HEADER_LEN..]).unwrap();
            assert_eq!(decoded, resp);
            assert_eq!(decoded.en_punct_mode, en_punct_mode);
        }
    }

    #[test]
    fn is_cn_punct_key_covers_full_keymap() {
        for vk in [0xBC, 0xBE, 0xBA, 0xDE, 0xDB, 0xDD, 0xDC, 0xC0] {
            assert!(is_cn_punct_key(vk, false), "vk={vk:#x} shift=false");
        }
        for vk in [0xBF, 0x31, 0xBA, 0xDE, 0x39, 0x30, 0xBC, 0xBE, 0x36, 0xBD, 0x34, 0xC0] {
            assert!(is_cn_punct_key(vk, true), "vk={vk:#x} shift=true");
        }
        // 未映射的字母/空格/回车/标点键位不应触发
        for vk in [0x41, 0x20, 0x0D, 0xBD, 0x34, 0x36, 0xBF] {
            assert!(!is_cn_punct_key(vk, false), "vk={vk:#x} shift=false");
        }
        for vk in [0x41, 0x20, 0x0D, 0xDB, 0xDD, 0xDC, 0x32] {
            assert!(!is_cn_punct_key(vk, true), "vk={vk:#x} shift=true");
        }
        assert_eq!(PROTO_VERSION, 2);
    }

    #[test]
    fn reject_too_many_edit_ops_and_strict_primitives() {
        let ops: Vec<EditOp> = (0..=MAX_EDIT_OPS)
            .map(|_| EditOp::ClearComposition)
            .collect();
        let resp = KeyEventResp {
            eaten: true,
            composing: false,
            ascii_mode: false,
            en_punct_mode: false,
            ops,
        };
        // 17 个 op 编码必须拒绝（不再静默截断）
        assert!(encode_key_resp(1, 0, &resp).is_none());
        // 恰好 MAX_EDIT_OPS 个 op 仍可正常编解码
        let max_resp = KeyEventResp {
            ops: resp.ops[..MAX_EDIT_OPS].to_vec(),
            ..resp.clone()
        };
        let frame = encode_key_resp(1, 0, &max_resp).unwrap();
        assert_eq!(decode_key_resp(&frame[HEADER_LEN..]).unwrap(), max_resp);
        // 解码端同样拒绝 count > MAX_EDIT_OPS
        let mut body = Vec::new();
        body.push(0); // eaten
        body.push(0); // composing
        body.push(0); // ascii_mode
        body.push((MAX_EDIT_OPS + 1) as u8);
        assert!(decode_key_resp(&body).is_none());

        // bool 严格只接受 0 / 1
        assert_eq!(Reader::new(&[0]).bool(), Some(false));
        assert_eq!(Reader::new(&[1]).bool(), Some(true));
        assert_eq!(Reader::new(&[2]).bool(), None);
        assert_eq!(Reader::new(&[]).bool(), None);
        let mut bad_bool_body = frame[HEADER_LEN..].to_vec();
        bad_bool_body[0] = 2;
        assert!(decode_key_resp(&bad_bool_body).is_none());

        // 截断 UTF-16 必须拒绝
        let truncated = [2u8, 0, 0, 0, 0x41, 0x00];
        assert!(Reader::new(&truncated).utf16().is_none());
        assert!(decode_commit_push(&truncated).is_none());
        let odd_tail = [1u8, 0, 0, 0, 0x41];
        assert!(Reader::new(&odd_tail).utf16().is_none());
        let full = [1u8, 0, 0, 0, 0x41, 0x00];
        assert_eq!(Reader::new(&full).utf16(), Some(vec![0x41u16]));
    }

    #[test]
    fn reject_oversized_and_truncated_frames() {
        let huge = vec![0x41u16; MAX_FRAME_LEN];
        for text in [
            huge.clone(),
            vec![0x42u16; MAX_FRAME_LEN / 2],
        ] {
            assert!(encode_commit_push(1, 1, &CommitTextPush { text }).is_none());
        }
        // 载荷被截断到核心字段时解码必须返回 None；仅缺尾部可选扩展字节时向下兼容 v1
        let resp = KeyEventResp {
            eaten: true,
            composing: false,
            ascii_mode: false,
            en_punct_mode: true,
            ops: Vec::new(),
        };
        let frame = encode_key_resp(9, 0, &resp).unwrap();
        let body_no_ext = &frame[HEADER_LEN..frame.len() - 1];
        let v1_fallback = decode_key_resp(body_no_ext).expect("v1 prefix should remain decodable");
        assert_eq!(v1_fallback.en_punct_mode, v1_fallback.ascii_mode);
        for cut in 1..(frame.len() - HEADER_LEN).min(5) {
            let body = &frame[HEADER_LEN..frame.len() - 1 - cut];
            assert!(decode_key_resp(body).is_none());
        }
        // 验证旧版 v1 DLL 读取 v2 KeyEventResp 时 ops 字节偏移零错位
        let resp_with_op = KeyEventResp {
            eaten: true,
            composing: true,
            ascii_mode: false,
            en_punct_mode: false,
            ops: vec![EditOp::SetComposition {
                text: to_utf16("ni"),
                caret: 2,
            }],
        };
        let f2 = encode_key_resp(10, 1, &resp_with_op).unwrap();
        let b2 = &f2[HEADER_LEN..];
        assert_eq!(b2[0], 1); // eaten
        assert_eq!(b2[1], 1); // composing
        assert_eq!(b2[2], 0); // ascii_mode
        assert_eq!(b2[3], 1); // ops.len() 必须紧跟 ascii_mode（v1 偏移）！
        assert_eq!(decode_key_resp(b2).unwrap(), resp_with_op);
        let bad_len = FrameHeader {
            len: (HEADER_LEN as u32) - 1,
            kind: MsgKind::KeyEvent as u8,
            flags: 0,
            ver: PROTO_VERSION,
            seq: 0,
            ctx: 0,
        };
        assert!(FrameHeader::decode(&bad_len.encode()).is_none());
    }
}
