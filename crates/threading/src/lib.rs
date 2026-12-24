//! threading：对话归并引擎（独立模块，对应规格 §6）。
//!
//! 输入：一批邮件的最小视图 [`ThreadMessage`]；输出：对话列表（每个对话 = 按时间排序的消息序列）。
//!
//! 规则（§6）：
//! - References / In-Reply-To 按引用链归并，建立父子关系；
//! - 回复改主题不能仅凭主题判断，需结合 References / 参与者 / 时间窗；
//! - 缺 References 的残缺邮件：主题 + 参与者 + 时间窗兜底；
//! - 转发（Fwd）默认单独成链，配置项 `merge_forwards` 可并入原对话；
//! - 跨文件夹重复副本按 Message-ID 去重，只保留一份；
//! - 多人抄送/回复全部不打断对话链；
//! - 时间乱序按发送时间重排；
//! - 孤立邮件自成一条对话。
//!
//! 本模块不依赖存储、协议与 UI，可独立测试。

use std::collections::{HashMap, HashSet};

/// 归并所需的最小邮件视图（与存储/UI 解耦）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadMessage {
    /// 规范化的 Message-ID（无尖括号）。缺失时该邮件不参与去重。
    pub message_id: Option<String>,
    /// In-Reply-To 中的 Message-ID 列表。
    pub in_reply_to: Vec<String>,
    /// References 链中的 Message-ID 列表。
    pub references: Vec<String>,
    pub subject: Option<String>,
    /// 参与地址（仅地址部分，任意大小写）。
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    /// 发送时间（Unix 秒）。缺失时无法参与时间窗判断。
    pub date: Option<i64>,
    /// 所在文件夹（仅记录，不参与归并）。
    pub folder: Option<String>,
}

/// 归并配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadConfig {
    /// 转发（Fwd）是否并入原对话；默认 `false`（单独成链）。
    pub merge_forwards: bool,
    /// 是否启用「主题 + 参与者 + 时间窗」兜底归并。
    pub fallback_enabled: bool,
    /// 兜底归并时间窗（秒），默认 14 天。
    pub fallback_window_secs: i64,
}

impl Default for ThreadConfig {
    fn default() -> Self {
        Self {
            merge_forwards: false,
            fallback_enabled: true,
            fallback_window_secs: 14 * 24 * 3600,
        }
    }
}

/// 一个归并出的对话（时间线）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    /// 展示用主题（取自最早一封，去掉 Re:/Fwd: 等前缀）。
    pub subject: String,
    /// 参与者地址（按首次出现顺序去重）。
    pub participants: Vec<String>,
    /// 最早一封的时间（Unix 秒）。
    pub earliest: Option<i64>,
    /// 最晚一封的时间（Unix 秒）。
    pub latest: Option<i64>,
    /// 对话内消息在输入切片中的下标（仅保留去重后的主副本），按发送时间升序。
    pub message_indices: Vec<usize>,
}

/// 归并结果。
#[derive(Debug, Clone)]
pub struct ThreadingResult {
    /// 对话列表，按最新消息时间降序。
    pub conversations: Vec<Conversation>,
    /// 与输入等长：每条输入消息归属的对话在 `conversations` 中的下标（重复副本指向主副本所在对话）。
    pub message_thread: Vec<usize>,
    /// 被去重掉的重复副本数量。
    pub duplicate_count: usize,
}

/// 规范化 Message-ID：去空白与首尾尖括号。
pub fn normalize_message_id(raw: &str) -> Option<String> {
    let t = raw.trim();
    let t = t.strip_prefix('<').unwrap_or(t);
    let t = t.strip_suffix('>').unwrap_or(t);
    let t = t.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

const SUBJECT_PREFIXES: &[&str] = &[
    "re:", "re：", "回复:", "回复：", "答复:", "答复：", "fwd:", "fwd：", "fw:", "fw：", "转发:",
    "转发：",
];

/// 剥掉主题前缀（Re:/Fwd:/回复:/转发:…，可叠加），返回（基础主题，是否转发）。
pub fn subject_info(subject: &str) -> (String, bool) {
    let mut s = subject.trim();
    let mut is_forward = false;
    loop {
        let lower = s.to_lowercase();
        let mut matched: Option<usize> = None;
        for p in SUBJECT_PREFIXES {
            if lower.starts_with(p) {
                if p.starts_with("fwd") || p.starts_with("fw") || p.starts_with("转发") {
                    is_forward = true;
                }
                matched = Some(p.len());
                break;
            }
        }
        match matched {
            Some(len) if len <= s.len() => {
                s = s[len..].trim_start();
            }
            _ => break,
        }
    }
    (s.trim().to_string(), is_forward)
}

/// 是否为转发主题。
pub fn is_forward_subject(subject: &str) -> bool {
    subject_info(subject).1
}

fn base_subject_key(subject: Option<&str>) -> String {
    subject_info(subject.unwrap_or(""))
        .0
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn address_set(m: &ThreadMessage) -> HashSet<String> {
    m.from
        .iter()
        .chain(m.to.iter())
        .chain(m.cc.iter())
        .map(|a| a.trim().to_lowercase())
        .filter(|a| !a.is_empty())
        .collect()
}

struct Dsu {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl Dsu {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            rank: vec![0; n],
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        if self.rank[ra] < self.rank[rb] {
            self.parent[ra] = rb;
        } else if self.rank[ra] > self.rank[rb] {
            self.parent[rb] = ra;
        } else {
            self.parent[rb] = ra;
            self.rank[ra] += 1;
        }
    }
}

/// 对话归并主入口。
pub fn build_threads(messages: &[ThreadMessage], config: &ThreadConfig) -> ThreadingResult {
    let n = messages.len();
    let mut dsu = Dsu::new(n);

    // ---------- 1) Message-ID 去重（跨文件夹重复副本） ----------
    let mut id_to_primary: HashMap<String, usize> = HashMap::new();
    let mut primary_of: Vec<usize> = (0..n).collect();
    let mut is_dup = vec![false; n];
    for i in 0..n {
        if let Some(mid) = messages[i]
            .message_id
            .as_deref()
            .and_then(normalize_message_id)
        {
            if let Some(&p) = id_to_primary.get(&mid) {
                is_dup[i] = true;
                primary_of[i] = p;
            } else {
                id_to_primary.insert(mid, i);
            }
        }
    }
    for i in 0..n {
        if is_dup[i] {
            dsu.union(i, primary_of[i]);
        }
    }

    // ---------- 2) References / In-Reply-To 引用链归并 ----------
    let mut ref_linked = vec![false; n];
    let mut forward_subject = vec![false; n];
    for i in 0..n {
        if is_dup[i] {
            continue;
        }
        let is_fwd = is_forward_subject(messages[i].subject.as_deref().unwrap_or(""));
        forward_subject[i] = is_fwd;
        if is_fwd && !config.merge_forwards {
            // 转发默认自成一条对话，不走引用链合并
            continue;
        }
        let mut refs: Vec<String> = Vec::new();
        for raw in messages[i]
            .in_reply_to
            .iter()
            .chain(messages[i].references.iter())
        {
            if let Some(id) = normalize_message_id(raw) {
                refs.push(id);
            }
        }
        refs.sort();
        refs.dedup();
        for r in refs {
            if let Some(&p) = id_to_primary.get(&r) {
                if p != i {
                    dsu.union(i, p);
                    ref_linked[i] = true;
                }
            }
        }
    }

    // ---------- 3) 兜底归并：主题 + 参与者 + 时间窗 ----------
    if config.fallback_enabled {
        let base_keys: Vec<String> = messages
            .iter()
            .map(|m| base_subject_key(m.subject.as_deref()))
            .collect();
        let addr_sets: Vec<HashSet<String>> = messages.iter().map(address_set).collect();

        loop {
            // 基于当前并查集重建各组件信息
            let mut comp_of: Vec<usize> = Vec::with_capacity(n);
            for i in 0..n {
                comp_of.push(dsu.find(i));
            }
            let mut comp_participants: HashMap<usize, HashSet<String>> = HashMap::new();
            let mut comp_subjects: HashMap<usize, HashSet<String>> = HashMap::new();
            let mut comp_dates: HashMap<usize, Vec<i64>> = HashMap::new();
            let mut comp_has_forward: HashMap<usize, bool> = HashMap::new();
            for i in 0..n {
                if is_dup[i] {
                    continue;
                }
                let r = comp_of[i];
                comp_participants
                    .entry(r)
                    .or_default()
                    .extend(addr_sets[i].iter().cloned());
                comp_subjects
                    .entry(r)
                    .or_default()
                    .insert(base_keys[i].clone());
                if let Some(d) = messages[i].date {
                    comp_dates.entry(r).or_default().push(d);
                }
                if forward_subject[i] {
                    comp_has_forward.insert(r, true);
                }
            }
            // 主题 -> 组件集合
            let mut by_subject: HashMap<&str, HashSet<usize>> = HashMap::new();
            for (r, subs) in &comp_subjects {
                for s in subs {
                    if !s.is_empty() {
                        by_subject.entry(s.as_str()).or_default().insert(*r);
                    }
                }
            }

            let mut merged_any = false;
            for i in 0..n {
                if is_dup[i] || ref_linked[i] {
                    continue;
                }
                if forward_subject[i] && !config.merge_forwards {
                    continue;
                }
                if base_keys[i].is_empty() {
                    continue;
                }
                let Some(di) = messages[i].date else {
                    continue;
                };
                let Some(cands) = by_subject.get(base_keys[i].as_str()) else {
                    continue;
                };
                let ri = dsu.find(i);
                let mut best: Option<(i64, usize)> = None;
                for &rc in cands {
                    if dsu.find(rc) == ri {
                        continue;
                    }
                    // 转发默认独立：含转发的组件不作为兜底候选（merge_forwards 时放行）
                    if !config.merge_forwards && comp_has_forward.get(&rc).copied().unwrap_or(false) {
                        continue;
                    }
                    let Some(cp) = comp_participants.get(&rc) else {
                        continue;
                    };
                    // 参与者必须有交集
                    if !addr_sets[i].iter().any(|a| cp.contains(a)) {
                        continue;
                    }
                    let Some(dates) = comp_dates.get(&rc) else {
                        continue;
                    };
                    let mut min_d = i64::MAX;
                    for &dj in dates {
                        let d = (di - dj).abs();
                        if d < min_d {
                            min_d = d;
                        }
                    }
                    if min_d > config.fallback_window_secs {
                        continue;
                    }
                    if best.is_none_or(|(bd, br)| (min_d, rc) < (bd, br)) {
                        best = Some((min_d, rc));
                    }
                }
                if let Some((_, rc)) = best {
                    dsu.union(i, rc);
                    merged_any = true;
                }
            }
            if !merged_any {
                break;
            }
        }
    }

    // ---------- 4) 组装对话 ----------
    let mut root_to_group: HashMap<usize, usize> = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in 0..n {
        if is_dup[i] {
            continue;
        }
        let r = dsu.find(i);
        if let Some(&g) = root_to_group.get(&r) {
            groups[g].push(i);
        } else {
            let g = groups.len();
            root_to_group.insert(r, g);
            groups.push(vec![i]);
        }
    }

    let mut conversations: Vec<Conversation> = Vec::with_capacity(groups.len());
    for g in &groups {
        let mut indices = g.clone();
        indices.sort_by(|&a, &b| {
            let da = messages[a].date.unwrap_or(i64::MAX);
            let db = messages[b].date.unwrap_or(i64::MAX);
            da.cmp(&db).then(a.cmp(&b))
        });

        // 展示主题：取最早一封可用的基础主题
        let mut subject = String::new();
        for &idx in &indices {
            if let Some(s) = messages[idx].subject.as_deref() {
                let (base, _) = subject_info(s);
                if !base.is_empty() {
                    subject = base;
                    break;
                }
            }
        }

        // 参与者：按首次出现顺序去重（忽略大小写）
        let mut seen: HashSet<String> = HashSet::new();
        let mut participants: Vec<String> = Vec::new();
        for &idx in &indices {
            for a in messages[idx]
                .from
                .iter()
                .chain(messages[idx].to.iter())
                .chain(messages[idx].cc.iter())
            {
                let key = a.trim().to_lowercase();
                if !key.is_empty() && seen.insert(key) {
                    participants.push(a.trim().to_string());
                }
            }
        }

        let mut dates: Vec<i64> = indices.iter().filter_map(|&i| messages[i].date).collect();
        dates.sort_unstable();

        conversations.push(Conversation {
            subject,
            participants,
            earliest: dates.first().copied(),
            latest: dates.last().copied(),
            message_indices: indices,
        });
    }

    // 对话按最新时间降序；同时建立 旧组号 -> 新对话号 的映射
    let mut order: Vec<usize> = (0..conversations.len()).collect();
    order.sort_by(|&a, &b| {
        let la = conversations[a].latest.unwrap_or(i64::MIN);
        let lb = conversations[b].latest.unwrap_or(i64::MIN);
        lb.cmp(&la)
            .then_with(|| conversations[a].subject.cmp(&conversations[b].subject))
            .then(a.cmp(&b))
    });
    let mut old_to_new = vec![0usize; conversations.len()];
    let mut reordered: Vec<Conversation> = Vec::with_capacity(conversations.len());
    for (new_idx, &old_idx) in order.iter().enumerate() {
        old_to_new[old_idx] = new_idx;
        reordered.push(conversations[old_idx].clone());
    }

    let mut message_thread = vec![0usize; n];
    for i in 0..n {
        let r = dsu.find(i);
        let g = root_to_group[&r];
        message_thread[i] = old_to_new[g];
    }

    let duplicate_count = is_dup.iter().filter(|b| **b).count();

    ThreadingResult {
        conversations: reordered,
        message_thread,
        duplicate_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(
        id: &str,
        subject: &str,
        from: &str,
        to: &str,
        date: i64,
        in_reply_to: &[&str],
        references: &[&str],
    ) -> ThreadMessage {
        ThreadMessage {
            message_id: Some(id.to_string()),
            in_reply_to: in_reply_to.iter().map(|s| s.to_string()).collect(),
            references: references.iter().map(|s| s.to_string()).collect(),
            subject: Some(subject.to_string()),
            from: vec![from.to_string()],
            to: vec![to.to_string()],
            cc: vec![],
            date: Some(date),
            folder: None,
        }
    }

    #[test]
    fn normalize_message_id_strips_brackets() {
        assert_eq!(
            normalize_message_id(" <abc@example.com> ").as_deref(),
            Some("abc@example.com")
        );
        assert_eq!(normalize_message_id("<>"), None);
        assert_eq!(normalize_message_id("   "), None);
    }

    #[test]
    fn subject_info_strips_prefixes_and_detects_forward() {
        assert_eq!(subject_info("Re: Hello").0, "Hello");
        assert_eq!(subject_info("RE: re: 回复：Hello").0, "Hello");
        let (base, fwd) = subject_info("Fwd: 项目计划（最终版）");
        assert_eq!(base, "项目计划（最终版）");
        assert!(fwd);
        assert!(is_forward_subject("转发：周报"));
        assert!(!is_forward_subject("Re: Weekly report"));
    }

    #[test]
    fn orphan_message_becomes_own_conversation() {
        let ms = vec![msg("a@x", "Hello", "a@x", "b@y", 100, &[], &[])];
        let r = build_threads(&ms, &ThreadConfig::default());
        assert_eq!(r.conversations.len(), 1);
        assert_eq!(r.conversations[0].message_indices, vec![0]);
    }

    #[test]
    fn references_chain_merges_even_with_changed_subject() {
        let ms = vec![
            msg("m1@x", "Contract", "a@x", "b@y", 100, &[], &[]),
            msg(
                "m2@x",
                "Re: Contract（最终版）",
                "b@y",
                "a@x",
                200,
                &["m1@x"],
                &["m1@x"],
            ),
            msg(
                "m3@x",
                "Re: Contract",
                "a@x",
                "b@y",
                300,
                &["m2@x"],
                &["m1@x", "m2@x"],
            ),
        ];
        let r = build_threads(&ms, &ThreadConfig::default());
        assert_eq!(r.conversations.len(), 1);
        assert_eq!(r.conversations[0].message_indices, vec![0, 1, 2]);
        assert_eq!(r.conversations[0].subject, "Contract");
    }

    #[test]
    fn missing_references_fallback_by_subject_participants_time() {
        let ms = vec![
            msg("m1@x", "Budget review", "a@x", "b@y", 1000, &[], &[]),
            msg("m2@x", "Re: Budget review", "b@y", "a@x", 2000, &[], &[]),
        ];
        let r = build_threads(&ms, &ThreadConfig::default());
        assert_eq!(r.conversations.len(), 1);
        assert_eq!(r.conversations[0].message_indices, vec![0, 1]);
    }

    #[test]
    fn fallback_requires_participant_overlap_and_time_window() {
        // 主题相同但参与者无交集 -> 不合并
        let ms = vec![
            msg("m1@x", "Budget review", "a@x", "b@y", 1000, &[], &[]),
            msg("m2@x", "Re: Budget review", "c@z", "d@w", 2000, &[], &[]),
        ];
        let r = build_threads(&ms, &ThreadConfig::default());
        assert_eq!(r.conversations.len(), 2);

        // 参与者有交集但超出时间窗 -> 不合并
        let ms = vec![
            msg("m1@x", "Budget review", "a@x", "b@y", 1000, &[], &[]),
            msg(
                "m2@x",
                "Re: Budget review",
                "b@y",
                "a@x",
                1000 + 30 * 24 * 3600,
                &[],
                &[],
            ),
        ];
        let r = build_threads(&ms, &ThreadConfig::default());
        assert_eq!(r.conversations.len(), 2);
    }

    #[test]
    fn forward_is_separate_by_default_but_can_merge() {
        let ms = vec![
            msg("m1@x", "Weekly report", "a@x", "b@y", 1000, &[], &[]),
            msg("m2@x", "Fwd: Weekly report", "a@x", "b@y", 1500, &[], &[]),
        ];
        let r_default = build_threads(&ms, &ThreadConfig::default());
        assert_eq!(r_default.conversations.len(), 2);

        let cfg = ThreadConfig {
            merge_forwards: true,
            ..Default::default()
        };
        let r_merged = build_threads(&ms, &cfg);
        assert_eq!(r_merged.conversations.len(), 1);
        assert_eq!(r_merged.conversations[0].message_indices, vec![0, 1]);
    }

    #[test]
    fn duplicate_message_id_across_folders_is_deduped() {
        let mut a = msg("dup@x", "Hello", "a@x", "b@y", 100, &[], &[]);
        a.folder = Some("INBOX".into());
        let mut b = msg("dup@x", "Hello", "a@x", "b@y", 100, &[], &[]);
        b.folder = Some("Archive".into());
        let r = build_threads(&[a, b], &ThreadConfig::default());
        assert_eq!(r.conversations.len(), 1);
        assert_eq!(r.conversations[0].message_indices.len(), 1);
        assert_eq!(r.duplicate_count, 1);
        assert_eq!(r.message_thread[0], r.message_thread[1]);
    }

    #[test]
    fn out_of_order_messages_are_sorted_by_date() {
        let ms = vec![
            msg(
                "m3@x",
                "Re: Hi",
                "c@z",
                "a@x",
                300,
                &["m2@x"],
                &["m1@x", "m2@x"],
            ),
            msg("m1@x", "Hi", "a@x", "b@y", 100, &[], &[]),
            msg("m2@x", "Re: Hi", "b@y", "a@x", 200, &["m1@x"], &["m1@x"]),
        ];
        let r = build_threads(&ms, &ThreadConfig::default());
        assert_eq!(r.conversations.len(), 1);
        assert_eq!(r.conversations[0].message_indices, vec![1, 2, 0]);
        assert_eq!(r.conversations[0].earliest, Some(100));
        assert_eq!(r.conversations[0].latest, Some(300));
    }

    #[test]
    fn cc_changes_do_not_break_chain() {
        let mut reply = msg("m2@x", "Re: Plan", "b@y", "a@x", 200, &["m1@x"], &["m1@x"]);
        reply.cc = vec!["c@z".into()];
        let ms = vec![msg("m1@x", "Plan", "a@x", "b@y", 100, &[], &[]), reply];
        let r = build_threads(&ms, &ThreadConfig::default());
        assert_eq!(r.conversations.len(), 1);
        assert!(r.conversations[0].participants.iter().any(|p| p == "c@z"));
    }
}
