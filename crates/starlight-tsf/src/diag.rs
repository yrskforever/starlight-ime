//! 最小化诊断记录（默认关闭，绝不记录任何用户输入字符或文本）
//!
//! 启用方式（任一即可）：
//! - 环境变量 `STARLIGHT_TSF_DIAG=1`
//! - 存在文件 `%LOCALAPPDATA%\StarlightIME\diag.flag`
//!
//! 日志写入 `%LOCALAPPDATA%\StarlightIME\tsf_diag.log`，所有 I/O 错误静默忽略。

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use starlight_protocol::BUILD_ID;
use windows::Win32::System::Threading::GetCurrentThreadId;

const ENABLE_ENV: &str = "STARLIGHT_TSF_DIAG";
const CACHE_TTL: Duration = Duration::from_secs(2);
const DIAG_DIR_NAME: &str = "StarlightIME";
const FLAG_FILE_NAME: &str = "diag.flag";
const LOG_FILE_NAME: &str = "tsf_diag.log";

struct EnabledCache {
    checked_at: Instant,
    enabled: bool,
}

static ENABLED_CACHE: OnceLock<Mutex<EnabledCache>> = OnceLock::new();
static LOG_LOCK: Mutex<()> = Mutex::new(());
static MONO_EPOCH: OnceLock<Instant> = OnceLock::new();

fn diag_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    if base.is_empty() {
        return None;
    }
    Some(PathBuf::from(base).join(DIAG_DIR_NAME))
}

fn env_enabled() -> bool {
    std::env::var_os(ENABLE_ENV)
        .as_deref()
        .map(|v| v == OsStr::new("1"))
        .unwrap_or(false)
}

fn flag_file_exists() -> bool {
    diag_dir()
        .map(|dir| dir.join(FLAG_FILE_NAME).is_file())
        .unwrap_or(false)
}

fn compute_enabled() -> bool {
    env_enabled() || flag_file_exists()
}

/// 诊断日志是否启用；带 2 秒节流缓存，避免热路径频繁访问磁盘。
pub fn is_enabled() -> bool {
    let cache = ENABLED_CACHE.get_or_init(|| {
        Mutex::new(EnabledCache {
            checked_at: Instant::now(),
            enabled: compute_enabled(),
        })
    });
    let now = Instant::now();
    if let Ok(guard) = cache.lock() {
        if now.saturating_duration_since(guard.checked_at) < CACHE_TTL {
            return guard.enabled;
        }
    }
    let enabled = compute_enabled();
    if let Ok(mut guard) = cache.lock() {
        guard.checked_at = now;
        guard.enabled = enabled;
    }
    enabled
}

fn monotonic_ms() -> u64 {
    MONO_EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis() as u64
}

fn sanitize_field(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

/// 启用时向 `%LOCALAPPDATA%\StarlightIME\tsf_diag.log` 追加一行诊断记录；
/// 未启用立即返回，任何 I/O 错误静默忽略，绝不 panic。
pub fn log_event(event: &str, detail: &str) {
    if !is_enabled() {
        return;
    }
    let _ = (|| -> std::io::Result<()> {
        let Some(dir) = diag_dir() else {
            return Ok(());
        };
        fs::create_dir_all(&dir)?;
        let line = format!(
            "{} build={:x} pid={} tid={} event={} detail={}\n",
            monotonic_ms(),
            BUILD_ID,
            std::process::id(),
            unsafe { GetCurrentThreadId() },
            sanitize_field(event),
            sanitize_field(detail),
        );
        let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(LOG_FILE_NAME))?;
        file.write_all(line.as_bytes())
    })();
}
