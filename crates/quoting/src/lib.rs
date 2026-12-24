//! quoting：引用剥离（独立模块，对应规格 §7）。
//!
//! 目标：从每条回复正文中去掉「引用的历史内容、签名、免责声明」，
//! 只保留本次新增内容；**被剥离的内容不丢**，放入 [`StrippedBody::quoted_content`]
//! 供「详情/原始邮件」查看。
//!
//! 已识别模式（S3 打磨版）：
//! - `>` / `＞` 开头的引用行（含多级 `>>`）；
//! - 引用分隔语：`-----原始邮件-----`、`-----Original Message-----`、`----- Forwarded message -----`、
//!   Outlook 头块（`From:`/`发件人:` 起且后续含 `Sent:`/`发送时间:`/`To:`/`Subject:` 等）、
//!   `On ... wrote:`（含折行的两行形式）、`在 ... 写道：`（含折行形式）；
//! - 签名：`-- `（`--` 独占一行）、常见移动端签名（`Sent from my iPhone` / `发自我的...` 等）；
//! - 邮件底部的法律免责声明 / 固定模板（中英文）。
//!
//! 验收（§7）：引用剥离准确率 ≥ 85%，被剥离内容保留在 `quoted_content`；
//! 回归语料见 `fixtures/quoting/corpus.json` 与 `tests/corpus.rs`。

/// 引用剥离结果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StrippedBody {
    /// 本次新增内容（展示在对话气泡里）。
    pub new_content: String,
    /// 被剥离的引用/签名/免责声明内容（完整保留，供详情查看）。
    pub quoted_content: String,
    /// 是否识别并剥离了内容。
    pub has_quoted: bool,
}

fn is_quote_line(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with('>') || t.starts_with('＞')
}

/// 带短横线的原始邮件 / 转发分隔条（中英文）。
fn is_hard_separator(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_lowercase();
    if t.starts_with('-') && t.ends_with('-') && t.len() >= 3 {
        if t.contains("原始邮件")
            || t.contains("转发邮件")
            || t.contains("邮件原件")
            || t.contains("原邮件")
            || lower.contains("original message")
            || lower.contains("forwarded message")
        {
            return true;
        }
    }
    // 在 xxx 写道：
    if t.starts_with('在') && (t.ends_with("写道：") || t.ends_with("写道:")) {
        return true;
    }
    // On ... wrote:
    if lower.starts_with("on ") && (lower.ends_with("wrote:") || lower.ends_with("wrote：")) {
        return true;
    }
    false
}

/// 折行的引用引导语：`On ...` / `在 ...` 起头，后续 1-2 行以 `wrote:` / `写道：` 收尾。
fn is_wrapped_intro_at(lines: &[&str], i: usize) -> bool {
    let t = lines[i].trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_lowercase();
    let en = lower.starts_with("on ");
    let zh = t.starts_with('在');
    if !en && !zh {
        return false;
    }
    let end = (i + 3).min(lines.len());
    for next in &lines[i + 1..end] {
        let n = next.trim_end().to_lowercase();
        if n.is_empty() {
            break;
        }
        if en && (n.ends_with("wrote:") || n.ends_with("wrote：")) {
            return true;
        }
        if zh && (n.ends_with("写道：") || n.ends_with("写道:")) {
            return true;
        }
    }
    false
}

/// Outlook 风格头块：`From:`/`发件人:` 起头，后续 5 行内还有至少 2 个邮件头字段。
fn is_header_block_at(lines: &[&str], i: usize) -> bool {
    let t = lines[i].trim().to_lowercase();
    let starts = t.starts_with("from:")
        || t.starts_with("from：")
        || t.starts_with("发件人:")
        || t.starts_with("发件人：")
        || t.starts_with("寄件者:")
        || t.starts_with("寄件者：");
    if !starts {
        return false;
    }
    const LABELS: &[&str] = &[
        "sent:",
        "sent：",
        "date:",
        "date：",
        "to:",
        "to：",
        "subject:",
        "subject：",
        "cc:",
        "发送时间:",
        "发送时间：",
        "时间:",
        "时间：",
        "日期:",
        "日期：",
        "收件人:",
        "收件人：",
        "主题:",
        "主题：",
        "抄送:",
        "抄送：",
        // 繁体 Outlook
        "收件者:",
        "收件者：",
        "主旨:",
        "主旨：",
        "副本:",
        "副本：",
    ];
    let end = (i + 6).min(lines.len());
    let mut hits = 0usize;
    for line in &lines[i + 1..end] {
        let l = line.trim().to_lowercase();
        if l.is_empty() {
            break;
        }
        if LABELS.iter().any(|p| l.starts_with(p)) {
            hits += 1;
        }
    }
    hits >= 2
}

/// 移动端签名行（通常位于正文末尾）。
fn is_mobile_signature(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_lowercase();
    if lower.starts_with("sent from my ") || lower.starts_with("sent from mail for windows") {
        return true;
    }
    if lower.starts_with("sent from outlook for ") || lower.starts_with("get outlook for ") {
        return true;
    }
    if lower == "sent from yahoo mail" || lower == "sent from protonmail" {
        return true;
    }
    t.starts_with("发自我的") || t.starts_with("发送自我的") || t.starts_with("来自我的")
}

/// 免责声明特征行（仅在正文尾部窗口内检测，避免误伤正文）。
fn is_disclaimer_marker(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_lowercase();
    lower.contains("disclaimer")
        || lower.contains("confidential")
        || lower.contains("privileged")
        || lower.contains("this email and any attachments")
        || lower.contains("this message and any attachments")
        || lower.contains("please consider the environment")
        || lower.contains("think before you print")
        || t.contains("免责声明")
        || t.contains("免责条款")
        || t.contains("保密声明")
        || t.contains("法律声明")
        || t.starts_with("重要提示：")
        || t.starts_with("重要提示:")
        || lower.contains("本邮件及附件")
        || lower.contains("本邮件及其附件")
        || lower.contains("本邮件（含附件）")
        || lower.contains("本邮件(含附件)")
        || lower.contains("本电子邮件")
        || (t.contains("本邮件")
            && (t.contains("保密") || t.contains("机密") || t.contains("误发") || t.contains("误收")))
        || (t.contains("此邮件")
            && (t.contains("保密")
                || t.contains("误发")
                || t.contains("误收")
                || t.contains("非收件人")
                || t.contains("仅供")))
        || (t.contains("误收") && (t.contains("请通知") || t.contains("请删除")))
        || (t.contains("错发") && (t.contains("请通知") || t.contains("请删除")))
}

/// 对纯文本正文做引用剥离。
pub fn strip_quotes(body: &str) -> StrippedBody {
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    // 1) 硬分隔：分隔条 / 折行引导语 / Outlook 头块；从此行起后面全部视为引用
    let mut hard_idx: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        if is_hard_separator(line) || is_wrapped_intro_at(&lines, i) || is_header_block_at(&lines, i)
        {
            hard_idx = Some(i);
            break;
        }
    }
    let hard = hard_idx.unwrap_or(lines.len());

    // 2) 签名：`--` 分隔行 或 移动端签名行（仅在硬分隔之前查找，取最早出现）
    let mut sig_idx: Option<usize> = None;
    for (i, line) in lines.iter().enumerate().take(hard) {
        if line.trim_end() == "--" || is_mobile_signature(line) {
            sig_idx = Some(i);
            break;
        }
    }

    // 3) 底部免责声明（在签名/硬分隔之前的尾部窗口内查找起点）
    let search_end = sig_idx.unwrap_or(hard).min(lines.len());
    let window_start = search_end.saturating_sub(15);
    let mut disc_idx: Option<usize> = None;
    for i in window_start..search_end {
        if is_disclaimer_marker(lines[i]) {
            disc_idx = Some(i);
            break;
        }
    }

    // 边界：取最早出现的一个
    let boundary = [Some(hard), sig_idx, disc_idx]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(lines.len())
        .min(lines.len());

    let mut new_lines: Vec<&str> = Vec::new();
    let mut quoted_lines: Vec<&str> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if i >= boundary || is_quote_line(line) {
            quoted_lines.push(line);
        } else {
            // 引用行被移除后，合并相邻空行，避免新增内容里留下多余空行
            if line.trim().is_empty()
                && new_lines
                    .last()
                    .map(|l: &&str| l.trim().is_empty())
                    .unwrap_or(false)
            {
                continue;
            }
            new_lines.push(line);
        }
    }

    let new_content = new_lines.join("\n").trim().to_string();
    let quoted_content = quoted_lines.join("\n").trim().to_string();
    let has_quoted = !quoted_content.is_empty();

    StrippedBody {
        new_content,
        quoted_content,
        has_quoted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_gt_quote_lines() {
        let body = "Thanks, see you tomorrow.\n\n> Hi,\n> Can we meet at 10?\n> Thanks";
        let s = strip_quotes(body);
        assert_eq!(s.new_content, "Thanks, see you tomorrow.");
        assert!(s.quoted_content.contains("> Hi,"));
        assert!(s.quoted_content.contains("Can we meet at 10?"));
        assert!(s.has_quoted);
    }

    #[test]
    fn strips_on_wrote_separator_block() {
        let body = "Agreed.\n\nOn Mon, 21 Dec 2026 at 09:00, Alice <a@x> wrote:\n> old text\n> more";
        let s = strip_quotes(body);
        assert_eq!(s.new_content, "Agreed.");
        assert!(s.quoted_content.contains("On Mon"));
        assert!(s.quoted_content.contains("old text"));
    }

    #[test]
    fn strips_on_wrote_multiline_header() {
        let body = "Agreed.\n\nOn Mon, 21 Dec 2026 at 09:00,\nAlice <a@x> wrote:\n> old text";
        let s = strip_quotes(body);
        assert_eq!(s.new_content, "Agreed.");
        assert!(s.quoted_content.contains("Alice <a@x> wrote:"));

        let zh = "好的，收到。\n\n在 2026年12月20日 14:30，张伟 <z@x> 写道：\n> 请修改合同";
        let s = strip_quotes(zh);
        assert_eq!(s.new_content, "好的，收到。");
        assert!(s.quoted_content.contains("请修改合同"));
    }

    #[test]
    fn strips_chinese_original_separator() {
        let body = "已修改。\n\n-----原始邮件-----\n发件人: 张伟\n\n请修改第三条款。";
        let s = strip_quotes(body);
        assert_eq!(s.new_content, "已修改。");
        assert!(s.quoted_content.contains("发件人: 张伟"));
        assert!(s.quoted_content.contains("请修改第三条款。"));
    }

    #[test]
    fn strips_signature_block() {
        let body = "好的，明天见。\n\n-- \n张三\n某某公司市场部\n电话：13800000000";
        let s = strip_quotes(body);
        assert_eq!(s.new_content, "好的，明天见。");
        assert!(s.quoted_content.contains("张三"));
        assert!(s.quoted_content.contains("电话：13800000000"));
    }

    #[test]
    fn strips_bottom_disclaimer() {
        let body = "请查收附件。\n\n免责声明：本邮件所载信息仅供收件人使用，未经许可不得转发。\n如有疑问请联系发件人。";
        let s = strip_quotes(body);
        assert_eq!(s.new_content, "请查收附件。");
        assert!(s.quoted_content.contains("免责声明"));
        assert!(s.quoted_content.contains("未经许可不得转发"));
    }

    #[test]
    fn strips_english_disclaimer() {
        let body = "Please review the attached invoice.\n\nCONFIDENTIALITY NOTICE: This email and any attachments are confidential.";
        let s = strip_quotes(body);
        assert_eq!(s.new_content, "Please review the attached invoice.");
        assert!(s.quoted_content.contains("CONFIDENTIALITY"));
    }

    #[test]
    fn keeps_interleaved_new_paragraphs() {
        let body = "First reply line.\n\n> quoted old\n\nSecond new paragraph.";
        let s = strip_quotes(body);
        assert!(s.new_content.contains("First reply line."));
        assert!(s.new_content.contains("Second new paragraph."));
        assert!(!s.new_content.contains("quoted old"));
        assert!(s.quoted_content.contains("quoted old"));
    }

    #[test]
    fn no_quotes_returns_original_as_new() {
        let body = "Just a simple message.\nNo quotes here.";
        let s = strip_quotes(body);
        assert_eq!(s.new_content, body);
        assert!(s.quoted_content.is_empty());
        assert!(!s.has_quoted);
    }

    #[test]
    fn strips_outlook_header_block_and_mobile_signature() {
        let body = "Sounds good, let's ship it.\n\nSent from my iPhone\n\nFrom: Bob Lin <bob@acme.io>\nSent: Monday, 21 December 2026 09:00\nTo: Alice <alice@example.com>\nSubject: Q1 budget\n\nOriginal body here.";
        let s = strip_quotes(body);
        assert_eq!(s.new_content, "Sounds good, let's ship it.");
        assert!(s.quoted_content.contains("Sent from my iPhone"));
        assert!(s.quoted_content.contains("Original body here."));

        let zh = "收到，周五前给反馈。\n\n发自我的华为手机\n\n发件人：王五 <wang@example.cn>\n发送时间：2026年12月20日 10:00\n收件人：张三\n主题：报价单\n\n附件已发。";
        let s = strip_quotes(zh);
        assert_eq!(s.new_content, "收到，周五前给反馈。");
        assert!(s.quoted_content.contains("报价单"));
    }

    #[test]
    fn strips_zh_wrapped_intro_and_long_separator() {
        let body = "好的。\n\n在 2026年12月20日 14:30，张伟\n<z@x> 写道：\n> 请修改合同";
        let s = strip_quotes(body);
        assert_eq!(s.new_content, "好的。");
        assert!(s.quoted_content.contains("请修改合同"));

        let body2 = "收到。\n\n------------------ 原始邮件 ------------------\n发件人: A\n\n正文";
        let s2 = strip_quotes(body2);
        assert_eq!(s2.new_content, "收到。");
        assert!(s2.quoted_content.contains("发件人: A"));
    }

    #[test]
    fn content_is_never_lost_line_for_line() {
        let body = "好的，收到。\n\n-- \n李四\n销售部\n\n-----原始邮件-----\n发件人: 王五\n\n请报价。";
        let s = strip_quotes(body);
        let total_lines = body.lines().count();
        let kept = s.new_content.lines().count() + s.quoted_content.lines().count();
        // 空行可能被 trim 掉，因此只要求非空行不丢
        let non_empty_lines = body.lines().filter(|l| !l.trim().is_empty()).count();
        let kept_non_empty = s
            .new_content
            .lines()
            .chain(s.quoted_content.lines())
            .filter(|l| !l.trim().is_empty())
            .count();
        assert_eq!(kept_non_empty, non_empty_lines);
        assert!(kept <= total_lines);
        let combined: Vec<&str> = s
            .new_content
            .lines()
            .chain(s.quoted_content.lines())
            .collect();
        for line in body.lines().filter(|l| !l.trim().is_empty()) {
            assert!(
                combined.iter().any(|c| *c == line),
                "原文行丢失: {line:?}"
            );
        }
    }
}
