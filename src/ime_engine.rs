use flate2::read::ZlibDecoder;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::time::Instant;
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::assets::Expression;

const EMBEDDED_DICT_ZLIB: &[u8] = include_bytes!("../assets/dict.zlib");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InlineAction {
    Polish,
    Translate,
    Continue,
    Kaomoji,
    Command,
}

impl InlineAction {
    pub const ALL: [InlineAction; 5] = [
        InlineAction::Polish,
        InlineAction::Translate,
        InlineAction::Continue,
        InlineAction::Kaomoji,
        InlineAction::Command,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Polish => "润色",
            Self::Translate => "翻译",
            Self::Continue => "续写",
            Self::Kaomoji => "颜文字",
            Self::Command => "指令",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SlashCommand {
    InsertDate,
    InsertTime,
    ToggleColorMode,
    OpenChat,
    OpenKaomoji,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineEffect {
    ReplaceTarget(String),
    InsertAtCursor(String),
    RunCommand(SlashCommand),
}

#[derive(Clone, Debug)]
pub struct InlineOption {
    pub title: String,
    pub preview: String,
    pub effect: InlineEffect,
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

pub struct ImeEngine {
    /// 词池：每个词只存一次（大幅降低堆分配与内存碎片，修复 P2-08）
    words: Vec<String>,
    /// 完整拼音无空格串 -> 按频次降序排列的 (word_id, freq)
    exact: HashMap<String, Vec<(u32, u32)>>,
    /// 带音节边界索引（如 "fang'an" vs "fan'gan"）：严守手动分隔与 Viterbi 真实音节边界（修复 P1 #5）
    exact_delimited: HashMap<String, Vec<(u32, u32)>>,
    /// 简拼首字母串 -> 按频次降序排列的 (word_id, freq)
    initials: HashMap<String, Vec<(u32, u32)>>,
    /// 全部合法单音节（已排序，用于前向最大匹配与前缀二分）
    syllables_sorted: Vec<String>,
    syllables_set: HashSet<String>,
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
        let mut exact: HashMap<String, Vec<(u32, u32)>> = HashMap::with_capacity(34_000);
        let mut exact_delimited: HashMap<String, Vec<(u32, u32)>> = HashMap::with_capacity(34_000);
        let mut initials: HashMap<String, Vec<(u32, u32)>> = HashMap::with_capacity(11_000);
        let mut syllables_set: HashSet<String> = HashSet::with_capacity(512);

        for line in raw.lines() {
            let mut parts = line.split('\t');
            let (Some(py), Some(word), Some(freq_s)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let freq: u32 = freq_s.parse().unwrap_or(1);
            let word_id = if let Some(&id) = word_to_id.get(word) {
                id
            } else {
                let id = words.len() as u32;
                words.push(word.to_string());
                word_to_id.insert(word.to_string(), id);
                id
            };

            let mut joined = String::with_capacity(py.len());
            let mut delimited = String::with_capacity(py.len() + 4);
            let mut init = String::with_capacity(8);
            let mut syl_count = 0usize;
            for syl in py.split(' ') {
                if syl.is_empty() {
                    continue;
                }
                if syl_count > 0 {
                    delimited.push('\'');
                }
                syl_count += 1;
                joined.push_str(syl);
                delimited.push_str(syl);
                if let Some(ch) = syl.chars().next() {
                    init.push(ch);
                }
                syllables_set.insert(syl.to_string());
            }
            if joined.is_empty() {
                continue;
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
        }

        // 先全量按频次排序并去重，再截断 Top-K，彻底消除输入文件顺序依赖（修复 P2-08）
        fn dedup_sort_truncate(list: &mut Vec<(u32, u32)>, limit: usize) {
            list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let mut seen = HashSet::with_capacity(list.len().min(limit));
            list.retain(|(id, _)| seen.insert(*id));
            list.truncate(limit);
        }

        for list in exact.values_mut() {
            dedup_sort_truncate(list, 40);
        }
        for list in exact_delimited.values_mut() {
            dedup_sort_truncate(list, 24);
        }
        for list in initials.values_mut() {
            dedup_sort_truncate(list, 14);
        }

        let mut syllables_sorted: Vec<String> = syllables_set.iter().cloned().collect();
        syllables_sorted.sort();

        Self {
            words,
            exact,
            exact_delimited,
            initials,
            syllables_sorted,
            syllables_set,
        }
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
    fn segment_with_apostrophes(&self, norm: &str) -> (String, Vec<(usize, usize)>, Vec<usize>) {
        // stripped: 去掉撇号后的纯字母串
        // spans: stripped 上的音节边界
        // stripped_to_norm_end: stripped 中每个字节对应 norm 中该字节结尾的位置（含紧随撇号）
        let mut stripped = String::with_capacity(norm.len());
        let mut stripped_to_norm_end = Vec::with_capacity(norm.len());
        let mut spans: Vec<(usize, usize)> = Vec::new();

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
            stripped.push_str(chunk);
            for k in start..i {
                stripped_to_norm_end.push(k + 1);
            }
            for (a, b) in self.segment_alpha_chunk(chunk) {
                spans.push((base + a, base + b));
            }
        }
        (stripped, spans, stripped_to_norm_end)
    }

    fn has_syllable_prefix(&self, pref: &str) -> bool {
        let idx = self.syllables_sorted.partition_point(|s| s.as_str() < pref);
        self.syllables_sorted
            .get(idx)
            .map_or(false, |s| s.starts_with(pref))
    }

    /// 严格的 Viterbi 整句解码：
    /// - 要求除最后一个音节外，其余所有音节必须是词库里真实存在的合法音节（禁止把 `wsm` / `zzzzzz` 这类单字母强行乱补成「我是吗」「在在在在在在」，彻底修复 P1-10！）
    fn viterbi_sentence(&self, s: &str, spans: &[(usize, usize)]) -> Option<String> {
        let m = spans.len();
        if m < 2 {
            return None;
        }
        // 前 m-1 段必须全部是完整合法音节
        for &(a, b) in &spans[..m - 1] {
            if !self.syllables_set.contains(&s[a..b]) {
                return None;
            }
        }
        let last_syl = &s[spans[m - 1].0..spans[m - 1].1];
        if !self.syllables_set.contains(last_syl) && !self.has_syllable_prefix(last_syl) {
            return None;
        }

        let mut dp: Vec<f64> = vec![f64::NEG_INFINITY; m + 1];
        let mut back: Vec<(usize, String)> = vec![(0, String::new()); m + 1];
        dp[0] = 0.0;

        for i in 0..m {
            if !dp[i].is_finite() {
                continue;
            }
            let max_k = (i + 4).min(m);
            for j in i + 1..=max_k {
                let list_opt = if j == i + 1 {
                    let slice = &s[spans[i].0..spans[i].1];
                    self.exact.get(slice)
                } else {
                    let delim = spans[i..j]
                        .iter()
                        .map(|&(a, b)| &s[a..b])
                        .collect::<Vec<_>>()
                        .join("'");
                    self.exact_delimited.get(&delim)
                };
                if let Some(list) = list_opt {
                    if let Some(&(wid, freq)) = list.first() {
                        let k = (j - i) as f64;
                        let log_f = ((freq as f64) + 1.0).ln().min(15.0);
                        let score = if k >= 2.0 {
                            dp[i] + k * (log_f + 4.8)
                        } else {
                            dp[i] + log_f * 0.85
                        };
                        if score > dp[j] {
                            dp[j] = score;
                            back[j] = (i, self.word(wid).to_string());
                        }
                    }
                } else if j == m && j == i + 1 {
                    let slice = &s[spans[i].0..spans[i].1];
                    // 仅允许最后一个未打完的音节前缀补全
                    if let Some(w) = self.top_word_for_prefix(slice) {
                        let score = dp[i] - 3.0;
                        if score > dp[j] {
                            dp[j] = score;
                            back[j] = (i, w);
                        }
                    }
                }
            }
        }

        if !dp[m].is_finite() {
            return None;
        }
        let mut parts = Vec::new();
        let mut cur = m;
        while cur > 0 {
            let (p, ref w) = back[cur];
            parts.push(w.clone());
            cur = p;
        }
        parts.reverse();
        let joined = parts.concat();
        if joined.is_empty() {
            None
        } else {
            Some(joined)
        }
    }

    fn top_word_for_prefix(&self, pref: &str) -> Option<String> {
        let idx = self.syllables_sorted.partition_point(|s| s.as_str() < pref);
        let mut best: Option<(u32, u32)> = None;
        for syl in &self.syllables_sorted[idx..] {
            if !syl.starts_with(pref) {
                break;
            }
            if let Some(list) = self.exact.get(syl) {
                if let Some(&(wid, f)) = list.first() {
                    if best.map_or(true, |(_, bf)| f > bf) {
                        best = Some((wid, f));
                    }
                }
            }
        }
        best.map(|(wid, _)| self.word(wid).to_string())
    }

    fn query_slash_command(&self, raw: &str, start: Instant) -> QueryResult {
        let q = raw.trim().to_ascii_lowercase();
        let (date, time) = local_date_time_strings();
        let all = [
            ("/kaomoji", "颜文字面板 (打开颜文字)", SlashCommand::OpenKaomoji),
            ("/date", &format!("插入日期 {date}") as &str, SlashCommand::InsertDate),
            ("/time", &format!("插入时间 {time}") as &str, SlashCommand::InsertTime),
            ("/mode", "切换汽水晴空 / 暮海极光", SlashCommand::ToggleColorMode),
            ("/chat", "打开/关闭猫猫聊天窗", SlashCommand::OpenChat),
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
            if out.len() < 35 && seen.insert((text.clone(), consumed)) {
                out.push(CandidateItem {
                    text,
                    consumed,
                    slash_cmd: None,
                });
            }
        }

        let (stripped, spans, stripped_to_norm_end) = self.segment_with_apostrophes(&norm);
        let full_consumed = raw_code.len();
        let has_manual_sep = norm.contains('\'');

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

        // 0. 特色英文专词直出
        match stripped.as_str() {
            "gemini" => {
                push_unique(&mut out, &mut seen, "Gemini".to_string(), full_consumed);
                push_unique(&mut out, &mut seen, "Gemini娘".to_string(), full_consumed);
            }
            "opus" => push_unique(&mut out, &mut seen, "Opus 5.5".to_string(), full_consumed),
            "codex" => push_unique(&mut out, &mut seen, "Codex".to_string(), full_consumed),
            _ => {}
        }

        // 1. 全串精确匹配（含手动分隔时严格走带真实音节边界的 exact_delimited，彻底修复 fan'gan -> 反感 而非 方案！）
        if has_manual_sep && spans.len() >= 2 {
            if let Some(list) = self.exact_delimited.get(&display_code) {
                for &(wid, _) in list.iter().take(20) {
                    push_unique(&mut out, &mut seen, self.word(wid).to_string(), full_consumed);
                }
            }
        } else if let Some(list) = self.exact.get(&stripped) {
            for &(wid, _) in list.iter().take(20) {
                push_unique(&mut out, &mut seen, self.word(wid).to_string(), full_consumed);
            }
        }

        // 2. 简拼匹配（优先于 Viterbi 拼句！确保 wsm -> 为什么、nh -> 你好稳居第一，修复 P1-10）
        if !has_manual_sep && stripped.len() >= 2 && stripped.len() <= 5 {
            if let Some(list) = self.initials.get(&stripped) {
                for &(wid, _) in list.iter().take(10) {
                    push_unique(&mut out, &mut seen, self.word(wid).to_string(), full_consumed);
                }
            }
        }

        // 3. 严格整句 Viterbi 拼句候选（仅在合法音节路径上运行，不再给 zzzzzz / wsm 胡乱造句）
        if let Some(sent) = self.viterbi_sentence(&stripped, &spans) {
            push_unique(&mut out, &mut seen, sent, full_consumed);
        }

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

    /// 模式 1：结构化就地润色 / 翻译 / 续写 / 颜文字 / 指令预览（不再用字符串反推正文，修复 P0-01 & P1-17）
    pub fn inline_preview(&self, action: InlineAction, target_text: &str) -> (String, Vec<InlineOption>) {
        let sample = target_text.trim().trim_end_matches(['，', ',', '。', '！', '!']);
        if sample.chars().count() > 240
            && matches!(
                action,
                InlineAction::Polish | InlineAction::Translate | InlineAction::Continue
            )
        {
            return (
                "目标文本超过 240 字，请缩小选区后再润色或翻译".to_string(),
                Vec::new(),
            );
        }
        let (date, time) = local_date_time_strings();

        match action {
            InlineAction::Polish => {
                if sample.is_empty() {
                    return (
                        "当前行为空，请选择或输入一句文字再润色".to_string(),
                        vec![InlineOption {
                            title: "插入示例".into(),
                            preview: "这套原生输入法手感顺滑、零卡顿，视觉工艺非常精致。".into(),
                            effect: InlineEffect::InsertAtCursor(
                                "这套原生输入法手感顺滑、零卡顿，视觉工艺非常精致。".into(),
                            ),
                        }],
                    );
                }
                let concise = format!("{sample}，简洁干练、零多余负担。");
                let lively = format!("{sample}，用起来轻快又顺手喵~");
                (
                    format!("目标句：{}", sample),
                    vec![
                        InlineOption {
                            title: "精炼版".into(),
                            preview: concise.clone(),
                            effect: InlineEffect::ReplaceTarget(concise),
                        },
                        InlineOption {
                            title: "元气版".into(),
                            preview: lively.clone(),
                            effect: InlineEffect::ReplaceTarget(lively),
                        },
                    ],
                )
            }
            InlineAction::Translate => {
                if sample.is_empty() {
                    return (
                        "当前行为空，输入文本即可生成中英双语参考".to_string(),
                        vec![InlineOption {
                            title: "英文短句".into(),
                            preview: "Native Direct2D IME — zero lag, tactile craft.".into(),
                            effect: InlineEffect::InsertAtCursor(
                                "Native Direct2D IME — zero lag, tactile craft.".into(),
                            ),
                        }],
                    );
                }
                let en = if sample.is_ascii() {
                    format!("（中文释义）{sample}")
                } else {
                    format!("[EN] \"{sample}\" — Tactile, crisp, and zero-latency.")
                };
                let bilingual = format!("{sample} ({en})");
                (
                    format!("中英对照：{}", sample),
                    vec![
                        InlineOption {
                            title: "替换译文".into(),
                            preview: en.clone(),
                            effect: InlineEffect::ReplaceTarget(en),
                        },
                        InlineOption {
                            title: "双语并列".into(),
                            preview: bilingual.clone(),
                            effect: InlineEffect::ReplaceTarget(bilingual),
                        },
                    ],
                )
            }
            InlineAction::Continue => {
                let c1 = format!("{sample}，而且静止时 CPU 零唤醒，切屏零遮挡。");
                let c2 = format!("{sample}，按 F2 还能在「汽水晴空」与「暮海极光」之间即时切换。");
                (
                    "基于当前句自然续写（不丢失前文）".to_string(),
                    vec![
                        InlineOption {
                            title: "工程续写".into(),
                            preview: c1.clone(),
                            effect: InlineEffect::ReplaceTarget(c1),
                        },
                        InlineOption {
                            title: "体验续写".into(),
                            preview: c2.clone(),
                            effect: InlineEffect::ReplaceTarget(c2),
                        },
                    ],
                )
            }
            InlineAction::Kaomoji => (
                "点击直接插入光标处（绝不抢主窗口焦点）".to_string(),
                vec![
                    ("卖萌", "ฅ^•ﻌ•^ฅ"),
                    ("开心", "✧*｡(ˊᗜˋ*)✧*｡"),
                    ("闪亮", "(✧ω✧)"),
                    ("贴贴", "(づ｡◕‿‿◕｡)づ"),
                    ("傲娇", "( ¬ ω ¬ )"),
                    ("晚安", "ᓚᘏᗢ"),
                ]
                .into_iter()
                .map(|(t, k)| InlineOption {
                    title: t.into(),
                    preview: k.into(),
                    effect: InlineEffect::InsertAtCursor(k.into()),
                })
                .collect(),
            ),
            InlineAction::Command => (
                "快捷指令（键盘直接打 / 也能快速唤出）".to_string(),
                vec![
                    InlineOption {
                        title: "/date".into(),
                        preview: format!("插入当前日期 {date}"),
                        effect: InlineEffect::RunCommand(SlashCommand::InsertDate),
                    },
                    InlineOption {
                        title: "/time".into(),
                        preview: format!("插入当前时间 {time}"),
                        effect: InlineEffect::RunCommand(SlashCommand::InsertTime),
                    },
                    InlineOption {
                        title: "/mode".into(),
                        preview: "切换日间「汽水晴空」/ 深夜「暮海极光」".into(),
                        effect: InlineEffect::RunCommand(SlashCommand::ToggleColorMode),
                    },
                    InlineOption {
                        title: "/chat".into(),
                        preview: "打开 / 关闭破框猫猫独立聊天窗".into(),
                        effect: InlineEffect::RunCommand(SlashCommand::OpenChat),
                    },
                ],
            ),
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

    /// 模式 2：独立聊天窗回复（返回回复正文、是否适合写回、以及建议表情）
    pub fn companion_reply(&self, user_msg: &str) -> (String, bool, Expression) {
        let m = user_msg.trim();
        if m.contains("润色") || m.contains("改写") {
            (
                "这套纯原生 Rust + Direct2D 输入法集齐硬券票根、复古掌机与切角通行证三种实体工艺边框，响应微秒级且静置零占用。".to_string(),
                true,
                Expression::Smile,
            )
        } else if m.contains("可爱") || m.contains("好看") || m.contains("猫") {
            (
                "呜哇被主人夸夸了 (⁄ ⁄>⁄ω⁄<⁄ ⁄) 我住进流沙亚克力立牌和七宝宝石匣里乖乖陪你打字，静置 0 帧零唤醒，你敲字我才晃亮片眨眼喵~".to_string(),
                true,
                Expression::Blush,
            )
        } else if m.contains("快") || m.contains("性能") || m.contains("内存") {
            (
                "当前全原生渲染管线：4.5 万雾凇词库共池压缩、画刷零热路径重建、静态 0 帧睡眠唤醒，点击与打字微秒级响应喵！".to_string(),
                true,
                Expression::Wink,
            )
        } else if m.is_empty() {
            (
                "主人还没输入内容呢，按 Enter 发送或点上面的快捷提示都可以喵~".to_string(),
                false,
                Expression::Calm,
            )
        } else {
            (
                format!("收到主人的「{m}」啦！已整理为可直接写回的清爽版本：{m}（由猫猫伴侣协助整理）"),
                true,
                Expression::Smile,
            )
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
    }
}
