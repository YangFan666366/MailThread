//! quoting 语料回归（§7）：准确率 ≥ 85%，且被剥离内容只移不丢。

use std::collections::HashMap;
use std::path::PathBuf;

use quoting::strip_quotes;

#[derive(serde::Deserialize)]
struct Case {
    id: String,
    category: String,
    body: String,
    expected_new: String,
    expected_has_quoted: bool,
}

#[derive(serde::Deserialize)]
struct Corpus {
    cases: Vec<Case>,
}

fn corpus_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/quoting/corpus.json")
}

#[test]
fn quoting_corpus_accuracy_meets_spec_and_never_loses_content() {
    let raw = std::fs::read_to_string(corpus_path()).expect("读取 fixtures/quoting/corpus.json 失败");
    let corpus: Corpus = serde_json::from_str(&raw).expect("解析 quoting 语料失败");
    assert!(corpus.cases.len() >= 60, "语料量应 ≥ 60，实际 {}", corpus.cases.len());

    let mut pass = 0usize;
    let mut per_cat: HashMap<String, (usize, usize)> = HashMap::new();
    let mut failures: Vec<String> = Vec::new();

    for c in &corpus.cases {
        let s = strip_quotes(&c.body);
        let ok_new = s.new_content == c.expected_new.trim();
        let ok_flag = s.has_quoted == c.expected_has_quoted;
        let entry = per_cat.entry(c.category.clone()).or_default();
        entry.1 += 1;

        // 内容不丢：原文每个非空行都应出现在 new_content + quoted_content 中
        let combined: Vec<&str> = s
            .new_content
            .lines()
            .chain(s.quoted_content.lines())
            .collect();
        let mut lost: Vec<String> = Vec::new();
        for line in c.body.lines().filter(|l| !l.trim().is_empty()) {
            if !combined.iter().any(|x| *x == line) {
                lost.push(line.to_string());
            }
        }
        if ok_new && ok_flag && lost.is_empty() {
            pass += 1;
            entry.0 += 1;
        } else {
            failures.push(format!(
                "[{}|{}] new={:?} (expected {:?}) has_quoted={} (expected {}) lost={:?}",
                c.id, c.category, s.new_content, c.expected_new, s.has_quoted, c.expected_has_quoted, lost
            ));
        }
    }

    let total = corpus.cases.len();
    let accuracy = pass as f64 / total as f64;
    println!("quoting corpus: {pass}/{total} = {:.1}%", accuracy * 100.0);
    for (cat, (p, n)) in {
        let mut v: Vec<_> = per_cat.into_iter().collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    } {
        println!("  {cat}: {p}/{n}");
    }
    if !failures.is_empty() {
        for f in failures.iter().take(30) {
            println!("FAIL {f}");
        }
    }
    assert!(
        accuracy >= 0.85,
        "引用剥离准确率 {:.1}% 低于 §7 验收线 85%",
        accuracy * 100.0
    );
    assert!(failures.is_empty(), "存在未通过用例（见上）");
}
