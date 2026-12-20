use flate2::read::ZlibDecoder;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::assets::Expression;

const EMBEDDED_DICT_ZLIB: &[u8] = include_bytes!("../assets/dict.zlib");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SlashCommand {
    InsertDate,
    InsertTime,
    ToggleColorMode,
    OpenKaomoji,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateItem {
    pub text: String,
    /// 在原始组词字符串（字节）中消费的前缀长度
    pub consumed: usize,
    /// 若为斜杠指令直出，点击或按回车/数字时直接触发命令
    pub slash_cmd: Option<SlashCommand>,
}

#[derive(Clone, Debug)]
pub struct QueryResult {
    pub display_code: String,
    pub candidates: Vec<CandidateItem>,
    pub elapsed_us: f64,
    pub suggested_expr: Expression,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FuzzyConfig {
    pub zh_z: bool,
    pub ch_c: bool,
    pub sh_s: bool,
    pub l_n: bool,
    pub an_ang: bool,
    pub en_eng: bool,
    pub in_ing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoveWordOutcome {
    RemovedUserWord,
    DemotedSystemWord,
    NotFound,
}

const USER_DICT_MAX_ENTRIES: usize = 4000;
const STAGING_PAIRS_MAX_ENTRIES: usize = 512;
const FUZZY_MAX_VARIANTS: usize = 24;
const USER_DICT_DEBOUNCE: Duration = Duration::from_secs(2);
const USER_DICT_RETRY_COOLDOWN: Duration = Duration::from_secs(3);
const USER_DICT_FORCE_WAIT: Duration = Duration::from_secs(2);

const EN_HOT: &[(&str, &[&str])] = &[
    ("gemini", &["Gemini", "Gemini娘"]),
    ("opus", &["Opus 5.5"]),
    ("codex", &["Codex"]),
    ("github", &["GitHub"]),
    ("vscode", &["VS Code"]),
    ("python", &["Python"]),
    ("rust", &["Rust"]),
    ("windows", &["Windows"]),
    ("chrome", &["Chrome"]),
    ("claude", &["Claude"]),
    ("chatgpt", &["ChatGPT"]),
    ("deepseek", &["DeepSeek"]),
    ("ok", &["OK"]),
    ("hi", &["Hi"]),
    ("hello", &["Hello"]),
    ("ai", &["AI"]),
    ("api", &["API"]),
    ("ui", &["UI"]),
    ("bug", &["Bug"]),
    ("wifi", &["Wi-Fi"]),
    ("pdf", &["PDF"]),
    ("ppt", &["PPT"]),
    ("excel", &["Excel"]),
    ("word", &["Word"]),
];

const SUPPLEMENT_WORDS: &[(&str, &str, u32)] = &[
    ("bian di le", "变低了", 18_000),
    ("bian di", "变低", 30_000),
    ("bian gao", "变高", 29_000),
    ("bian kuai", "变快", 28_000),
    ("bian man", "变慢", 27_000),
    ("bian hao", "变好", 26_000),
    ("bian duo", "变多", 25_000),
    ("bian shao", "变少", 24_000),
    ("bian da", "变大", 23_000),
    ("bian xiao", "变小", 22_000),
    ("bian cha", "变差", 21_000),
    ("bian ka", "变卡", 20_000),
];

struct SaveJob {
    rev: u64,
    path: PathBuf,
    payload: String,
}

struct SaveWorker {
    tx: Option<Sender<SaveJob>>,
    handle: Option<JoinHandle<()>>,
    ack: Arc<(Mutex<u64>, Condvar)>,
}

fn write_user_dict_job_sync(path: &Path, rev: u64, payload: &str) -> bool {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("user_dict");
    let tmp = path.with_file_name(format!("{stem}.{}.{}.tmp", std::process::id(), rev));
    let written = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(payload.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    let replaced = replace_dict_file(&tmp, path);
    if !replaced {
        let _ = std::fs::remove_file(&tmp);
    }
    replaced
}

#[cfg(windows)]
fn replace_dict_file(tmp: &Path, dst: &Path) -> bool {
    if std::fs::rename(tmp, dst).is_ok() {
        return true;
    }
    if std::fs::remove_file(dst).is_ok() && std::fs::rename(tmp, dst).is_ok() {
        return true;
    }
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    let src: Vec<u16> = tmp
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MoveFileExW(
            PCWSTR(src.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .is_ok()
    }
}

#[cfg(not(windows))]
fn replace_dict_file(tmp: &Path, dst: &Path) -> bool {
    std::fs::rename(tmp, dst).is_ok()
}

pub struct ImeEngine {
    /// 词池：每个词只存一次（大幅降低堆分配与内存碎片，修复 P2-08）
    words: Vec<String>,
    word_to_id: HashMap<String, u32>,
    /// 词 -> 首选全拼（无空格无撇号），供 O(1) 规范化与系统词判定
    word_to_py: HashMap<String, String>,
    /// 词 -> 首选标准分音节拼音（空格分隔，如 "fang an" / "fan gan"）
    word_to_syllables: HashMap<String, String>,
    /// 完整拼音无空格串 -> 按频次降序排列的 (word_id, freq)
    exact: HashMap<String, Vec<(u32, u32)>>,
    /// 带音节边界索引（如 "fang'an" vs "fan'gan"）：严守手动分隔与 Viterbi 真实音节边界（修复 P1 #5）
    exact_delimited: HashMap<String, Vec<(u32, u32)>>,
    /// 简拼首字母串 -> 按频次降序排列的 (word_id, freq)
    initials: HashMap<String, Vec<(u32, u32)>>,
    /// 简拼首字母串 -> 对应的所有带音节边界完整拼音串（支持任意位置混合简拼，如 sda -> 十大/三大/四大，jtian -> 今天，nhao -> 你好）
    initials_py: HashMap<String, Vec<String>>,
    /// 全部合法单音节（已排序，用于前向最大匹配与前缀二分）
    syllables_sorted: Vec<String>,
    syllables_set: HashSet<String>,

    /// 个人持久化记忆词库：规范分音节拼音（空格分隔，如 "fang an"）或旧版无空格紧凑拼音
    /// -> [(词, 使用次数, 最近使用序号)]
    user_dict: HashMap<String, Vec<(String, u32, u64)>>,
    /// 紧凑拼音 -> 所有对应的 user_dict 键（用于精确/前缀查询与旧版兼容）
    user_compact_index: HashMap<String, Vec<String>>,
    user_tick: u64,
    user_path: Option<PathBuf>,
    /// 每次词库变更递增的修订号；saved_rev 仅在写盘+原子替换真正成功后推进
    user_rev: u64,
    saved_rev: Arc<AtomicU64>,
    last_save_attempt: Instant,
    last_submitted_rev: u64,
    save_worker: Option<SaveWorker>,
    /// 最近一次上屏记录（compact_py, spaced_py, text, time；用于 8 秒内连续选词自动造词学习）
    last_commit: Option<(String, String, String, Instant)>,
    /// 模糊音开关（默认全部关闭，不影响精确拼音）
    fuzzy: FuzzyConfig,
    /// 双词拼接暂存区：第 2 次确认同一组合才晋升入 user_dict
    staging_pairs: HashMap<(String, String), u32>,
    /// 轻量用户 Bigram：连续上屏词对计数
    user_bigrams: HashMap<(String, String), u32>,
    /// 被用户删除/沉底的系统词 (拼音, 词)，查询时沉底
    demoted_words: HashSet<(String, String)>,
}

fn default_user_dict_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let appdata = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join("StarlightIME").join("user_dict.tsv"))
}

fn local_date_time_strings() -> (String, String) {
    unsafe {
        let st = GetLocalTime();
        let date = format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay);
        let time = format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond);
        (date, time)
    }
}

impl ImeEngine {
    pub fn new() -> Self {
        let mut decoder = ZlibDecoder::new(EMBEDDED_DICT_ZLIB);
        let mut raw = String::new();
        decoder
            .read_to_string(&mut raw)
            .expect("decompress embedded rime-ice dict");

        let mut word_to_id: HashMap<String, u32> = HashMap::with_capacity(46_000);
        let mut words: Vec<String> = Vec::with_capacity(46_000);
        let mut word_best_py: Vec<(u32, String, String)> = Vec::with_capacity(46_000);
        let mut exact: HashMap<String, Vec<(u32, u32)>> = HashMap::with_capacity(34_000);
        let mut exact_delimited: HashMap<String, Vec<(u32, u32)>> = HashMap::with_capacity(34_000);
        let mut initials: HashMap<String, Vec<(u32, u32)>> = HashMap::with_capacity(11_000);
        let mut syllables_set: HashSet<String> = HashSet::with_capacity(512);

        let mut ingest = |py: &str, word: &str, freq: u32| {
            let word_id = if let Some(&id) = word_to_id.get(word) {
                id
            } else {
                let id = words.len() as u32;
                words.push(word.to_string());
                word_to_id.insert(word.to_string(), id);
                word_best_py.push((0, String::new(), String::new()));
                id
            };

            let mut joined = String::with_capacity(py.len());
            let mut delimited = String::with_capacity(py.len() + 4);
            let mut spaced = String::with_capacity(py.len() + 4);
            let mut init = String::with_capacity(8);
            let mut syl_count = 0usize;
            for syl in py.split(' ') {
                if syl.is_empty() {
                    continue;
                }
                if syl_count > 0 {
                    delimited.push('\'');
                    spaced.push(' ');
                }
                syl_count += 1;
                joined.push_str(syl);
                delimited.push_str(syl);
                spaced.push_str(syl);
                if let Some(ch) = syl.chars().next() {
                    init.push(ch);
                }
                syllables_set.insert(syl.to_string());
            }
            if joined.is_empty() {
                return;
            }
            if let Some(slot) = word_best_py.get_mut(word_id as usize) {
                if freq > slot.0
                    || (freq == slot.0 && (slot.1.is_empty() || joined.as_str() < slot.1.as_str()))
                {
                    slot.0 = freq;
                    slot.1 = joined.clone();
                    slot.2 = spaced;
                }
            }

            exact.entry(joined).or_default().push((word_id, freq));
            if syl_count >= 2 {
                exact_delimited
                    .entry(delimited)
                    .or_default()
                    .push((word_id, freq));
            }
            if syl_count >= 2 && init.len() <= 5 {
                initials.entry(init).or_default().push((word_id, freq));
            }
        };

        for line in raw.lines() {
            let mut parts = line.split('\t');
            let (Some(py), Some(word), Some(freq_s)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let freq: u32 = freq_s.parse().unwrap_or(1);
            ingest(py, word, freq);
        }
        for &(py, word, freq) in SUPPLEMENT_WORDS {
            ingest(py, word, freq);
        }

        // 先全量按频次排序并去重，再截断 Top-K，彻底消除输入文件顺序依赖（修复 P2-08）
        fn dedup_sort_truncate(list: &mut Vec<(u32, u32)>, limit: usize) {
            list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let mut seen = HashSet::with_capacity(list.len().min(limit));
            list.retain(|(id, _)| seen.insert(*id));
            list.truncate(limit);
        }

        for list in exact.values_mut() {
            dedup_sort_truncate(list, 180);
        }
        for list in exact_delimited.values_mut() {
            dedup_sort_truncate(list, 48);
        }
        for list in initials.values_mut() {
            dedup_sort_truncate(list, 36);
        }

        // 建立「首字母串 -> 完整带界拼音串」倒排表，微秒级支持任意位置混合简拼（sda / jtian / nhao / zhguo / zmban）
        let mut initials_py: HashMap<String, Vec<String>> = HashMap::with_capacity(initials.len());
        for delim in exact_delimited.keys() {
            let mut key = String::with_capacity(6);
            let mut count = 0usize;
            for syl in delim.split('\'') {
                if let Some(ch) = syl.chars().next() {
                    key.push(ch);
                    count += 1;
                }
            }
            if (2..=5).contains(&count) {
                initials_py.entry(key).or_default().push(delim.clone());
            }
        }
        // 预排序 initials_py 桶：按该带界拼音的最高词频降序，命中后直接靠前返回（提升前缀/简拼速度）
        for bucket in initials_py.values_mut() {
            bucket.sort_by(|a, b| {
                let fa = exact_delimited
                    .get(a)
                    .and_then(|l| l.first())
                    .map_or(0, |x| x.1);
                let fb = exact_delimited
                    .get(b)
                    .and_then(|l| l.first())
                    .map_or(0, |x| x.1);
                fb.cmp(&fa).then_with(|| a.cmp(b))
            });
        }

        let mut word_to_py: HashMap<String, String> = HashMap::with_capacity(words.len());
        let mut word_to_syllables: HashMap<String, String> = HashMap::with_capacity(words.len());
        for ((freq, py, spaced), w) in word_best_py.into_iter().zip(words.iter()) {
            if freq > 0 && !py.is_empty() {
                word_to_py.insert(w.clone(), py);
                if !spaced.is_empty() {
                    word_to_syllables.insert(w.clone(), spaced);
                }
            }
        }

        let mut syllables_sorted: Vec<String> = syllables_set.iter().cloned().collect();
        syllables_sorted.sort();

        let user_path = default_user_dict_path();
        let mut eng = Self {
            words,
            word_to_id,
            word_to_py,
            word_to_syllables,
            exact,
            exact_delimited,
            initials,
            initials_py,
            syllables_sorted,
            syllables_set,
            user_dict: HashMap::new(),
            user_compact_index: HashMap::new(),
            user_tick: 1,
            user_path,
            user_rev: 0,
            saved_rev: Arc::new(AtomicU64::new(0)),
            last_save_attempt: Instant::now(),
            last_submitted_rev: 0,
            save_worker: None,
            last_commit: None,
            fuzzy: FuzzyConfig::default(),
            staging_pairs: HashMap::new(),
            user_bigrams: HashMap::new(),
            demoted_words: HashSet::new(),
        };
        eng.load_user_dict();
        eng
    }

    fn load_user_dict(&mut self) {
        let Some(path) = &self.user_path else { return; };
        let Ok(content) = std::fs::read_to_string(path) else { return; };
        let mut max_tick = 1u64;
        for line in content.lines() {
            let mut it = line.split('\t');
            let (Some(py), Some(word), Some(cnt_s), Some(tick_s)) =
                (it.next(), it.next(), it.next(), it.next())
            else {
                continue;
            };
            let key = py.trim().replace('\'', " ");
            if key.is_empty() || word.is_empty() {
                continue;
            }
            let cnt = cnt_s.parse::<u32>().unwrap_or(1).max(1);
            let tick = tick_s.parse::<u64>().unwrap_or(1);
            max_tick = max_tick.max(tick);
            self.user_dict
                .entry(key)
                .or_default()
                .push((word.to_string(), cnt, tick));
        }
        for list in self.user_dict.values_mut() {
            list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
        }
        let keys: Vec<String> = self.user_dict.keys().cloned().collect();
        for key in keys {
            self.index_user_key(&key);
        }
        self.user_tick = max_tick + 1;
    }

    fn serialize_user_dict(&self) -> String {
        let mut out = String::new();
        for (py, list) in &self.user_dict {
            for (word, cnt, tick) in list.iter().take(16) {
                out.push_str(py);
                out.push('\t');
                out.push_str(word);
                out.push('\t');
                out.push_str(&cnt.to_string());
                out.push('\t');
                out.push_str(&tick.to_string());
                out.push('\n');
            }
        }
        out
    }

    fn user_key_compact(key: &str) -> String {
        key.chars().filter(|c| !c.is_whitespace()).collect()
    }

    fn index_user_key(&mut self, key: &str) {
        let compact = Self::user_key_compact(key);
        let list = self.user_compact_index.entry(compact).or_default();
        if !list.iter().any(|k| k == key) {
            list.push(key.to_string());
        }
    }

    fn unindex_user_key(&mut self, key: &str) {
        let compact = Self::user_key_compact(key);
        let mut remove_bucket = false;
        if let Some(keys) = self.user_compact_index.get_mut(&compact) {
            keys.retain(|k| k != key);
            remove_bucket = keys.is_empty();
        }
        if remove_bucket {
            self.user_compact_index.remove(&compact);
        }
    }

    fn mark_user_dict_dirty(&mut self) {
        self.user_rev = self.user_rev.saturating_add(1);
    }

    fn start_save_worker(&mut self) -> bool {
        if let Some(worker) = &self.save_worker {
            return worker.handle.is_some() && worker.tx.is_some();
        }
        let (tx, rx) = mpsc::channel::<SaveJob>();
        let saved_rev = Arc::clone(&self.saved_rev);
        let ack = Arc::new((
            Mutex::new(self.saved_rev.load(Ordering::Acquire)),
            Condvar::new(),
        ));
        let ack_for_thread = Arc::clone(&ack);
        let handle = std::thread::Builder::new()
            .name("starlight-dict-save".to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    if write_user_dict_job_sync(&job.path, job.rev, &job.payload) {
                        saved_rev.store(job.rev, Ordering::Release);
                        let (lock, cv) = &*ack_for_thread;
                        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
                        if *done < job.rev {
                            *done = job.rev;
                        }
                        cv.notify_all();
                    }
                }
            })
            .ok();
        let alive = handle.is_some();
        self.save_worker = Some(SaveWorker {
            tx: if alive { Some(tx) } else { None },
            handle,
            ack,
        });
        alive
    }

    fn submit_save_job(&mut self, path: PathBuf, rev: u64, payload: String) -> bool {
        if !self.start_save_worker() {
            return false;
        }
        let Some(worker) = &self.save_worker else {
            return false;
        };
        let Some(tx) = &worker.tx else {
            return false;
        };
        if tx.send(SaveJob { rev, path, payload }).is_ok() {
            self.last_submitted_rev = self.last_submitted_rev.max(rev);
            true
        } else {
            false
        }
    }

    /// 下一次计划刷盘的时间（存在未保存修订时返回，供主事件循环接入等待超时）
    pub fn next_flush_deadline(&self) -> Option<Instant> {
        if self.saved_rev.load(Ordering::Acquire) >= self.user_rev {
            return None;
        }
        let cooldown = if self.user_rev > self.last_submitted_rev {
            USER_DICT_DEBOUNCE
        } else {
            USER_DICT_RETRY_COOLDOWN
        };
        Some(self.last_save_attempt + cooldown)
    }

    /// 异步/防抖落盘个人记忆词库（严禁在上屏热路径同步写盘阻塞 TSF 按键！）
    /// 单一串行后台写入线程按修订号写盘，仅写盘+原子替换真正成功后才推进 saved_rev。
    pub fn flush_user_dict_if_needed(&mut self, force: bool) {
        let target_rev = self.user_rev;
        if self.saved_rev.load(Ordering::Acquire) >= target_rev {
            return;
        }
        let Some(path) = self.user_path.clone() else {
            self.saved_rev.store(target_rev, Ordering::Release);
            return;
        };
        let now = Instant::now();
        if !force {
            let cooldown = if target_rev > self.last_submitted_rev {
                USER_DICT_DEBOUNCE
            } else {
                USER_DICT_RETRY_COOLDOWN
            };
            if now.saturating_duration_since(self.last_save_attempt) < cooldown {
                return;
            }
        }
        let payload = self.serialize_user_dict();
        self.last_save_attempt = now;
        let submitted = self.submit_save_job(path.clone(), target_rev, payload.clone());
        if !force {
            return;
        }
        if !submitted {
            if write_user_dict_job_sync(&path, target_rev, &payload) {
                self.saved_rev.store(target_rev, Ordering::Release);
                if let Some(worker) = &self.save_worker {
                    let (lock, cv) = &*worker.ack;
                    let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if *done < target_rev {
                        *done = target_rev;
                    }
                    cv.notify_all();
                }
            }
            return;
        }
        if let Some(worker) = &self.save_worker {
            let (lock, cv) = &*worker.ack;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            let deadline = Instant::now() + USER_DICT_FORCE_WAIT;
            while *done < target_rev {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                let (guard, wait_res) = cv.wait_timeout(done, rem).unwrap_or_else(|e| e.into_inner());
                done = guard;
                if wait_res.timed_out() {
                    break;
                }
            }
        }
    }

    fn user_dict_entry_count(&self) -> usize {
        self.user_dict.values().map(|v| v.len()).sum()
    }

    fn enforce_user_dict_cap(&mut self) {
        while self.user_dict_entry_count() > USER_DICT_MAX_ENTRIES {
            let mut victim: Option<(String, String, u32, u64)> = None;
            for (py, list) in &self.user_dict {
                for (w, c, t) in list {
                    let is_colder = victim.as_ref().map_or(true, |(_, _, vc, vt)| {
                        *c < *vc || (*c == *vc && *t < *vt)
                    });
                    if is_colder {
                        victim = Some((py.clone(), w.clone(), *c, *t));
                    }
                }
            }
            let Some((py, w, _, _)) = victim else { break; };
            let mut now_empty = false;
            if let Some(list) = self.user_dict.get_mut(&py) {
                list.retain(|(x, _, _)| x != &w);
                now_empty = list.is_empty();
            }
            if now_empty {
                self.user_dict.remove(&py);
                self.unindex_user_key(&py);
            }
        }
    }

    fn bump_user_entry(&mut self, py_key: &str, text: &str) {
        if py_key.is_empty() || text.is_empty() || py_key.len() > 48 || text.chars().count() > 10 {
            return;
        }
        self.user_tick += 1;
        let tick = self.user_tick;
        let list = self.user_dict.entry(py_key.to_string()).or_default();
        let mut added = false;
        if let Some(item) = list.iter_mut().find(|(w, _, _)| w == text) {
            item.1 = item.1.saturating_add(1);
            item.2 = tick;
        } else {
            list.push((text.to_string(), 1, tick));
            added = true;
        }
        // 词频主导 + 温和近期加成（绝不会因 user_tick 增长导致打错 1 次的词永久碾压老词）
        list.sort_by(|a, b| {
            let score = |c: u32, t: u64| -> u64 {
                let age = tick.saturating_sub(t);
                let recency = 8u64.saturating_sub(age / 8);
                (c as u64) * 10 + recency
            };
            score(b.1, b.2)
                .cmp(&score(a.1, a.2))
                .then_with(|| b.2.cmp(&a.2))
        });
        list.truncate(16);
        self.index_user_key(py_key);
        if added {
            self.enforce_user_dict_cap();
        }
        self.mark_user_dict_dirty();
    }

    fn is_full_syllable_sequence(&self, code: &str) -> bool {
        if code.is_empty() {
            return false;
        }
        let n = code.len();
        let mut dp = vec![false; n + 1];
        dp[0] = true;
        for i in 0..n {
            if !dp[i] {
                continue;
            }
            let max_len = (n - i).min(6);
            for len in 1..=max_len {
                if self.syllables_set.contains(&code[i..i + len]) {
                    dp[i + len] = true;
                }
            }
        }
        dp[n]
    }

    /// 将简拼/残码选词归并到规范全拼 key（如 qub -> quba、fangx -> fangxiang）
    fn canonical_pinyin_for(&self, clean_code: &str, text: &str) -> String {
        if clean_code.is_empty() {
            return String::new();
        }
        if self.is_full_syllable_sequence(clean_code) {
            return clean_code.to_string();
        }
        match self.word_to_py.get(text) {
            Some(py) => py.clone(),
            None => clean_code.to_string(),
        }
    }

    /// 将紧凑拼音切分为合法的标准音节串（空格分隔）；无法完整切分返回 None
    fn syllabify_compact(&self, compact: &str) -> Option<String> {
        let n = compact.len();
        if n == 0 || !compact.is_ascii() {
            return None;
        }
        let mut dp = vec![i64::MIN / 4; n + 1];
        let mut prev: Vec<Option<usize>> = vec![None; n + 1];
        dp[0] = 0;
        for i in 0..n {
            if dp[i] <= i64::MIN / 8 {
                continue;
            }
            let max_len = (n - i).min(6);
            for len in 1..=max_len {
                let j = i + len;
                let sub = &compact[i..j];
                if self.syllables_set.contains(sub) {
                    let score =
                        dp[i] + (len as i64) * 20 - 12 - (if len == 1 { 40 } else { 0 });
                    if score > dp[j] {
                        dp[j] = score;
                        prev[j] = Some(i);
                    }
                }
            }
        }
        if dp[n] <= i64::MIN / 8 {
            return None;
        }
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = n;
        while cur > 0 {
            let p = prev[cur]?;
            parts.push(&compact[p..cur]);
            cur = p;
        }
        parts.reverse();
        Some(parts.join(" "))
    }

    /// 计算用户词条的标准分音节存储键（优先手动撇号切分/系统词典规范音节，其次 DP 切分）
    fn canonical_user_key(
        &self,
        clean_py: &str,
        raw_py: &str,
        stripped: &str,
        spans: &[(usize, usize)],
        has_manual_sep: bool,
        text: &str,
    ) -> String {
        let spans_valid = !spans.is_empty()
            && spans[0].0 == 0
            && spans[spans.len() - 1].1 == stripped.len()
            && spans.windows(2).all(|w| w[0].1 == w[1].0)
            && spans
                .iter()
                .all(|&(a, b)| a < b && self.syllables_set.contains(&stripped[a..b]));
        let sys_key = self
            .word_to_syllables
            .get(text)
            .filter(|k| Self::user_key_compact(k.as_str()) == clean_py)
            .cloned();
        if has_manual_sep && stripped == clean_py && spans_valid {
            return spans
                .iter()
                .map(|&(a, b)| &stripped[a..b])
                .collect::<Vec<_>>()
                .join(" ");
        }
        if let Some(k) = sys_key {
            return k;
        }
        if raw_py == clean_py && stripped == clean_py && spans_valid {
            return spans
                .iter()
                .map(|&(a, b)| &stripped[a..b])
                .collect::<Vec<_>>()
                .join(" ");
        }
        self.syllabify_compact(clean_py)
            .unwrap_or_else(|| clean_py.to_string())
    }

    /// 旧版无空格紧凑拼音条目：仅当能被合法切分且不跨越任何手动硬边界时才允许命中
    fn legacy_key_fits_hard_boundaries(&self, compact: &str, hard_boundaries: &[usize]) -> bool {
        let n = compact.len();
        if n == 0 || !compact.is_ascii() {
            return false;
        }
        let mut dp = vec![false; n + 1];
        dp[0] = true;
        for i in 0..n {
            if !dp[i] {
                continue;
            }
            let max_len = (n - i).min(6);
            for len in 1..=max_len {
                let j = i + len;
                if hard_boundaries.iter().any(|&b| b > i && b < j) {
                    continue;
                }
                if self.syllables_set.contains(&compact[i..j]) {
                    dp[j] = true;
                }
            }
        }
        dp[n]
    }

    fn user_keys_matching(
        &self,
        compact: &str,
        strict_spaced: Option<&str>,
        hard_boundaries: &[usize],
    ) -> Vec<String> {
        let mut keys = Vec::new();
        let Some(candidates) = self.user_compact_index.get(compact) else {
            return keys;
        };
        for key in candidates {
            let allowed = if key.contains(' ') {
                match strict_spaced {
                    Some(sp) => key.as_str() == sp,
                    None => true,
                }
            } else {
                self.legacy_key_fits_hard_boundaries(compact, hard_boundaries)
            };
            if allowed {
                keys.push(key.clone());
            }
        }
        keys
    }

    fn collect_user_entries(
        &self,
        compact: &str,
        strict_spaced: Option<&str>,
        hard_boundaries: &[usize],
    ) -> Vec<(String, u32, u64)> {
        let mut entries: Vec<(String, u32, u64)> = Vec::new();
        for key in self.user_keys_matching(compact, strict_spaced, hard_boundaries) {
            if let Some(list) = self.user_dict.get(&key) {
                entries.extend(list.iter().cloned());
            }
        }
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
        let mut seen = HashSet::new();
        entries.retain(|(w, _, _)| seen.insert(w.clone()));
        entries
    }

    fn system_has_word(&self, clean_py: &str, text: &str) -> bool {
        if self
            .word_to_py
            .get(text)
            .map_or(false, |py| py == clean_py)
        {
            return true;
        }
        let Some(&wid) = self.word_to_id.get(text) else {
            return false;
        };
        if self
            .exact
            .get(clean_py)
            .map_or(false, |l| l.iter().any(|(id, _)| *id == wid))
        {
            return true;
        }
        self.initials
            .get(clean_py)
            .map_or(false, |l| l.iter().any(|(id, _)| *id == wid))
    }

    pub fn set_fuzzy_config(&mut self, cfg: FuzzyConfig) {
        self.fuzzy = cfg;
    }

    pub fn reset_commit_context(&mut self) {
        self.last_commit = None;
    }

    /// 删除个人记忆词库中的某条错学词（Ctrl+Delete 触发），兼容旧接口
    pub fn remove_user_word(&mut self, raw_code: &str, text: &str) -> bool {
        let cand = CandidateItem {
            text: text.to_string(),
            consumed: raw_code.len(),
            slash_cmd: None,
        };
        matches!(
            self.remove_or_demote_candidate(raw_code, &cand),
            RemoveWordOutcome::RemovedUserWord
        )
    }

    pub fn remove_or_demote_candidate(
        &mut self,
        full_code: &str,
        cand: &CandidateItem,
    ) -> RemoveWordOutcome {
        let mut end = cand.consumed.min(full_code.len());
        while end > 0 && !full_code.is_char_boundary(end) {
            end -= 1;
        }
        let sub = &full_code[..end];
        let clean_py: String = sub
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if clean_py.is_empty() || cand.text.is_empty() {
            return RemoveWordOutcome::NotFound;
        }
        let canon = self.canonical_pinyin_for(&clean_py, &cand.text);
        let (norm_sub, _) = Self::normalize_input(sub);
        let (stripped_sub, sub_spans, _, sub_bounds) = self.segment_with_apostrophes(&norm_sub);
        let sub_has_manual = norm_sub.contains('\'');
        let strict_spaced: Option<String> = if sub_has_manual {
            Some(
                sub_spans
                    .iter()
                    .map(|&(a, b)| &stripped_sub[a..b])
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        } else {
            None
        };
        let mut removed = false;
        let mut keys =
            self.user_keys_matching(&clean_py, strict_spaced.as_deref(), &sub_bounds);
        if canon != clean_py {
            for key in self.user_keys_matching(&canon, None, &[]) {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        for key in &keys {
            let mut now_empty = false;
            if let Some(list) = self.user_dict.get_mut(key) {
                let before = list.len();
                list.retain(|(w, _, _)| w != &cand.text);
                if list.len() != before {
                    removed = true;
                }
                now_empty = list.is_empty();
            }
            if now_empty {
                self.user_dict.remove(key);
                self.unindex_user_key(key);
            }
        }
        if removed {
            self.mark_user_dict_dirty();
            return RemoveWordOutcome::RemovedUserWord;
        }
        if self.system_has_word(&clean_py, &cand.text)
            || self.system_has_word(&canon, &cand.text)
        {
            if canon != clean_py {
                self.demoted_words.insert((canon, cand.text.clone()));
            }
            self.demoted_words.insert((clean_py, cand.text.clone()));
            return RemoveWordOutcome::DemotedSystemWord;
        }
        RemoveWordOutcome::NotFound
    }

    /// 记录用户上屏（实时调频 + 8 秒内连续选词自动造词 + 标记脏位异步落盘）
    pub fn record_commit(&mut self, consumed_code: &str, text: &str) {
        let (norm_code, _) = Self::normalize_input(consumed_code);
        let raw_py: String = norm_code
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .collect();
        let clean_text = text.trim();
        if raw_py.is_empty() || clean_text.is_empty() || clean_text.is_ascii() {
            self.last_commit = None;
            return;
        }
        let (stripped, spans, _, _) = self.segment_with_apostrophes(&norm_code);
        let has_manual_sep = norm_code.contains('\'');
        let clean_py = self.canonical_pinyin_for(&raw_py, clean_text);
        let user_key = self.canonical_user_key(
            &clean_py,
            &raw_py,
            &stripped,
            &spans,
            has_manual_sep,
            clean_text,
        );

        self.bump_user_entry(&user_key, clean_text);

        let now = Instant::now();
        if let Some((prev_py, prev_key, prev_txt, prev_t)) = self.last_commit.clone() {
            let pair = (prev_txt.clone(), clean_text.to_string());
            {
                let cnt = self.user_bigrams.entry(pair.clone()).or_insert(0);
                *cnt = cnt.saturating_add(1);
            }
            if self.user_bigrams.len() > 4000 {
                if let Some((cold, _)) = self
                    .user_bigrams
                    .iter()
                    .min_by_key(|(_, c)| **c)
                    .map(|(k, c)| (k.clone(), *c))
                {
                    self.user_bigrams.remove(&cold);
                }
            }

            // 连续选词自动造词：先进入 staging，第 2 次确认同一组合才晋升 user_dict
            if now.duration_since(prev_t) <= Duration::from_secs(8) {
                let combined_chars = prev_txt.chars().count() + clean_text.chars().count();
                if (2..=8).contains(&combined_chars) && prev_py.len() + clean_py.len() <= 32 {
                    let combo_py = format!("{prev_py}{clean_py}");
                    let combo_txt = format!("{prev_txt}{clean_text}");
                    let combo_store_key =
                        if prev_key.contains(' ') && user_key.contains(' ') {
                            format!("{prev_key} {user_key}")
                        } else {
                            combo_py.clone()
                        };
                    let key = (combo_py, combo_txt);
                    let count = {
                        let entry = self.staging_pairs.entry(key.clone()).or_insert(0);
                        *entry = entry.saturating_add(1);
                        *entry
                    };
                    if count >= 2 {
                        self.bump_user_entry(&combo_store_key, &key.1);
                    } else if self.staging_pairs.len() > STAGING_PAIRS_MAX_ENTRIES {
                        if let Some((cold, _)) = self
                            .staging_pairs
                            .iter()
                            .min_by_key(|(_, c)| **c)
                            .map(|(k, c)| (k.clone(), *c))
                        {
                            self.staging_pairs.remove(&cold);
                        }
                    }
                }
            }
        }
        self.last_commit = Some((clean_py, user_key, clean_text.to_string(), now));
    }

    fn word(&self, id: u32) -> &str {
        &self.words[id as usize]
    }

    /// 安全规范化输入串（支持 `ü -> v`、保留 ASCII 字母和手动撇号 `'`，输出规范串与每个规范字节对应的原串结束字节位置）
    fn normalize_input(raw: &str) -> (String, Vec<usize>) {
        let mut norm = String::with_capacity(raw.len());
        let mut end_map = Vec::with_capacity(raw.len());
        for (byte_idx, ch) in raw.char_indices() {
            let end_byte = byte_idx + ch.len_utf8();
            let mapped = match ch {
                'a'..='z' => Some(ch),
                'A'..='Z' => Some(ch.to_ascii_lowercase()),
                'ü' | 'Ü' => Some('v'),
                '\'' => Some('\''),
                _ => None,
            };
            if let Some(c) = mapped {
                norm.push(c);
                end_map.push(end_byte);
            }
        }
        (norm, end_map)
    }

    /// 在纯字母子段（不含撇号）中做合法音节切分
    fn segment_alpha_chunk(&self, chunk: &str) -> Vec<(usize, usize)> {
        let n = chunk.len();
        if n == 0 {
            return Vec::new();
        }
        let mut dp = vec![i32::MIN / 4; n + 1];
        let mut prev = vec![0usize; n + 1];
        dp[0] = 0;

        for i in 0..n {
            if dp[i] <= i32::MIN / 8 {
                continue;
            }
            let max_len = (n - i).min(6);
            let mut matched_full = false;
            for len in 1..=max_len {
                let sub = &chunk[i..i + len];
                if self.syllables_set.contains(sub) {
                    matched_full = true;
                    // 按覆盖字母数给正分、每次切分扣段费，确保完整长音节（如 xian/an）稳胜碎拆（如 xi'a'n）
                    let score = dp[i] + (len as i32) * 20 - 12;
                    if score > dp[i + len] {
                        dp[i + len] = score;
                        prev[i + len] = i;
                    }
                }
            }
            // 仅允许到串尾的最后一段作为未打完的音节前缀（绝不对中间单字母给前缀加分！）
            let rem = n - i;
            if rem <= 6 {
                let sub = &chunk[i..n];
                if !self.syllables_set.contains(sub) && self.has_syllable_prefix(sub) {
                    let score = dp[i] + (rem as i32) * 14 - 16;
                    if score > dp[n] {
                        dp[n] = score;
                        prev[n] = i;
                    }
                }
            }
            // 单字母兜底（简拼/未知）
            let fallback_penalty = if matched_full { -80 } else { -35 };
            let score = dp[i] + fallback_penalty;
            if score > dp[i + 1] {
                dp[i + 1] = score;
                prev[i + 1] = i;
            }
        }

        let mut spans = Vec::new();
        let mut cur = n;
        while cur > 0 {
            let p = prev[cur];
            spans.push((p, cur));
            cur = p;
        }
        spans.reverse();
        spans
    }

    /// 支持手动撇号硬分隔的音节切分：如 `xian'an` 严格切成 `["xian", "an"]`，不会错成 `xia'nan`（修复 P1-09）
    fn segment_with_apostrophes(
        &self,
        norm: &str,
    ) -> (String, Vec<(usize, usize)>, Vec<usize>, Vec<usize>) {
        // stripped: 去掉撇号后的纯字母串
        // spans: stripped 上的音节边界
        // stripped_to_norm_end: stripped 中每个字节对应 norm 中该字节结尾的位置（含紧随撇号）
        // hard_boundaries: stripped 中不允许音节/词跨过的硬边界（手动撇号处与串尾）
        let mut stripped = String::with_capacity(norm.len());
        let mut stripped_to_norm_end = Vec::with_capacity(norm.len());
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut hard_boundaries: Vec<usize> = vec![0];

        let bytes = norm.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\'' {
                if let Some(last) = stripped_to_norm_end.last_mut() {
                    *last = i + 1;
                }
                i += 1;
                continue;
            }
            let start = i;
            while i < bytes.len() && bytes[i] != b'\'' {
                i += 1;
            }
            let chunk = &norm[start..i];
            let base = stripped.len();
            if base > 0 && hard_boundaries.last() != Some(&base) {
                hard_boundaries.push(base);
            }
            stripped.push_str(chunk);
            for k in start..i {
                stripped_to_norm_end.push(k + 1);
            }
            for (a, b) in self.segment_alpha_chunk(chunk) {
                spans.push((base + a, base + b));
            }
        }
        let end = stripped.len();
        if hard_boundaries.last() != Some(&end) {
            hard_boundaries.push(end);
        }
        (stripped, spans, stripped_to_norm_end, hard_boundaries)
    }

    fn has_syllable_prefix(&self, pref: &str) -> bool {
        let idx = self.syllables_sorted.partition_point(|s| s.as_str() < pref);
        self.syllables_sorted
            .get(idx)
            .map_or(false, |s| s.starts_with(pref))
    }

    /// 判断相邻两音节是否为「无手动撇号强行拆开的合法单音节」：
    /// 后一音节以零声母 a/e/o 开头，且拼接结果本身是合法完整音节（如 bi+an=bian、xi+an=xian）
    fn is_apostrophe_free_syllable_split(&self, s1: &str, s2: &str) -> bool {
        let b2 = s2.as_bytes();
        if b2.is_empty() || !matches!(b2[0], b'a' | b'e' | b'o') {
            return false;
        }
        let b1 = s1.as_bytes();
        let total = b1.len() + b2.len();
        if total > 6 {
            return false;
        }
        let mut buf = [0u8; 6];
        buf[..b1.len()].copy_from_slice(b1);
        buf[b1.len()..total].copy_from_slice(b2);
        std::str::from_utf8(&buf[..total])
            .map_or(false, |whole| self.syllables_set.contains(whole))
    }

    /// 统计一组连续音节跨度中「无手动撇号强拆合法单音节」的次数
    fn count_apostrophe_free_syllable_splits(
        &self,
        s: &str,
        spans: &[(usize, usize)],
        hard_boundaries: &[usize],
    ) -> usize {
        let mut count = 0usize;
        for w in spans.windows(2) {
            let boundary = w[0].1;
            if hard_boundaries.binary_search(&boundary).is_ok() {
                continue;
            }
            if self.is_apostrophe_free_syllable_split(
                &s[w[0].0..w[0].1],
                &s[w[1].0..w[1].1],
            ) {
                count += 1;
            }
        }
        count
    }

    /// 纯字母串的完整音节 DAG（硬边界由 hard_boundaries 限制，手动撇号不可跨越）
    fn build_syllable_edges(&self, s: &str, hard_boundaries: &[usize]) -> Vec<Vec<usize>> {
        let n = s.len();
        let mut edges: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        for i in 0..n {
            let max_len = (n - i).min(6);
            for len in 1..=max_len {
                let j = i + len;
                if hard_boundaries.iter().any(|&b| b > i && b < j) {
                    continue;
                }
                if self.syllables_set.contains(&s[i..j]) {
                    edges[i].push(j);
                }
            }
        }
        edges
    }

    /// 联合音节格（Lattice）+ Top-K Viterbi 整句解码：
    /// - 节点为 stripped 的字节位置，边为所有合法音节跨度（严守手动撇号硬边界）
    /// - 词边由连续 1..=6 个音节组成，直接查 exact / exact_delimited / user_dict
    /// - 词频 + 词长奖励 - 每词切分惩罚，彻底修复 `-ng + 元音` 边界歧义
    fn lattice_sentences(
        &self,
        s: &str,
        hard_boundaries: &[usize],
        top_k: usize,
    ) -> Vec<(String, Vec<(usize, usize)>, f64, usize)> {
        const MAX_K: usize = 6;
        const SEG_PENALTY: f64 = 18.0;
        const LONG_BONUS: f64 = 5.0;
        const SINGLE_PENALTY: f64 = 3.0;
        const USER_BONUS: f64 = 10.0;
        const SPLIT_SYLLABLE_PENALTY: f64 = 12.0;

        let n = s.len();
        let keep = top_k.max(1);
        if n == 0 || n > 48 {
            return Vec::new();
        }
        let syl_edges = self.build_syllable_edges(s, hard_boundaries);

        // 预先按起点收集全部词边（词边由 1..=MAX_K 个连续合法音节组成）
        let mut word_edges: Vec<Vec<(usize, String, f64, Vec<(usize, usize)>)>> =
            vec![Vec::new(); n];
        for i in 0..n {
            if syl_edges[i].is_empty() {
                continue;
            }
            let mut stack: Vec<(usize, Vec<(usize, usize)>, String)> =
                vec![(i, Vec::new(), String::new())];
            while let Some((pos, path, delim)) = stack.pop() {
                if path.len() >= MAX_K {
                    continue;
                }
                for &j in &syl_edges[pos] {
                    let mut next_path = path.clone();
                    next_path.push((pos, j));
                    let k = next_path.len();
                    let mut next_delim = delim.clone();
                    if !next_delim.is_empty() {
                        next_delim.push('\'');
                    }
                    next_delim.push_str(&s[pos..j]);

                    let solo_splits = self.count_apostrophe_free_syllable_splits(
                        s,
                        &next_path,
                        hard_boundaries,
                    );
                    let split_penalty = SPLIT_SYLLABLE_PENALTY * solo_splits as f64;

                    if k == 1 {
                        if let Some(list) = self.exact.get(&s[i..j]) {
                            let mut taken = 0usize;
                            for &(wid, freq) in list.iter() {
                                if self.word(wid).chars().count() != 1 {
                                    continue;
                                }
                                let delta = (freq as f64 + 1.0).ln() - SEG_PENALTY
                                    - SINGLE_PENALTY
                                    + LONG_BONUS * (k as f64 - 1.0)
                                    - split_penalty;
                                word_edges[i].push((
                                    j,
                                    self.word(wid).to_string(),
                                    delta,
                                    next_path.clone(),
                                ));
                                taken += 1;
                                if taken >= 3 {
                                    break;
                                }
                            }
                        }
                    } else if let Some(list) = self.exact_delimited.get(&next_delim) {
                        if let Some(&(wid, freq)) = list.first() {
                            let delta = (freq as f64 + 1.0).ln() - SEG_PENALTY
                                + LONG_BONUS * (k as f64 - 1.0)
                                - split_penalty;
                            word_edges[i].push((
                                j,
                                self.word(wid).to_string(),
                                delta,
                                next_path.clone(),
                            ));
                        }
                    }

                    let compact_key = &s[i..j];
                    let strict_key = next_delim.replace('\'', " ");
                    let local_bounds: Vec<usize> = hard_boundaries
                        .iter()
                        .filter(|&&b| b > i && b < j)
                        .map(|&b| b - i)
                        .collect();
                    for ukey in self.user_keys_matching(
                        compact_key,
                        Some(&strict_key),
                        &local_bounds,
                    ) {
                        let Some(ulist) = self.user_dict.get(&ukey) else {
                            continue;
                        };
                        let single_penalty = if k == 1 { SINGLE_PENALTY } else { 0.0 };
                        for (word, cnt, _) in ulist.iter().take(2) {
                            if word.chars().count() == 1 && *cnt < 2 {
                                continue;
                            }
                            let delta = (*cnt as f64 + 1.0).ln() + USER_BONUS - SEG_PENALTY
                                - single_penalty
                                + LONG_BONUS * (k as f64 - 1.0)
                                - split_penalty;
                            word_edges[i].push((j, word.clone(), delta, next_path.clone()));
                        }
                    }

                    if k < MAX_K {
                        stack.push((j, next_path, next_delim));
                    }
                }
            }
        }

        // Top-K Viterbi：每个节点保留分数最高的 K 条去重路径（按整句文本去重），
        // 并分别保留「无强拆合法单音节」与「含强拆合法单音节」两类路径，确保干净整句永不被挤掉
        let mut seqs: Vec<Vec<(f64, u64, String, Vec<(usize, usize)>, usize)>> =
            vec![Vec::new(); n + 1];
        seqs[0].push((0.0, 0, String::new(), Vec::new(), 0));
        let mut order = 0u64;

        for i in 0..n {
            if seqs[i].is_empty() {
                continue;
            }
            let prevs = seqs[i].clone();
            for (j, word, delta, spans) in &word_edges[i] {
                for (sc, _, text, pspans, _) in &prevs {
                    order += 1;
                    let mut new_score = sc + delta;
                    if hard_boundaries.binary_search(&i).is_err() {
                        if let (Some(&(pa, pb)), Some(&(ca, cb))) = (pspans.last(), spans.first())
                        {
                            if pb == ca
                                && self.is_apostrophe_free_syllable_split(
                                    &s[pa..pb],
                                    &s[ca..cb],
                                )
                            {
                                new_score -= SPLIT_SYLLABLE_PENALTY;
                            }
                        }
                    }
                    let new_text = format!("{}{}", text, word);
                    let mut new_spans = pspans.clone();
                    new_spans.extend(spans.iter().copied());
                    let new_solo =
                        self.count_apostrophe_free_syllable_splits(s, &new_spans, hard_boundaries);
                    let bucket = &mut seqs[*j];
                    if let Some(existing) =
                        bucket.iter_mut().find(|(_, _, t, _, _)| t == &new_text)
                    {
                        if new_score > existing.0 {
                            *existing = (new_score, order, new_text, new_spans, new_solo);
                        }
                    } else {
                        bucket.push((new_score, order, new_text, new_spans, new_solo));
                    }
                    bucket.sort_by(|a, b| {
                        b.0.partial_cmp(&a.0)
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| a.1.cmp(&b.1))
                    });
                    let mut clean: Vec<_> = Vec::with_capacity(keep);
                    let mut split: Vec<_> = Vec::with_capacity(keep);
                    for item in bucket.drain(..) {
                        if item.4 == 0 {
                            if clean.len() < keep {
                                clean.push(item);
                            }
                        } else if split.len() < keep {
                            split.push(item);
                        }
                    }
                    bucket.extend(clean);
                    bucket.extend(split);
                }
            }
        }

        let has_clean = seqs[n].iter().any(|(_, _, _, spans, solo)| {
            *solo == 0
                && !spans.is_empty()
                && spans[0].0 == 0
                && spans.last().map_or(false, |&(_, b)| b == n)
        });
        seqs[n]
            .iter()
            .filter(|(_, _, _, _, solo)| !has_clean || *solo == 0)
            .take(keep)
            .map(|(sc, _, text, spans, solo)| (text.clone(), spans.clone(), *sc, *solo))
            .collect()
    }

    /// 串尾半截音节/前缀补全：收集可从串首连续切出的完整音节路径，末尾剩余部分作为待补全音节前缀
    fn collect_prefix_parts(&self, s: &str, hard_boundaries: &[usize]) -> Vec<Vec<String>> {
        let n = s.len();
        let syl_edges = self.build_syllable_edges(s, hard_boundaries);
        let mut out = Vec::new();
        let mut stack: Vec<(usize, Vec<String>)> = vec![(0, Vec::new())];
        while let Some((pos, parts)) = stack.pop() {
            if !parts.is_empty() && pos < n {
                let rem = &s[pos..];
                if rem.len() <= 6 && self.has_syllable_prefix(rem) {
                    let mut v = parts.clone();
                    v.push(rem.to_string());
                    if (2..=5).contains(&v.len()) {
                        out.push(v);
                    }
                }
            }
            if parts.len() >= 4 {
                continue;
            }
            for &j in &syl_edges[pos] {
                let mut next = parts.clone();
                next.push(s[pos..j].to_string());
                stack.push((j, next));
            }
        }
        out
    }

    fn fuzzy_syllable_variants(&self, syl: &str) -> Vec<String> {
        if syl.is_empty() {
            return Vec::new();
        }
        let mut variants: Vec<String> = vec![syl.to_string()];
        let push_new = |variants: &mut Vec<String>, s: String| {
            if !variants.contains(&s) {
                variants.push(s);
            }
        };
        // (启用开关, 是否后缀规则, 长形式, 短形式)
        let rules: [(bool, bool, &str, &str); 7] = [
            (self.fuzzy.zh_z, false, "zh", "z"),
            (self.fuzzy.ch_c, false, "ch", "c"),
            (self.fuzzy.sh_s, false, "sh", "s"),
            (self.fuzzy.l_n, false, "l", "n"),
            (self.fuzzy.an_ang, true, "ang", "an"),
            (self.fuzzy.en_eng, true, "eng", "en"),
            (self.fuzzy.in_ing, true, "ing", "in"),
        ];
        for &(enabled, is_suffix, long, short) in &rules {
            if !enabled {
                continue;
            }
            let base = variants.clone();
            for v in base {
                let toggled = if is_suffix {
                    v.strip_suffix(long)
                        .map(|rest| format!("{rest}{short}"))
                        .or_else(|| v.strip_suffix(short).map(|rest| format!("{rest}{long}")))
                } else {
                    v.strip_prefix(long)
                        .map(|rest| format!("{short}{rest}"))
                        .or_else(|| v.strip_prefix(short).map(|rest| format!("{long}{rest}")))
                };
                if let Some(s) = toggled {
                    push_new(&mut variants, s);
                }
            }
        }
        variants.retain(|v| v == syl || self.syllables_set.contains(v));
        variants
    }

    fn fuzzy_pinyin_variants(&self, syllables: &[&str]) -> Vec<(String, String)> {
        if syllables.is_empty() || self.fuzzy == FuzzyConfig::default() {
            return Vec::new();
        }
        let original: String = syllables.concat();
        let mut combos: Vec<Vec<String>> = vec![Vec::new()];
        for syl in syllables {
            let vars = self.fuzzy_syllable_variants(syl);
            if vars.is_empty() {
                return Vec::new();
            }
            let mut next: Vec<Vec<String>> = Vec::new();
            'outer: for combo in &combos {
                for v in &vars {
                    if next.len() >= FUZZY_MAX_VARIANTS {
                        break 'outer;
                    }
                    let mut nc = combo.clone();
                    nc.push(v.clone());
                    next.push(nc);
                }
            }
            combos = next;
            if combos.is_empty() {
                break;
            }
        }
        let mut out: Vec<(String, String)> = Vec::new();
        for parts in combos {
            let joined = parts.concat();
            if joined == original {
                continue;
            }
            let delim = parts.join("'");
            if !out.iter().any(|(j, d)| j == &joined && d == &delim) {
                out.push((joined, delim));
            }
        }
        out
    }

    fn query_slash_command(&self, raw: &str, start: Instant) -> QueryResult {
        let q = raw.trim().to_ascii_lowercase();
        let (date, time) = local_date_time_strings();
        let all = [
            ("/kaomoji", "颜文字面板 (打开颜文字)", SlashCommand::OpenKaomoji),
            ("/date", &format!("插入日期 {date}") as &str, SlashCommand::InsertDate),
            ("/time", &format!("插入时间 {time}") as &str, SlashCommand::InsertTime),
            ("/mode", "切换汽水晴空 / 暮海极光", SlashCommand::ToggleColorMode),
        ];
        let mut candidates = Vec::new();
        for (cmd, desc, act) in all {
            if cmd.starts_with(&q) || q == "/" {
                candidates.push(CandidateItem {
                    text: format!("{cmd} · {desc}"),
                    consumed: raw.len(),
                    slash_cmd: Some(act),
                });
            }
        }
        let expr = if candidates.is_empty() {
            Expression::Sad
        } else {
            Expression::Serious
        };
        QueryResult {
            display_code: raw.to_string(),
            candidates,
            elapsed_us: start.elapsed().as_secs_f64() * 1_000_000.0,
            suggested_expr: expr,
        }
    }

    pub fn query(&self, raw_code: &str) -> QueryResult {
        let start = Instant::now();
        if raw_code.starts_with('/') {
            return self.query_slash_command(raw_code, start);
        }

        let (norm, norm_to_orig_end) = Self::normalize_input(raw_code);
        let mut out: Vec<CandidateItem> = Vec::with_capacity(32);
        let mut seen: HashSet<(String, usize)> = HashSet::with_capacity(36);

        if norm.is_empty() {
            return QueryResult {
                display_code: String::new(),
                candidates: out,
                elapsed_us: start.elapsed().as_secs_f64() * 1_000_000.0,
                suggested_expr: Expression::Calm,
            };
        }

        fn push_unique(
            out: &mut Vec<CandidateItem>,
            seen: &mut HashSet<(String, usize)>,
            text: String,
            consumed: usize,
        ) {
            if out.len() < 160 && seen.insert((text.clone(), consumed)) {
                out.push(CandidateItem {
                    text,
                    consumed,
                    slash_cmd: None,
                });
            }
        }

        let (stripped, dp_spans, stripped_to_norm_end, hard_boundaries) =
            self.segment_with_apostrophes(&norm);
        let full_consumed = raw_code.len();
        let has_manual_sep = norm.contains('\'');

        // 原始输入含大写字母（如 GitHub、iOS）：原样保留大小写作为首选直通候选
        if raw_code.chars().any(|c| c.is_ascii_uppercase()) {
            push_unique(&mut out, &mut seen, raw_code.to_string(), full_consumed);
        }

        // 联合音节格 Top-K 解码（手动撇号作为硬边界，绝不允许跨撇号成词；保留前 5 条覆盖高频单字组合）
        let lattice_sents = self.lattice_sentences(&stripped, &hard_boundaries, 5);

        // 纯字母输入优先使用 Lattice 最优路径的音节边界（修复 -ng + 元音边界，如 fang'an），
        // 但若 Lattice 最优路径存在「无撇号强拆合法单音节」而 DP 最长完整音节切分没有，则回退 DP，
        // 确保 `bian` / `xian` 等完整音节的首段候选绝不被 `bi'an` / `xi'an` 挤出。
        let spans: Vec<(usize, usize)> = if !has_manual_sep {
            let lattice_spans = lattice_sents
                .first()
                .map(|(_, sp, _, _)| sp.clone())
                .filter(|sp| !sp.is_empty() && sp.last().map_or(false, |&(_, b)| b == stripped.len()))
                .unwrap_or_else(|| dp_spans.clone());
            let dp_is_complete = !dp_spans.is_empty()
                && dp_spans
                    .last()
                    .map_or(false, |&(_, b)| b == stripped.len());
            if dp_is_complete {
                let lattice_splits = self.count_apostrophe_free_syllable_splits(
                    &stripped,
                    &lattice_spans,
                    &hard_boundaries,
                );
                let dp_splits = self.count_apostrophe_free_syllable_splits(
                    &stripped,
                    &dp_spans,
                    &hard_boundaries,
                );
                if dp_splits < lattice_splits {
                    dp_spans.clone()
                } else {
                    lattice_spans
                }
            } else {
                lattice_spans
            }
        } else {
            dp_spans.clone()
        };

        let display_code = if spans.is_empty() {
            norm.clone()
        } else {
            spans
                .iter()
                .map(|(a, b)| &stripped[*a..*b])
                .collect::<Vec<_>>()
                .join("'")
        };

        let map_stripped_end_to_orig = |end_byte: usize| -> usize {
            if end_byte == 0 || stripped_to_norm_end.is_empty() {
                return 0;
            }
            let norm_end = stripped_to_norm_end[(end_byte - 1).min(stripped_to_norm_end.len() - 1)];
            if norm_end == 0 || norm_to_orig_end.is_empty() {
                0
            } else {
                norm_to_orig_end[(norm_end - 1).min(norm_to_orig_end.len() - 1)]
            }
        };

        // 0. 个人记忆词库优先召回（多字词/多次确认的强记忆置顶；单字偶发 1 次先温和融合，不无条件压过系统首选）
        //    手动撇号硬边界严格校验：带分音节信息的条目必须边界完全一致，旧版无空格条目须合法切分且不跨硬边界
        let mut weak_single_user: Vec<String> = Vec::new();
        let strict_user_spaced: Option<String> = if has_manual_sep && !spans.is_empty() {
            Some(
                spans
                    .iter()
                    .map(|&(a, b)| &stripped[a..b])
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        } else {
            None
        };
        let user_entries =
            self.collect_user_entries(&stripped, strict_user_spaced.as_deref(), &hard_boundaries);
        for (w, cnt, _) in user_entries.into_iter().take(8) {
            if w.chars().count() == 1 && cnt < 2 {
                weak_single_user.push(w);
            } else {
                push_unique(&mut out, &mut seen, w, full_consumed);
            }
        }

        // 0.5 联合音节格 Top-K Viterbi 最优整句先置顶，随后紧接全串精确高频词，
        //     避免低频拼句把「事件/实践」「收集/手记」「公式/共识」「主意/逐一」挤下去；
        //     其余整句候选在全串精确匹配之后补齐（biandile 等无整词精确匹配时前 3 仍为整句）
        if let Some((sent, _, _, _)) = lattice_sents.first() {
            push_unique(&mut out, &mut seen, sent.clone(), full_consumed);
        }

        // 1. 全串精确匹配（单音节释放至 120 候选，常用同音字翻页必能找到！）
        if has_manual_sep && spans.len() >= 2 {
            if let Some(list) = self.exact_delimited.get(&display_code) {
                for &(wid, _) in list.iter().take(40) {
                    push_unique(&mut out, &mut seen, self.word(wid).to_string(), full_consumed);
                }
            }
        } else if let Some(list) = self.exact.get(&stripped) {
            let take_n = if dp_spans.len() == 1 { 120 } else { 36 };
            for &(wid, _) in list.iter().take(take_n) {
                push_unique(&mut out, &mut seen, self.word(wid).to_string(), full_consumed);
            }
        }

        for (sent, _, _, _) in lattice_sents.iter().skip(1).take(2) {
            push_unique(&mut out, &mut seen, sent.clone(), full_consumed);
        }

        // 温和融合：单字仅选过 1 次时，高频系统首选仍排在前面
        if !weak_single_user.is_empty() {
            let sys_top_freq = self
                .exact
                .get(&stripped)
                .and_then(|l| l.first())
                .map_or(0, |x| x.1);
            let base_pos = if sys_top_freq >= 500 {
                out.len().min(2)
            } else {
                0
            };
            let mut offset = 0usize;
            for w in weak_single_user {
                if out.len() < 160 && seen.insert((w.clone(), full_consumed)) {
                    let pos = (base_pos + offset).min(out.len());
                    out.insert(
                        pos,
                        CandidateItem {
                            text: w,
                            consumed: full_consumed,
                            slash_cmd: None,
                        },
                    );
                    offset += 1;
                }
            }
        }

        // 1.5 常用中英混输专词与前缀补全（若有中文精确匹配则插入第 4 位，绝不把 `ai -> 爱` 挤出首选；
        //     无中文匹配如 `github`/`gith` 则直接靠前；原始含大写输入如 `GitHub`/`iOS` 已作为首选直通）
        let mut hot_terms: Vec<&str> = Vec::new();
        for (key, terms) in EN_HOT {
            if stripped == *key {
                for &t in *terms {
                    if !hot_terms.contains(&t) {
                        hot_terms.push(t);
                    }
                }
            }
        }
        if stripped.len() >= 2 {
            for (key, terms) in EN_HOT {
                if *key != stripped && key.starts_with(&stripped) {
                    for &t in *terms {
                        if !hot_terms.contains(&t) {
                            hot_terms.push(t);
                        }
                    }
                }
            }
        }
        if !hot_terms.is_empty() {
            let mut insert_pos = out.len().min(3);
            for term in hot_terms {
                let s = term.to_string();
                if out.len() < 160 && seen.insert((s.clone(), full_consumed)) {
                    out.insert(
                        insert_pos,
                        CandidateItem {
                            text: s,
                            consumed: full_consumed,
                            slash_cmd: None,
                        },
                    );
                    insert_pos += 1;
                }
            }
        }

        // 2. 全位置混合简拼（声母/前缀 + 全拼任意混输，如 sda -> 十大/三大/四大/盛大/送达，nhao -> 你好，jtian -> 今天，zhongg -> 中国，zhguo -> 中国，shjian -> 时间，chfan -> 吃饭）
        if (2..=6).contains(&spans.len()) {
            let base_parts: Vec<&str> = spans.iter().map(|&(a, b)| &stripped[a..b]).collect();
            let mut variant_sets: Vec<Vec<&str>> = vec![base_parts.clone()];
            // 自动合并翘舌双字母声母 zh / ch / sh（例如 ["z","h","guo"] -> 额外尝试 ["zh","guo"] 命中「中国」）
            let mut merged: Vec<&str> = Vec::with_capacity(base_parts.len());
            let mut idx_p = 0usize;
            let mut did_merge = false;
            while idx_p < base_parts.len() {
                if idx_p + 1 < base_parts.len() && base_parts[idx_p + 1] == "h" {
                    let pair = match base_parts[idx_p] {
                        "z" => Some("zh"),
                        "c" => Some("ch"),
                        "s" => Some("sh"),
                        _ => None,
                    };
                    if let Some(digraph) = pair {
                        merged.push(digraph);
                        idx_p += 2;
                        did_merge = true;
                        continue;
                    }
                }
                merged.push(base_parts[idx_p]);
                idx_p += 1;
            }
            if did_merge && (2..=5).contains(&merged.len()) {
                variant_sets.push(merged);
            }

            let mut hybrid: Vec<(u32, u32)> = Vec::new();
            for parts in &variant_sets {
                if !(2..=5).contains(&parts.len()) {
                    continue;
                }
                let has_partial = parts
                    .iter()
                    .any(|p| p.len() == 1 || !self.syllables_set.contains(*p));
                if !has_partial {
                    continue;
                }
                let mut init_key = String::with_capacity(parts.len());
                for p in parts {
                    if let Some(ch) = p.chars().next() {
                        init_key.push(ch);
                    }
                }
                if let Some(delim_list) = self.initials_py.get(&init_key) {
                    for delim in delim_list {
                        let mut syl_it = delim.split('\'');
                        let mut matched = true;
                        for &p in parts {
                            let Some(syl) = syl_it.next() else {
                                matched = false;
                                break;
                            };
                            let ok = if p.len() == 1 || !self.syllables_set.contains(p) {
                                syl.starts_with(p)
                            } else {
                                syl == p
                            };
                            if !ok {
                                matched = false;
                                break;
                            }
                        }
                        if matched && syl_it.next().is_none() {
                            if let Some(list) = self.exact_delimited.get(delim) {
                                for &(wid, f) in list.iter().take(6) {
                                    hybrid.push((wid, f));
                                }
                            }
                        }
                    }
                }
            }
            hybrid.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            for (wid, _) in hybrid.into_iter().take(36) {
                push_unique(&mut out, &mut seen, self.word(wid).to_string(), full_consumed);
            }
        }

        // 2.5 纯首字母简拼匹配（如 wsm -> 为什么、nh -> 你好、sdw -> 是的哇/稍等我）
        if !has_manual_sep && stripped.len() >= 2 && stripped.len() <= 5 {
            if let Some(list) = self.initials.get(&stripped) {
                for &(wid, _) in list.iter().take(24) {
                    push_unique(&mut out, &mut seen, self.word(wid).to_string(), full_consumed);
                }
            }
        }

        // 2.6 串尾半截音节/常见词前缀补全：如 fanga 误切 ["fan","ga"] 仍能补出「方案」/「反感」
        if !has_manual_sep && stripped.len() >= 2 && stripped.len() <= 24 {
            let prefix_parts = self.collect_prefix_parts(&stripped, &hard_boundaries);
            let mut pref_hits: Vec<(u32, u32)> = Vec::new();
            for parts in &prefix_parts {
                let mut init_key = String::with_capacity(parts.len());
                for p in parts {
                    if let Some(ch) = p.chars().next() {
                        init_key.push(ch);
                    }
                }
                let Some(delim_list) = self.initials_py.get(&init_key) else {
                    continue;
                };
                for delim in delim_list {
                    let syls: Vec<&str> = delim.split('\'').collect();
                    if syls.len() != parts.len() {
                        continue;
                    }
                    let mut matched = true;
                    for idx in 0..parts.len() {
                        let p = parts[idx].as_str();
                        if idx + 1 == parts.len() {
                            if !syls[idx].starts_with(p) {
                                matched = false;
                                break;
                            }
                        } else if syls[idx] != p {
                            matched = false;
                            break;
                        }
                    }
                    if matched {
                        if let Some(list) = self.exact_delimited.get(delim) {
                            for &(wid, f) in list.iter().take(6) {
                                pref_hits.push((wid, f));
                            }
                        }
                    }
                }
            }
            pref_hits.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            for (wid, _) in pref_hits.into_iter().take(36) {
                push_unique(&mut out, &mut seen, self.word(wid).to_string(), full_consumed);
            }
        }

        // 2.7 追加 Lattice 其余高分整句（如前 3 之外的「变低了」），不挤占前缀补全候选位置
        for (sent, _, _, _) in lattice_sents.iter().skip(3) {
            push_unique(&mut out, &mut seen, sent.clone(), full_consumed);
        }

        // （整句 Top-K 候选已在前述步骤通过联合音节格 Lattice 输出）

        // 4. 多音节前缀词（支持部分上屏，严守真实音节边界）
        if spans.len() >= 2 {
            for end_syl in (1..spans.len()).rev() {
                let end_byte = spans[end_syl - 1].1;
                let orig_consumed = map_stripped_end_to_orig(end_byte);
                let list_opt = if end_syl == 1 {
                    self.exact.get(&stripped[..end_byte])
                } else {
                    let delim = spans[..end_syl]
                        .iter()
                        .map(|&(a, b)| &stripped[a..b])
                        .collect::<Vec<_>>()
                        .join("'");
                    self.exact_delimited.get(&delim)
                };
                if let Some(list) = list_opt {
                    let take_n = if end_syl == 1 { 16 } else { 5 };
                    for &(wid, _) in list.iter().take(take_n) {
                        push_unique(&mut out, &mut seen, self.word(wid).to_string(), orig_consumed);
                    }
                }
            }
        }

        // 5. 未打完的单音节前缀补全（如输入 "w" / "sh" / "zh" 时给出高频单字）
        if spans.len() == 1 && out.len() < 15 {
            let idx = self
                .syllables_sorted
                .partition_point(|s| s.as_str() < stripped.as_str());
            let mut pool: Vec<(u32, u32)> = Vec::new();
            for syl in &self.syllables_sorted[idx..] {
                if !syl.starts_with(&stripped) {
                    break;
                }
                if let Some(list) = self.exact.get(syl) {
                    for &(wid, f) in list.iter().take(4) {
                        pool.push((wid, f));
                    }
                }
            }
            pool.sort_by(|a, b| b.1.cmp(&a.1));
            for (wid, _) in pool.into_iter().take(15) {
                push_unique(&mut out, &mut seen, self.word(wid).to_string(), full_consumed);
            }
        }

        // 5.5 用户 Bigram 上下文提权：仅对全码匹配候选且距上一词上屏 ≤ 8 秒时生效
        if let Some((_, _, prev_txt, prev_t)) = self.last_commit.as_ref() {
            if prev_t.elapsed() <= Duration::from_secs(8) {
                let prev_txt = prev_txt.clone();
                let mut boost: Vec<(String, u32)> = self
                    .user_bigrams
                    .iter()
                    .filter(|((a, _), _)| a == &prev_txt)
                    .map(|((_, b), c)| (b.clone(), *c))
                    .collect();
                boost.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                let mut promoted: Vec<CandidateItem> = Vec::new();
                for (text, _) in &boost {
                    if let Some(pos) = out
                        .iter()
                        .position(|c| &c.text == text && c.consumed == full_consumed)
                    {
                        promoted.push(out.remove(pos));
                    }
                }
                if !promoted.is_empty() {
                    promoted.extend(out);
                    out = promoted;
                }
            }
        }

        // 5.6 可选模糊音：仅在精确拼音候选全部之后追加模糊等价变体候选（每音最多 24 组合）
        if self.fuzzy != FuzzyConfig::default()
            && !spans.is_empty()
            && spans.len() <= 12
            && spans
                .last()
                .map_or(false, |&(_, b)| b == stripped.len())
        {
            let syllables: Vec<&str> = spans.iter().map(|&(a, b)| &stripped[a..b]).collect();
            let variants = self.fuzzy_pinyin_variants(&syllables);
            let mut variant_buckets_added = 0usize;
            for (joined, delim) in variants {
                if variant_buckets_added >= 24 || out.len() >= 160 {
                    break;
                }
                let mut added_here = false;
                if let Some(list) = self.exact.get(&joined) {
                    let before = out.len();
                    for &(wid, _) in list.iter().take(4) {
                        push_unique(&mut out, &mut seen, self.word(wid).to_string(), full_consumed);
                    }
                    added_here |= out.len() > before;
                }
                if delim.contains('\'') {
                    if let Some(list) = self.exact_delimited.get(&delim) {
                        let before = out.len();
                        for &(wid, _) in list.iter().take(4) {
                            push_unique(
                                &mut out,
                                &mut seen,
                                self.word(wid).to_string(),
                                full_consumed,
                            );
                        }
                        added_here |= out.len() > before;
                    }
                }
                let variant_space = delim.replace('\'', " ");
                let mut entries: Vec<(String, u32, u64)> = Vec::new();
                if let Some(list) = self.user_dict.get(&variant_space) {
                    entries.extend(list.iter().cloned());
                }
                if !has_manual_sep
                    && variant_space != joined
                    && self.legacy_key_fits_hard_boundaries(&joined, &[])
                {
                    if let Some(list) = self.user_dict.get(&joined) {
                        entries.extend(list.iter().cloned());
                    }
                }
                entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
                let mut seen_words = HashSet::new();
                entries.retain(|(w, _, _)| seen_words.insert(w.clone()));
                if !entries.is_empty() {
                    let before = out.len();
                    for (w, _, _) in entries.into_iter().take(4) {
                        push_unique(&mut out, &mut seen, w, full_consumed);
                    }
                    added_here |= out.len() > before;
                }
                if added_here {
                    variant_buckets_added += 1;
                }
            }
        }

        // 5.7 被删除/沉底的系统词沉至候选末尾
        if !self.demoted_words.is_empty() {
            let is_demoted = |cand: &CandidateItem| -> bool {
                if self
                    .demoted_words
                    .contains(&(stripped.clone(), cand.text.clone()))
                    || self
                        .demoted_words
                        .contains(&(display_code.clone(), cand.text.clone()))
                {
                    return true;
                }
                let mut end = cand.consumed.min(raw_code.len());
                while end > 0 && !raw_code.is_char_boundary(end) {
                    end -= 1;
                }
                let sub: String = raw_code[..end]
                    .chars()
                    .filter(|c| c.is_ascii_alphabetic())
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                self.demoted_words.contains(&(sub, cand.text.clone()))
            };
            let mut kept: Vec<CandidateItem> = Vec::with_capacity(out.len());
            let mut sunk: Vec<CandidateItem> = Vec::new();
            for cand in out.drain(..) {
                if is_demoted(&cand) {
                    sunk.push(cand);
                } else {
                    kept.push(cand);
                }
            }
            kept.extend(sunk);
            out = kept;
        }

        // 注意：Enter 键已支持直接上屏原始输入，这里仅在无任何中文匹配时放原码保底
        if out.is_empty() {
            push_unique(&mut out, &mut seen, raw_code.to_string(), full_consumed);
        }

        let suggested_expr = if matches!(
            stripped.as_str(),
            "maomao" | "xihuan" | "kaixin" | "zhuren" | "miao" | "gemini" | "haokan" | "keai"
        ) {
            Expression::Blush
        } else if out.len() == 1 && out[0].text == raw_code && stripped.len() >= 4 {
            Expression::Sad
        } else {
            Expression::Smile
        };

        QueryResult {
            display_code,
            candidates: out,
            elapsed_us: start.elapsed().as_secs_f64() * 1_000_000.0,
            suggested_expr,
        }
    }

    pub fn format_slash_insert(&self, cmd: SlashCommand) -> Option<String> {
        let (date, time) = local_date_time_strings();
        match cmd {
            SlashCommand::InsertDate => Some(date),
            SlashCommand::InsertTime => Some(time),
            _ => None,
        }
    }
}

impl Drop for ImeEngine {
    fn drop(&mut self) {
        if self.user_path.is_some() && self.saved_rev.load(Ordering::Acquire) < self.user_rev {
            self.flush_user_dict_if_needed(true);
        }
        if let Some(mut worker) = self.save_worker.take() {
            drop(worker.tx.take());
            if let Some(handle) = worker.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pinyin_regressions_and_safety() {
        let engine = ImeEngine::new();

        // 1. 全拼与整句
        let r1 = engine.query("weishenme");
        assert_eq!(r1.candidates[0].text, "为什么");
        assert_eq!(r1.display_code, "wei'shen'me");
        // 部分上屏：选「为」只消费 "wei"
        let wei = r1.candidates.iter().find(|c| c.text == "为").expect("contains 为");
        assert_eq!(wei.consumed, 3);

        let r2 = engine.query("weishenmezhemekuai");
        assert!(
            r2.candidates.iter().any(|c| c.text == "为什么这么快"),
            "sentence mismatch: {:?}",
            r2.candidates.iter().take(5).collect::<Vec<_>>()
        );

        // 2. 简拼必须稳居第一（修复 P1-10：wsm 不能变成「我是吗」）
        let r3 = engine.query("wsm");
        assert_eq!(
            r3.candidates[0].text, "为什么",
            "wsm top candidate wrong: {:?}",
            r3.candidates.iter().take(5).collect::<Vec<_>>()
        );

        // 3. 乱码 zzzzzz 不能造出「在在在在在在」
        let r4 = engine.query("zzzzzz");
        assert_eq!(r4.candidates[0].text, "zzzzzz");
        assert_eq!(r4.suggested_expr, Expression::Sad);

        // 4. 手动撇号切分（修复 P1-09 & P1 #5：xian'an、xi'an、fan'gan 严守真实音节边界，绝不混入 方案！）
        let r5 = engine.query("xian'an");
        assert_eq!(r5.display_code, "xian'an");
        let r6 = engine.query("xi'an");
        assert_eq!(r6.display_code, "xi'an");
        assert!(r6.candidates.iter().any(|c| c.text == "西安"));

        let r_fg = engine.query("fan'gan");
        assert_eq!(r_fg.display_code, "fan'gan");
        assert_eq!(
            r_fg.candidates.first().map(|c| c.text.as_str()),
            Some("反感"),
            "fan'gan must match 反感 instead of 方案: {:?}",
            r_fg.candidates.iter().take(5).collect::<Vec<_>>()
        );
        assert!(
            !r_fg.candidates.iter().any(|c| c.text == "方案"),
            "fan'gan must not include 方案"
        );
        let r_fa = engine.query("fang'an");
        assert_eq!(r_fa.candidates.first().map(|c| c.text.as_str()), Some("方案"));

        // 5. v 替代 ü & 非 ASCII ü 不 panic（修复 P2-09）
        let r7 = engine.query("lv");
        assert!(r7.candidates.iter().any(|c| c.text == "绿"));
        let r8 = engine.query("lü");
        assert!(r8.candidates.iter().any(|c| c.text == "绿"));
        let _ = engine.query("中文😀测试");

        // 6. 斜杠指令直出
        let r9 = engine.query("/kao");
        assert_eq!(r9.candidates.len(), 1);
        assert_eq!(r9.candidates[0].slash_cmd, Some(SlashCommand::OpenKaomoji));

        // 7. 深翻页容量（yi 音节常用字覆盖 > 80）、混合简拼（zhongg -> 中国）与学习记忆+自动造词
        let r_yi = engine.query("yi");
        assert!(r_yi.candidates.len() >= 80, "yi candidates too few: {}", r_yi.candidates.len());

        let r_hyb = engine.query("zhongg");
        assert!(r_hyb.candidates.iter().any(|c| c.text == "中国"), "zhongg should suggest 中国");

        let mut learn_eng = ImeEngine::new();
        learn_eng.record_commit("xingguang", "星光");
        learn_eng.record_commit("shurufa", "输入法");
        let r_combo = learn_eng.query("xingguangshurufa");
        assert_eq!(
            r_combo.candidates.first().map(|c| c.text.as_str()),
            Some("星光输入法"),
            "dynamic phrase learning must remember 星光输入法"
        );

        // 8. A1: `ai` 首选必须是中文「爱」，英文热词 `AI` 放进前 5 位不抢第 1 位；无中文词如 `github` 直接排第 1
        let r_ai = engine.query("ai");
        assert_eq!(
            r_ai.candidates.first().map(|c| c.text.as_str()),
            Some("爱"),
            "ai top candidate must be 爱, got {:?}",
            r_ai.candidates.iter().take(5).collect::<Vec<_>>()
        );
        assert!(
            r_ai.candidates.iter().take(5).any(|c| c.text == "AI"),
            "ai top-5 should still offer AI"
        );
        let r_gh = engine.query("github");
        assert_eq!(r_gh.candidates.first().map(|c| c.text.as_str()), Some("GitHub"));

        // 9. A3: 删除错学词后立刻不再置顶
        learn_eng.record_commit("maomao", "猫娘错词测试");
        assert_eq!(
            learn_eng.query("maomao").candidates.first().map(|c| c.text.as_str()),
            Some("猫娘错词测试")
        );
        assert!(learn_eng.remove_user_word("maomao", "猫娘错词测试"));
        assert!(!learn_eng.remove_user_word("maomao", "猫娘错词测试"));
        let r_after_del = learn_eng.query("maomao");
        assert_ne!(
            r_after_del.candidates.first().map(|c| c.text.as_str()),
            Some("猫娘错词测试")
        );
        // 10. 任意位置混合简拼（sda -> 十大/三大/四大/盛大，nhao -> 你好，jtian -> 今天，zhguo -> 中国）
        let r_sda = engine.query("sda");
        assert!(
            r_sda.candidates.len() >= 5,
            "sda should return multiple candidates, got {:?}",
            r_sda.candidates
        );
        assert!(
            r_sda.candidates.iter().take(8).any(|c| matches!(c.text.as_str(), "十大" | "三大" | "四大" | "盛大" | "送达")),
            "sda top candidates wrong: {:?}",
            r_sda.candidates.iter().take(8).collect::<Vec<_>>()
        );
        let r_jt = engine.query("jtian");
        assert!(
            r_jt.candidates.iter().take(3).any(|c| c.text == "今天"),
            "jtian should suggest 今天: {:?}",
            r_jt.candidates.iter().take(5).collect::<Vec<_>>()
        );
        let r_nh = engine.query("nhao");
        assert!(
            r_nh.candidates.iter().take(3).any(|c| c.text == "你好"),
            "nhao should suggest 你好: {:?}",
            r_nh.candidates.iter().take(5).collect::<Vec<_>>()
        );
        let r_zg = engine.query("zhguo");
        assert!(
            r_zg.candidates.iter().take(3).any(|c| c.text == "中国"),
            "zhguo should suggest 中国: {:?}",
            r_zg.candidates.iter().take(5).collect::<Vec<_>>()
        );
    }

    fn top_texts(engine: &ImeEngine, code: &str, n: usize) -> Vec<String> {
        engine
            .query(code)
            .candidates
            .iter()
            .take(n)
            .map(|c| c.text.clone())
            .collect()
    }

    #[test]
    fn test_lattice_sentences_core() {
        let engine = ImeEngine::new();

        let r = engine.query("woxiangyaoyigefangan");
        assert_eq!(
            r.candidates.first().map(|c| c.text.as_str()),
            Some("我想要一个方案"),
            "woxiangyaoyigefangan top wrong: {:?}",
            top_texts(&engine, "woxiangyaoyigefangan", 8)
        );
        assert_eq!(r.display_code, "wo'xiang'yao'yi'ge'fang'an");

        assert_eq!(
            top_texts(&engine, "zhunipingankuaile", 1).first().map(String::as_str),
            Some("祝你平安快乐"),
            "zhunipingankuaile wrong: {:?}",
            top_texts(&engine, "zhunipingankuaile", 6)
        );
        assert_eq!(
            top_texts(&engine, "chayixiadangan", 1).first().map(String::as_str),
            Some("查一下档案"),
            "chayixiadangan wrong: {:?}",
            top_texts(&engine, "chayixiadangan", 6)
        );
        assert_eq!(
            top_texts(&engine, "woquchangan", 1).first().map(String::as_str),
            Some("我去长安"),
            "woquchangan wrong: {:?}",
            top_texts(&engine, "woquchangan", 6)
        );
        assert_eq!(
            top_texts(&engine, "womenxiangai", 1).first().map(String::as_str),
            Some("我们相爱"),
            "womenxiangai wrong: {:?}",
            top_texts(&engine, "womenxiangai", 6)
        );
        assert_eq!(
            top_texts(&engine, "weishenmezhemekuai", 1).first().map(String::as_str),
            Some("为什么这么快"),
            "weishenmezhemekuai wrong: {:?}",
            top_texts(&engine, "weishenmezhemekuai", 6)
        );
    }

    #[test]
    fn test_lattice_single_words_ng_vowel() {
        let engine = ImeEngine::new();

        assert_eq!(
            top_texts(&engine, "zhongguo", 1).first().map(String::as_str),
            Some("中国"),
            "zhongguo wrong: {:?}",
            top_texts(&engine, "zhongguo", 6)
        );
        assert_eq!(
            top_texts(&engine, "shijian", 1).first().map(String::as_str),
            Some("时间"),
            "shijian wrong: {:?}",
            top_texts(&engine, "shijian", 6)
        );
        let xian_top = top_texts(&engine, "xian", 3);
        assert!(
            xian_top.first().map_or(false, |t| matches!(t.as_str(), "先" | "现" | "线")),
            "xian should prefer 先/现/线 instead of 西安: {:?}",
            top_texts(&engine, "xian", 10)
        );
        let fangan = top_texts(&engine, "fangan", 6);
        assert_eq!(fangan.first().map(String::as_str), Some("方案"), "fangan: {:?}", fangan);
    }

    #[test]
    fn test_high_freq_homophones_keep_exact_words_and_single_syllable_guard() {
        let engine = ImeEngine::new();

        let shijian = top_texts(&engine, "shijian", 3);
        assert!(
            !shijian.iter().any(|t| t == "是见" || t == "是间"),
            "shijian top3 must not contain nonsense lattice sentences: {shijian:?}"
        );
        for want in ["时间", "事件", "实践"] {
            assert!(
                shijian.iter().any(|t| t == want),
                "shijian top3 must contain {want}: {shijian:?}"
            );
        }

        let shouji = top_texts(&engine, "shouji", 3);
        for want in ["手机", "收集", "手记"] {
            assert!(
                shouji.iter().any(|t| t == want),
                "shouji top3 must contain {want}: {shouji:?}"
            );
        }

        let gongshi = top_texts(&engine, "gongshi", 3);
        for want in ["公示", "公式", "共识"] {
            assert!(
                gongshi.iter().any(|t| t == want),
                "gongshi top3 must contain {want}: {gongshi:?}"
            );
        }

        let zhuyi = top_texts(&engine, "zhuyi", 3);
        for want in ["注意", "主意", "逐一"] {
            assert!(
                zhuyi.iter().any(|t| t == want),
                "zhuyi top3 must contain {want}: {zhuyi:?}"
            );
        }

        let tuangou = top_texts(&engine, "tuangou", 3);
        assert!(
            tuangou.iter().any(|t| t == "团购"),
            "tuangou top3 must contain 团购: {tuangou:?}"
        );
        assert!(
            !tuangou.iter().any(|t| t == "图案够"),
            "tuangou top3 must not contain 图案够: {tuangou:?}"
        );

        let biandile = top_texts(&engine, "biandile", 3);
        assert_eq!(biandile.len(), 3, "biandile should keep 3 top lattice sentences");
        assert!(
            !biandile.is_empty(),
            "biandile must keep best lattice sentence first"
        );
        assert_eq!(
            top_texts(&engine, "bi'andile", 1).first().map(String::as_str),
            Some("彼岸低了")
        );
        assert_eq!(
            top_texts(&engine, "jieshengle", 1).first().map(String::as_str),
            Some("节省了"),
            "jieshengle top must remain 节省了: {:?}",
            top_texts(&engine, "jieshengle", 5)
        );
    }

    #[test]
    fn test_lattice_manual_apostrophe_hard_boundary() {
        let engine = ImeEngine::new();
        let fan_gan = engine.query("fan'gan");
        assert_eq!(fan_gan.display_code, "fan'gan");
        assert_eq!(fan_gan.candidates.first().map(|c| c.text.as_str()), Some("反感"));
        assert!(!fan_gan.candidates.iter().any(|c| c.text == "方案"));
        let fang_an = engine.query("fang'an");
        assert_eq!(fang_an.display_code, "fang'an");
        assert_eq!(fang_an.candidates.first().map(|c| c.text.as_str()), Some("方案"));
    }

    #[test]
    fn test_biandile_and_zero_initial_split_penalty() {
        let engine = ImeEngine::new();

        let r = engine.query("biandile");
        assert_eq!(
            r.display_code, "bian'di'le",
            "biandile must not be split as bi'an'di'le: {:?}",
            r.display_code
        );
        let texts: Vec<&str> = r.candidates.iter().map(|c| c.text.as_str()).collect();
        assert!(
            texts.contains(&"变低了"),
            "biandile candidates must include 变低了: {:?}",
            &texts[..texts.len().min(12)]
        );
        assert!(
            texts.contains(&"变"),
            "biandile candidates must include single char 变: {:?}",
            &texts[..texts.len().min(24)]
        );

        let manual = engine.query("bi'andile");
        assert_eq!(manual.display_code, "bi'an'di'le");
        assert_eq!(
            manual.candidates.first().map(|c| c.text.as_str()),
            Some("彼岸低了"),
            "bi'andile should hit 彼岸低了: {:?}",
            manual.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
        );

        let xian = engine.query("xian");
        assert_eq!(xian.display_code, "xian");
        assert!(
            matches!(
                xian.candidates.first().map(|c| c.text.as_str()),
                Some("先" | "现" | "线")
            ),
            "xian should prefer 先/现/线: {:?}",
            xian.candidates.iter().take(8).map(|c| &c.text).collect::<Vec<_>>()
        );

        let xian_sep = engine.query("xi'an");
        assert_eq!(xian_sep.display_code, "xi'an");
        assert_eq!(
            xian_sep.candidates.first().map(|c| c.text.as_str()),
            Some("西安"),
            "xi'an should hit 西安 first: {:?}",
            xian_sep.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_lattice_topk_and_user_dict_long_word() {
        let engine = ImeEngine::new();
        let bounds = vec![0usize, "fangan".len()];
        let res = engine.lattice_sentences("fangan", &bounds, 3);
        assert_eq!(res.first().map(|x| x.0.as_str()), Some("方案"), "lattice fangan: {:?}", res);
        assert!(res.len() >= 2, "top-k should keep multiple distinct sentences: {:?}", res);
        let mut uniq: Vec<&str> = res.iter().map(|x| x.0.as_str()).collect();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), res.len(), "top-k sentences must be deduped");

        let mut eng = ImeEngine::new();
        eng.record_commit("zhunipingan", "祝你平安");
        eng.record_commit("kuaile", "快乐");
        let py = "zhunipingankuaile";
        let b = vec![0usize, py.len()];
        let learned = eng.lattice_sentences(py, &b, 3);
        assert_eq!(
            learned.first().map(|x| x.0.as_str()),
            Some("祝你平安快乐"),
            "user_dict must participate in sentence decoding: {:?}",
            learned
        );
        assert_eq!(eng.query(py).candidates.first().map(|c| c.text.as_str()), Some("祝你平安快乐"));
    }

    #[test]
    fn test_prefix_half_syllable_fanga() {
        let engine = ImeEngine::new();
        let top5 = top_texts(&engine, "fanga", 5);
        assert!(
            top5.iter().any(|t| t == "方案"),
            "fanga top-5 should include 方案: {:?}",
            top_texts(&engine, "fanga", 10)
        );
    }

    #[test]
    fn test_ai_interface_disabled() {
        let engine = ImeEngine::new();

        let root = engine.query("/");
        assert_eq!(root.candidates.len(), 4);
        assert!(
            !root.candidates.iter().any(|c| c.text.to_ascii_lowercase().contains("chat")),
            "OpenChat must be removed from slash commands: {:?}",
            root.candidates.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
        for want in [
            SlashCommand::InsertDate,
            SlashCommand::InsertTime,
            SlashCommand::ToggleColorMode,
            SlashCommand::OpenKaomoji,
        ] {
            assert!(root.candidates.iter().any(|c| c.slash_cmd == Some(want)));
        }
        assert!(engine.query("/chat").candidates.is_empty());

        // en_hot 正常技术词保留
        assert_eq!(top_texts(&engine, "github", 1).first().map(String::as_str), Some("GitHub"));
        assert!(top_texts(&engine, "gemini", 6).iter().any(|t| t == "Gemini"));
        assert!(top_texts(&engine, "claude", 6).iter().any(|t| t == "Claude"));
        assert!(top_texts(&engine, "ai", 5).iter().any(|t| t == "AI"));
    }

    #[test]
    fn test_fuzzy_config_equivalents_and_ordering() {
        let mut engine = ImeEngine::new();
        let off = engine.query("zongguo");
        assert!(
            !off.candidates.iter().any(|c| c.text == "中国"),
            "fuzzy off must not offer 中国 for zongguo"
        );
        assert_eq!(engine.fuzzy, FuzzyConfig::default());

        engine.set_fuzzy_config(FuzzyConfig {
            zh_z: true,
            ..FuzzyConfig::default()
        });
        let on = engine.query("zongguo");
        let pos = on
            .candidates
            .iter()
            .position(|c| c.text == "中国")
            .expect("zh_z fuzzy should offer 中国 for zongguo");
        let off_texts: Vec<&str> = off.candidates.iter().map(|c| c.text.as_str()).collect();
        let on_prefix: Vec<&str> = on
            .candidates
            .iter()
            .take(off_texts.len())
            .map(|c| c.text.as_str())
            .collect();
        assert_eq!(on_prefix, off_texts, "exact candidates must stay ahead of fuzzy ones");
        assert!(pos >= off_texts.len(), "fuzzy candidate must be appended after exact ones");

        let mut sh_engine = ImeEngine::new();
        sh_engine.set_fuzzy_config(FuzzyConfig {
            sh_s: true,
            ..FuzzyConfig::default()
        });
        let si = sh_engine.query("si");
        let shi_pos = si
            .candidates
            .iter()
            .position(|c| c.text == "是")
            .expect("sh_s fuzzy should offer 是 for si");
        assert!(shi_pos > 0, "exact candidates must precede fuzzy 是");

        let mut ln_engine = ImeEngine::new();
        ln_engine.set_fuzzy_config(FuzzyConfig {
            l_n: true,
            an_ang: true,
            ..FuzzyConfig::default()
        });
        let lan = ln_engine.query("lan");
        assert!(
            lan.candidates.iter().any(|c| c.text == "南"),
            "l_n fuzzy should offer 南 for lan: {:?}",
            lan.candidates.iter().take(10).map(|c| &c.text).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_staging_pairs_promote_and_canonical_key() {
        let mut engine = ImeEngine::new();
        engine.record_commit("xingguang", "星光");
        engine.record_commit("shurufa", "输入法");
        let combo_key = ("xingguangshurufa".to_string(), "星光输入法".to_string());
        assert!(
            !engine.user_dict.contains_key("xing guang shu ru fa"),
            "first combo must stay in staging, not pollute user_dict"
        );
        assert_eq!(engine.staging_pairs.get(&combo_key).copied(), Some(1));

        engine.reset_commit_context();
        engine.record_commit("xingguang", "星光");
        engine.record_commit("shurufa", "输入法");
        assert_eq!(engine.staging_pairs.get(&combo_key).copied(), Some(2));
        assert!(
            engine
                .user_dict
                .get("xing guang shu ru fa")
                .map_or(false, |l| l.iter().any(|(w, _, _)| w == "星光输入法")),
            "second confirm should promote combo into user_dict"
        );

        let mut canon = ImeEngine::new();
        canon.record_commit("nh", "你好");
        assert!(
            canon
                .user_dict
                .get("ni hao")
                .map_or(false, |l| l.iter().any(|(w, _, _)| w == "你好")),
            "initial code nh must be canonicalized to nihao"
        );
        assert!(!canon.user_dict.contains_key("nh"), "raw initials must not pollute user_dict");
    }

    #[test]
    fn test_user_dict_cap_and_frequency_blending() {
        let mut engine = ImeEngine::new();
        engine.record_commit("shi", "事");
        engine.reset_commit_context();
        let r = engine.query("shi");
        assert_eq!(
            r.candidates.first().map(|c| c.text.as_str()),
            Some("是"),
            "single accidental commit 事 must not beat 是: {:?}",
            r.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
        );
        assert!(r.candidates.iter().any(|c| c.text == "事"));

        engine.record_commit("shi", "事");
        engine.reset_commit_context();
        let r2 = engine.query("shi");
        assert_eq!(
            r2.candidates.first().map(|c| c.text.as_str()),
            Some("事"),
            "repeated commit should promote 事"
        );

        let mut cap_engine = ImeEngine::new();
        for i in 0..4005u32 {
            cap_engine.bump_user_entry(&format!("aa{i}"), &format!("测{i}"));
        }
        assert!(
            cap_engine.user_dict_entry_count() <= USER_DICT_MAX_ENTRIES,
            "user_dict must be capped at {USER_DICT_MAX_ENTRIES}, got {}",
            cap_engine.user_dict_entry_count()
        );
    }

    #[test]
    fn test_bigram_context_boost_and_reset_context() {
        let mut engine = ImeEngine::new();
        engine.record_commit("xingguang", "星光");
        engine.record_commit("shijian", "实践");
        engine.record_commit("xingguang", "星光");
        assert_eq!(
            engine
                .user_bigrams
                .get(&("星光".to_string(), "实践".to_string()))
                .copied(),
            Some(1)
        );
        engine.user_dict.remove("shi jian");
        let boosted = engine.query("shijian");
        assert_eq!(
            boosted.candidates.first().map(|c| c.text.as_str()),
            Some("实践"),
            "bigram after 星光 should boost 实践 over default 时间: {:?}",
            boosted.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
        );

        engine.reset_commit_context();
        assert!(engine.last_commit.is_none());
        let neutral = engine.query("shijian");
        assert_eq!(
            neutral.candidates.first().map(|c| c.text.as_str()),
            Some("时间"),
            "after reset_commit_context bigram boost must be inactive"
        );
    }

    #[test]
    fn test_remove_or_demote_candidate_outcomes() {
        let mut engine = ImeEngine::new();
        engine.record_commit("zhongguo", "中国");
        let cand = CandidateItem {
            text: "中国".to_string(),
            consumed: "zhongguo".len(),
            slash_cmd: None,
        };
        assert_eq!(
            engine.remove_or_demote_candidate("zhongguoren", &cand),
            RemoveWordOutcome::RemovedUserWord
        );
        assert!(!engine.user_dict.contains_key("zhong guo"));

        let sys_cand = CandidateItem {
            text: "时间".to_string(),
            consumed: "shijian".len(),
            slash_cmd: None,
        };
        assert_eq!(
            engine.remove_or_demote_candidate("shijian", &sys_cand),
            RemoveWordOutcome::DemotedSystemWord
        );
        assert!(engine.demoted_words.contains(&("shijian".to_string(), "时间".to_string())));
        let after = engine.query("shijian");
        assert_eq!(
            after.candidates.last().map(|c| c.text.as_str()),
            Some("时间"),
            "demoted system word must sink to the bottom"
        );
        let missing = CandidateItem {
            text: "不存在的词".to_string(),
            consumed: "bucunzai".len(),
            slash_cmd: None,
        };
        assert_eq!(
            engine.remove_or_demote_candidate("bucunzai", &missing),
            RemoveWordOutcome::NotFound
        );
        assert!(engine.remove_user_word("maomao", "猫娘错词测试") == false);
    }

    #[test]
    fn test_demote_system_word_via_initials() {
        let mut engine = ImeEngine::new();
        let r = engine.query("sj");
        let cand = r
            .candidates
            .iter()
            .find(|c| c.text == "时间")
            .expect("initials sj should offer 时间")
            .clone();
        assert_eq!(
            engine.remove_or_demote_candidate("sj", &cand),
            RemoveWordOutcome::DemotedSystemWord
        );
        assert!(engine
            .demoted_words
            .contains(&("shijian".to_string(), "时间".to_string())));
        assert!(engine
            .demoted_words
            .contains(&("sj".to_string(), "时间".to_string())));
        let after = engine.query("sj");
        assert_eq!(
            after.candidates.last().map(|c| c.text.as_str()),
            Some("时间"),
            "demoted initials-selected system word must sink to the bottom"
        );
    }

    #[test]
    fn test_english_prefix_completion_and_uppercase_passthrough() {
        let engine = ImeEngine::new();
        let gith = engine.query("gith");
        assert_eq!(
            gith.candidates.first().map(|c| c.text.as_str()),
            Some("GitHub"),
            "prefix gith should complete GitHub: {:?}",
            gith.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
        );
        let uppercase = engine.query("GitHub");
        assert_eq!(uppercase.candidates.first().map(|c| c.text.as_str()), Some("GitHub"));
        let ios = engine.query("iOS");
        assert_eq!(
            ios.candidates.first().map(|c| c.text.as_str()),
            Some("iOS"),
            "raw uppercase casing must pass through first"
        );
        let ai = engine.query("ai");
        assert_eq!(ai.candidates.first().map(|c| c.text.as_str()), Some("爱"));
        assert!(ai.candidates.iter().take(5).any(|c| c.text == "AI"));
        assert!(engine.query("gemini").candidates.iter().any(|c| c.text == "Gemini"));
        assert!(engine.query("claude").candidates.iter().any(|c| c.text == "Claude"));
    }

    fn temp_dict_path(tag: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!(
                "starlight_ime_{}_{}_{}",
                tag,
                std::process::id(),
                nonce
            ))
            .join("user_dict.tsv")
    }

    #[test]
    fn test_user_dict_hard_boundary_learning_and_persist_roundtrip() {
        let path = temp_dict_path("boundary");
        let mut engine = ImeEngine::new();
        engine.user_path = Some(path.clone());
        engine.record_commit("fang'an", "方案");
        engine.record_commit("fan'gan", "反感");
        assert!(engine.user_dict.contains_key("fang an"));
        assert!(engine.user_dict.contains_key("fan gan"));

        let check = |eng: &ImeEngine| {
            let fg = eng.query("fan'gan");
            assert_eq!(
                fg.candidates.first().map(|c| c.text.as_str()),
                Some("反感"),
                "fan'gan top must be 反感: {:?}",
                fg.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
            );
            assert!(
                !fg.candidates.iter().any(|c| c.text == "方案"),
                "fan'gan must never offer 方案"
            );
            let fa = eng.query("fang'an");
            assert_eq!(
                fa.candidates.first().map(|c| c.text.as_str()),
                Some("方案"),
                "fang'an top must be 方案: {:?}",
                fa.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
            );
            assert!(
                !fa.candidates.iter().any(|c| c.text == "反感"),
                "fang'an must never offer 反感"
            );
        };
        check(&engine);

        engine.flush_user_dict_if_needed(true);
        assert_eq!(engine.saved_rev.load(Ordering::Acquire), engine.user_rev);
        let content = std::fs::read_to_string(&path).expect("dict file written");
        assert!(content.contains("fang an\t方案"), "content: {content}");
        assert!(content.contains("fan gan\t反感"), "content: {content}");
        drop(engine);

        let mut reloaded = ImeEngine::new();
        reloaded.user_path = Some(path.clone());
        reloaded.load_user_dict();
        assert!(reloaded.user_dict.contains_key("fang an"));
        assert!(reloaded.user_dict.contains_key("fan gan"));
        check(&reloaded);
        drop(reloaded);

        // 旧版无空格紧凑拼音条目：可加载，且仅当合法切分满足手动硬边界时才命中
        let legacy_path = temp_dict_path("legacy");
        if let Some(dir) = legacy_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&legacy_path, "fangan\t旧方案\t2\t10\n").unwrap();
        let mut legacy = ImeEngine::new();
        legacy.user_path = Some(legacy_path.clone());
        legacy.load_user_dict();
        assert!(legacy.user_dict.contains_key("fangan"));
        let legacy_fa = legacy.query("fang'an");
        assert!(
            legacy_fa.candidates.iter().any(|c| c.text == "旧方案"),
            "legacy compact entry must be admitted only via legal boundary-compatible segmentation: {:?}",
            legacy_fa.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
        );
        drop(legacy);

        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
        if let Some(dir) = legacy_path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn test_lane2_seal_p1_1_full_candidate_filtering() {
        let engine = ImeEngine::new();

        let tuangou = engine.query("tuangou");
        assert_eq!(
            tuangou.candidates.first().map(|c| c.text.as_str()),
            Some("团购"),
            "tuangou must lead with 团购: {:?}",
            tuangou.candidates.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
        assert!(
            !tuangou.candidates.iter().any(|c| c.text == "图案够"),
            "tuangou full candidate list must never contain 图案够: {:?}",
            tuangou.candidates.iter().map(|c| &c.text).collect::<Vec<_>>()
        );

        let tu_angou = engine.query("tu'angou");
        assert_eq!(
            tu_angou.candidates.first().map(|c| c.text.as_str()),
            Some("图案够"),
            "manual apostrophe tu'angou must still produce 图案够: {:?}",
            tu_angou.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
        );

        let jieshengle = engine.query("jieshengle");
        assert_eq!(
            jieshengle.candidates.first().map(|c| c.text.as_str()),
            Some("节省了"),
            "jieshengle must lead with 节省了: {:?}",
            jieshengle.candidates.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
        assert!(
            !jieshengle.candidates.iter().any(|c| c.text == "饥饿生了"),
            "jieshengle full candidate list must never contain 饥饿生了: {:?}",
            jieshengle.candidates.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_lane2_seal_p1_2_biandile_natural_order() {
        let engine = ImeEngine::new();

        let biandile = engine.query("biandile");
        assert_eq!(biandile.display_code, "bian'di'le");
        let top2: Vec<&str> = biandile
            .candidates
            .iter()
            .take(2)
            .map(|c| c.text.as_str())
            .collect();
        assert!(
            top2.contains(&"变低了"),
            "biandile must place 变低了 in top 2: {:?}",
            biandile.candidates.iter().take(6).map(|c| &c.text).collect::<Vec<_>>()
        );
        assert!(
            !biandile.candidates.iter().any(|c| c.text == "彼岸低了"),
            "biandile full candidate list must not contain 彼岸低了: {:?}",
            biandile.candidates.iter().map(|c| &c.text).collect::<Vec<_>>()
        );

        let manual = engine.query("bi'andile");
        assert_eq!(
            manual.candidates.first().map(|c| c.text.as_str()),
            Some("彼岸低了"),
            "manual apostrophe bi'andile must still produce 彼岸低了: {:?}",
            manual.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
        );

        let biandi = engine.query("biandi");
        assert_eq!(
            biandi.candidates.first().map(|c| c.text.as_str()),
            Some("遍地"),
            "biandi must still lead with 遍地: {:?}",
            biandi.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
        );
        let bian = engine.query("bian");
        assert_eq!(
            bian.candidates.first().map(|c| c.text.as_str()),
            Some("边"),
            "bian single-char order must stay intact: {:?}",
            bian.candidates.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
        );

        assert_eq!(
            top_texts(&engine, "shijian", 3),
            vec!["时间", "事件", "实践"],
            "shijian top3 wrong: {:?}",
            top_texts(&engine, "shijian", 6)
        );
        let shouji = top_texts(&engine, "shouji", 3);
        for want in ["手机", "收集", "手记"] {
            assert!(shouji.iter().any(|t| t == want), "shouji top3 must contain {want}: {shouji:?}");
        }
        let gongshi = top_texts(&engine, "gongshi", 3);
        for want in ["公示", "公式", "共识"] {
            assert!(gongshi.iter().any(|t| t == want), "gongshi top3 must contain {want}: {gongshi:?}");
        }
        let zhuyi = top_texts(&engine, "zhuyi", 3);
        for want in ["注意", "主意", "逐一"] {
            assert!(zhuyi.iter().any(|t| t == want), "zhuyi top3 must contain {want}: {zhuyi:?}");
        }
    }

    #[test]
    fn test_serial_save_revisions_and_flush_deadline() {
        let path = temp_dict_path("serial");
        let mut engine = ImeEngine::new();
        engine.user_path = Some(path.clone());
        assert_eq!(engine.saved_rev.load(Ordering::Acquire), 0);
        assert!(engine.next_flush_deadline().is_none());

        engine.record_commit("xingguang", "星光");
        let rev1 = engine.user_rev;
        assert_eq!(rev1, 1);
        assert!(engine.saved_rev.load(Ordering::Acquire) < rev1);
        let deadline = engine.next_flush_deadline().expect("pending flush deadline");
        assert!(deadline >= Instant::now() - Duration::from_millis(50));

        // 防抖窗口内非强制刷盘不提交
        engine.flush_user_dict_if_needed(false);
        assert!(engine.saved_rev.load(Ordering::Acquire) < rev1);

        // 强制刷盘阻塞等待该修订真正写盘结束
        engine.flush_user_dict_if_needed(true);
        assert_eq!(engine.saved_rev.load(Ordering::Acquire), rev1);
        assert!(engine.next_flush_deadline().is_none());
        let first = std::fs::read_to_string(&path).expect("dict file written");
        assert!(first.contains("xing guang\t星光"), "first content: {first}");

        // 多轮连续更新：修订号推进且旧内容不丢失
        engine.record_commit("fan'gan", "反感");
        let rev2 = engine.user_rev;
        assert_eq!(rev2, rev1 + 1);
        engine.flush_user_dict_if_needed(true);
        assert_eq!(engine.saved_rev.load(Ordering::Acquire), rev2);

        engine.record_commit("fang'an", "方案");
        let rev3 = engine.user_rev;
        assert!(rev3 > rev2);
        engine.flush_user_dict_if_needed(true);
        assert_eq!(engine.saved_rev.load(Ordering::Acquire), rev3);
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("xing guang\t星光"), "content: {content}");
        assert!(content.contains("fan gan\t反感"), "content: {content}");
        assert!(content.contains("fang an\t方案"), "content: {content}");

        // 达到防抖/冷却后非强制模式异步提交，最终 saved_rev 推进
        engine.record_commit("xi'an", "西安测试");
        let rev4 = engine.user_rev;
        engine.last_save_attempt = Instant::now() - Duration::from_secs(5);
        engine.flush_user_dict_if_needed(false);
        let wait_start = Instant::now();
        while engine.saved_rev.load(Ordering::Acquire) < rev4
            && wait_start.elapsed() < Duration::from_secs(3)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(engine.saved_rev.load(Ordering::Acquire), rev4);
        let content4 = std::fs::read_to_string(&path).unwrap();
        assert!(content4.contains("xi an\t西安测试"), "content: {content4}");

        drop(engine);
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
