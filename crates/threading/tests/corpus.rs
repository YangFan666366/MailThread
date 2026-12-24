//! 语料回归测试：100 段往来样本（§6 验收：归并正确率 ≥ 90%）。
//! 语料由 `fixtures/threading/generate_corpus.py` 生成，含全部 §6 规则类型。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use serde_json::Value;
use threading::{build_threads, ThreadConfig, ThreadMessage, ThreadingResult};

fn corpus_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/threading/corpus.json")
}

fn load_corpus() -> Value {
    let raw = fs::read_to_string(corpus_path()).expect("读不到 corpus.json（先运行 generate_corpus.py）");
    serde_json::from_str(&raw).expect("corpus.json 不是合法 JSON")
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

struct Corpus {
    messages: Vec<ThreadMessage>,
    expected_default: Vec<String>,
    expected_merged: Vec<String>,
    expected_conversations_default: usize,
    expected_conversations_merged: usize,
    expected_duplicates: usize,
}

fn load() -> Corpus {
    let v = load_corpus();
    let arr = v["messages"].as_array().expect("messages 数组");
    let mut messages = Vec::with_capacity(arr.len());
    let mut expected_default = Vec::with_capacity(arr.len());
    let mut expected_merged = Vec::with_capacity(arr.len());
    for item in arr {
        let label = item["expected_thread"].as_str().expect("expected_thread").to_string();
        let merged_label = item["expected_thread_merged"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| label.clone());
        messages.push(ThreadMessage {
            message_id: item["message_id"].as_str().map(str::to_string),
            in_reply_to: strings(item, "in_reply_to"),
            references: strings(item, "references"),
            subject: item["subject"].as_str().map(str::to_string),
            from: strings(item, "from"),
            to: strings(item, "to"),
            cc: strings(item, "cc"),
            date: item["date"].as_i64(),
            folder: item["folder"].as_str().map(str::to_string),
        });
        expected_default.push(label);
        expected_merged.push(merged_label);
    }
    Corpus {
        messages,
        expected_default,
        expected_merged,
        expected_conversations_default: v["expected_conversations_default"].as_u64().unwrap() as usize,
        expected_conversations_merged: v["expected_conversations_merge_forwards"].as_u64().unwrap() as usize,
        expected_duplicates: v["expected_duplicates"].as_u64().unwrap() as usize,
    }
}

/// 聚类准确率（按期望对话计）：期望对话下所有消息归入同一预测对话，
/// 且该预测对话不含任何其它期望对话的消息，才算该期望对话正确。
fn cluster_accuracy(expected: &[String], predicted: &[usize]) -> (f64, usize, usize) {
    let mut pred_of_label: HashMap<&str, HashSet<usize>> = HashMap::new();
    let mut labels_of_pred: HashMap<usize, HashSet<&str>> = HashMap::new();
    for (label, &pred) in expected.iter().zip(predicted.iter()) {
        pred_of_label.entry(label.as_str()).or_default().insert(pred);
        labels_of_pred.entry(pred).or_default().insert(label.as_str());
    }
    let total = pred_of_label.len();
    let correct = pred_of_label
        .iter()
        .filter(|(label, preds)| {
            preds.len() == 1
                && labels_of_pred
                    .get(preds.iter().next().unwrap())
                    .is_some_and(|labels| labels.len() == 1 && labels.contains(*label))
        })
        .count();
    (correct as f64 / total as f64, correct, total)
}

fn run(config: &ThreadConfig) -> ThreadingResult {
    let c = load();
    build_threads(&c.messages, config)
}

#[test]
fn corpus_default_config_accuracy_at_least_90_percent() {
    let c = load();
    let r = build_threads(&c.messages, &ThreadConfig::default());
    let (acc, correct, total) = cluster_accuracy(&c.expected_default, &r.message_thread);
    println!(
        "默认配置：对话级准确率 {:.2}%（{correct}/{total}），预测对话 {} 个，去重 {} 条",
        acc * 100.0,
        r.conversations.len(),
        r.duplicate_count
    );
    assert!(acc >= 0.90, "归并正确率低于 90%: {acc}");
    assert_eq!(
        r.conversations.len(),
        c.expected_conversations_default,
        "默认配置期望 {} 个对话（含转发独立）",
        c.expected_conversations_default
    );
}

#[test]
fn corpus_merge_forwards_config_accuracy_at_least_90_percent() {
    let c = load();
    let cfg = ThreadConfig {
        merge_forwards: true,
        ..Default::default()
    };
    let r = build_threads(&c.messages, &cfg);
    let (acc, correct, total) = cluster_accuracy(&c.expected_merged, &r.message_thread);
    println!(
        "merge_forwards=true：对话级准确率 {:.2}%（{correct}/{total}），预测对话 {} 个",
        acc * 100.0,
        r.conversations.len()
    );
    assert!(acc >= 0.90, "merge_forwards 归并正确率低于 90%: {acc}");
    assert_eq!(
        r.conversations.len(),
        c.expected_conversations_merged,
        "merge_forwards=true 期望 {} 个对话",
        c.expected_conversations_merged
    );
}

#[test]
fn corpus_duplicates_deduped_and_all_messages_covered() {
    let c = load();
    let r = run(&ThreadConfig::default());
    assert_eq!(r.duplicate_count, c.expected_duplicates, "重复副本去重数量不符");

    // 每条主副本消息恰好出现一次；覆盖 = 主副本数 + 去重数 = 输入总数
    let mut seen = vec![0usize; c.messages.len()];
    for conv in &r.conversations {
        for &idx in &conv.message_indices {
            seen[idx] += 1;
        }
    }
    for (i, &cnt) in seen.iter().enumerate() {
        assert!(cnt <= 1, "消息 {i} 在对话中重复出现 {cnt} 次");
    }
    let covered: usize = seen.iter().sum();
    assert_eq!(covered + r.duplicate_count, c.messages.len());
}

#[test]
fn corpus_conversations_sorted_by_time() {
    let c = load();
    let r = run(&ThreadConfig::default());
    // 对话内：按发送时间升序
    for conv in &r.conversations {
        let dates: Vec<i64> = conv
            .message_indices
            .iter()
            .map(|&i| c.messages[i].date.unwrap_or(i64::MAX))
            .collect();
        assert!(
            dates.windows(2).all(|w| w[0] <= w[1]),
            "对话 {:?} 消息未按时间升序",
            conv.subject
        );
    }
    // 对话间：按最新时间降序
    let latests: Vec<i64> = r
        .conversations
        .iter()
        .map(|c| c.latest.unwrap_or(i64::MIN))
        .collect();
    assert!(
        latests.windows(2).all(|w| w[0] >= w[1]),
        "对话列表未按最新时间降序"
    );
}

#[test]
fn corpus_message_thread_is_consistent_with_conversations() {
    let c = load();
    let r = run(&ThreadConfig::default());
    for (idx, &tid) in r.message_thread.iter().enumerate() {
        let conv = &r.conversations[tid];
        let is_dup = !conv.message_indices.contains(&idx);
        if !is_dup {
            continue;
        }
        // 重复副本：其主副本（同 Message-ID）应在同一对话中
        let mid = c.messages[idx].message_id.as_ref().unwrap();
        let primary_in_conv = conv
            .message_indices
            .iter()
            .any(|&i| c.messages[i].message_id.as_ref() == Some(mid));
        assert!(primary_in_conv, "重复副本 {idx} 的主副本不在同一对话");
    }
}
