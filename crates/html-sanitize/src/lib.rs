//! html-sanitize：邮件 HTML 安全清洗（独立 crate，安全基线 F10）。
//!
//! 规则：
//! - 标签白名单：只保留排版/表格/链接/图片等安全标签；`script`/`style`/`iframe`/`object`/`svg`/`svg` 内脚本、
//!   `form`/`meta`/`link`/`base` 等危险标签及内容整体丢弃；
//! - 属性白名单：事件处理器（`on*`）一律丢弃；`href` 仅允许 `http/https/mailto/tel`，
//!   且识别实体/控制字符混淆；`style` 做**声明级**清洗（只保留安全 CSS 声明，危险声明/属性单条丢弃）；
//!   `<style>` 块做保守 CSS 解析后保留安全规则（支持 `@media`；`@import`/`@font-face` 等一律丢弃）；
//!   `class`/`id` 仅保留简单标识符以便邮件自带 CSS 生效；
//! - **远程图片默认不加载**：`<img src="http(s)://…">` 在默认配置下改写为可见占位
//!   `[已阻止远程图片]`；只有 `allow_remote_images = true` 时才保留远程地址（并带
//!   `referrerpolicy="no-referrer"`）；CSS `url(...)` 同样遵循此策略（默认只允许 `data:image` 位图，
//!   去掉含远程/相对 URL 的声明）；`data:image/*` 仅允许 png/jpeg/gif/webp/bmp（拒绝 svg）；
//! - [`sanitize_document`] 输出可直接放进 `<iframe sandbox>` 的完整文档，并内嵌
//!   `Content-Security-Policy`（`default-src 'none'`）作为第二道防线；
//! - [`html_to_text`] 提供 HTML→纯文本提取（用于无 `text/plain` 邮件与摘要）。
//!
//! 本模块纯函数、无外部依赖，可独立测试。

/// 清洗选项。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SanitizeOptions {
    /// 是否允许加载远程图片（默认 `false`：阻止）。
    pub allow_remote_images: bool,
}

/// 空元素（无闭合标签）。
const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// 这些标签连同其内容一起丢弃。
const DROP_CONTENT_TAGS: &[&str] = &[
    "script",
    "style",
    "iframe",
    "frame",
    "frameset",
    "noframes",
    "object",
    "applet",
    "embed",
    "svg",
    "math",
    "noscript",
    "template",
    "title",
    "textarea",
    "select",
    "option",
    "button",
    "form",
    "xmp",
    "plaintext",
    "listing",
    "audio",
    "video",
    "canvas",
    "map",
];

/// 允许输出的标签（其余标签仅剥壳、保留内部文本）。
const ALLOWED_TAGS: &[&str] = &[
    "a", "abbr", "b", "big", "blockquote", "br", "caption", "center", "cite", "code", "col",
    "colgroup", "dd", "del", "div", "dl", "dt", "em", "figcaption", "figure", "h1", "h2", "h3",
    "h4", "h5", "h6", "hr", "i", "img", "ins", "li", "mark", "ol", "p", "pre", "q", "s", "small",
    "span", "strike", "strong", "sub", "sup", "table", "tbody", "td", "tfoot", "th", "thead",
    "time", "tr", "tt", "u", "ul", "wbr",
];

fn is_void(name: &str) -> bool {
    VOID_TAGS.contains(&name)
}

fn is_allowed_tag(name: &str) -> bool {
    ALLOWED_TAGS.contains(&name)
}

fn is_drop_content_tag(name: &str) -> bool {
    DROP_CONTENT_TAGS.contains(&name)
}

fn escape_attr(v: &str) -> String {
    let mut s = String::with_capacity(v.len() + 8);
    for c in v.chars() {
        match c {
            '&' => s.push_str("&amp;"),
            '"' => s.push_str("&quot;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            _ => s.push(c),
        }
    }
    s
}

fn escape_text(v: &str) -> String {
    let mut s = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            _ => s.push(c),
        }
    }
    s
}

/// 解码常见 HTML 实体与数字实体（用于 URL 方案检查与文本提取）。
fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c != '&' {
            out.push(c);
            i += 1;
            continue;
        }
        // 找 ';'（最多 12 个字符）
        let mut j = i + 1;
        let mut ent = String::new();
        while j < chars.len() && chars[j] != ';' && ent.len() < 12 {
            let n = chars[j];
            if n.is_ascii_alphanumeric() || n == '#' {
                ent.push(n);
                j += 1;
            } else {
                break;
            }
        }
        if j < chars.len() && chars[j] == ';' && !ent.is_empty() {
            let lower = ent.to_ascii_lowercase();
            let decoded: Option<char> = if let Some(hex) = lower.strip_prefix("#x") {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(dec) = lower.strip_prefix('#') {
                dec.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                match lower.as_str() {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some('\u{00a0}'),
                    "colon" => Some(':'),
                    "tab" => Some('\t'),
                    "newline" => Some('\n'),
                    "sol" => Some('/'),
                    "quest" => Some('?'),
                    "num" => Some('#'),
                    "period" => Some('.'),
                    // 排版/符号/空白类常见实体（营销邮件常用 &zwj; 等占位）
                    "zwj" => Some('\u{200d}'),
                    "zwnj" => Some('\u{200c}'),
                    "lrm" => Some('\u{200e}'),
                    "rlm" => Some('\u{200f}'),
                    "shy" => Some('\u{00ad}'),
                    "ensp" => Some('\u{2002}'),
                    "emsp" => Some('\u{2003}'),
                    "thinsp" => Some('\u{2009}'),
                    "hellip" => Some('…'),
                    "mdash" => Some('—'),
                    "ndash" => Some('–'),
                    "lsquo" => Some('‘'),
                    "rsquo" => Some('’'),
                    "ldquo" => Some('“'),
                    "rdquo" => Some('”'),
                    "laquo" => Some('«'),
                    "raquo" => Some('»'),
                    "copy" => Some('©'),
                    "reg" => Some('®'),
                    "trade" => Some('™'),
                    "times" => Some('×'),
                    "middot" => Some('·'),
                    "bull" => Some('•'),
                    "deg" => Some('°'),
                    "euro" => Some('€'),
                    "pound" => Some('£'),
                    "yen" => Some('¥'),
                    "sect" => Some('§'),
                    "para" => Some('¶'),
                    "larr" => Some('←'),
                    "rarr" => Some('→'),
                    "uarr" => Some('↑'),
                    "darr" => Some('↓'),
                    "hearts" => Some('♥'),
                    _ => None,
                }
            };
            if let Some(d) = decoded {
                out.push(d);
                i = j + 1;
                continue;
            }
        }
        out.push('&');
        i += 1;
    }
    out
}

/// 提取（并识别混淆后的）URL 方案：返回小写 scheme；相对 URL 返回 `None`。
fn url_scheme(raw: &str) -> Option<String> {
    let decoded = decode_entities(raw);
    // 去掉控制字符与空白（`java\tscript:`、`\0javascript:` 等）
    let cleaned: String = decoded
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect();
    let lower = cleaned.to_lowercase();
    let colon = lower.find(':')?;
    let before_colon = &lower[..colon];
    // 出现 / ? # 早于冒号 → 相对 URL
    if let Some(pos) = lower.find(['/', '?', '#']) {
        if pos < colon {
            return None;
        }
    }
    if before_colon.is_empty()
        || !before_colon
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
    {
        return None;
    }
    Some(before_colon.to_string())
}

fn is_safe_href(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    matches!(url_scheme(t).as_deref(), Some("http" | "https" | "mailto" | "tel"))
}

/// `data:image/*` 是否安全（只允许位图，拒绝可携带脚本的 svg）。
fn is_safe_data_image(raw: &str) -> bool {
    let cleaned: String = decode_entities(raw)
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect();
    let lower = cleaned.to_lowercase();
    if !lower.starts_with("data:image/") {
        return false;
    }
    let rest = &lower["data:image/".len()..];
    let Some(semi) = rest.find(';') else {
        return false;
    };
    let mime = &rest[..semi];
    let tail = &rest[semi..];
    matches!(mime, "png" | "jpeg" | "jpg" | "gif" | "webp" | "bmp")
        && tail.starts_with(";base64,")
}

/// 是否远程图片地址（http/https/协议相对）。
fn is_remote_image(raw: &str) -> bool {
    let decoded = decode_entities(raw);
    let cleaned: String = decoded
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect();
    let lower = cleaned.to_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("//")
}

fn escape_attr_decoded(v: &str) -> String {
    escape_attr(&decode_entities(v))
}

// ---------------------------------------------------------------------------
// CSS 清洗（声明级 + <style> 规则级）
// ---------------------------------------------------------------------------

const MAX_INLINE_STYLE_LEN: usize = 16_000;
const MAX_CSS_DECL_VALUE_LEN: usize = 6_000;
const MAX_CSS_SELECTOR_LEN: usize = 300;
const MAX_CSS_RULE_DECLS_LEN: usize = 8_000;
const MAX_CSS_SHEET_LEN: usize = 120_000;

/// 移除 CSS 注释 `/* ... */`（保留引号内文本；未闭合注释删除到结尾）。
fn strip_css_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            out.push(c);
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            out.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            let mut closed = false;
            while i + 1 < chars.len() {
                if chars[i] == '*' && chars[i + 1] == '/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                break;
            }
            out.push(' ');
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// 拆分 CSS 声明（`prop: value; ...`），忽略括号与引号内的分号。
fn split_css_declarations(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0usize;
    for c in input.chars() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            ';' if depth == 0 => {
                let t = cur.trim();
                if !t.is_empty() {
                    out.push(t.to_string());
                }
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    let t = cur.trim();
    if !t.is_empty() {
        out.push(t.to_string());
    }
    out
}

/// 括号与引号是否成对闭合。
fn css_value_structure_ok(v: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut depth = 0i32;
    for c in v.chars() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    quote.is_none() && depth == 0
}

/// 拆出末尾的 `!important`（兼容 `! important` / 大小写）。
fn split_css_important(val: &str) -> (&str, bool) {
    let t = val.trim_end();
    let lower = t.to_ascii_lowercase();
    if lower.ends_with("important") {
        let pos = t.len() - "important".len();
        let before = t[..pos].trim_end();
        if let Some(b) = before.strip_suffix('!') {
            return (b.trim_end(), true);
        }
    }
    (val, false)
}

fn is_forbidden_css_prop(prop: &str) -> bool {
    matches!(
        prop,
        "behavior" | "-moz-binding" | "-o-link" | "-o-link-source" | "binding"
    )
}

/// CSS `url(...)` 里的地址是否允许：仅 `data:image/*` 位图；远程 http(s)/`//` 仅在允许远程图时放行；相对地址拒绝。
fn css_url_allowed(raw: &str, opts: &SanitizeOptions) -> bool {
    let u = raw.trim();
    if u.is_empty() || u.len() > 4096 {
        return false;
    }
    if u.chars().any(|c| {
        c.is_control()
            || c.is_whitespace()
            || matches!(c, '"' | '\'' | '(' | ')' | '\\' | '<' | '>' | '`')
    }) {
        return false;
    }
    if is_safe_data_image(u) {
        return true;
    }
    if is_remote_image(u) {
        return opts.allow_remote_images;
    }
    false
}

/// 检查值里的函数调用：只允许常见安全函数与受控的 `url(...)`。
fn css_functions_allowed(value: &str, opts: &SanitizeOptions) -> bool {
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '(' {
            // 向前找函数名
            let mut k = i;
            while k > 0
                && (chars[k - 1].is_ascii_alphanumeric()
                    || chars[k - 1] == '-'
                    || chars[k - 1] == '_')
            {
                k -= 1;
            }
            let name: String = chars[k..i]
                .iter()
                .collect::<String>()
                .to_ascii_lowercase();
            if name.is_empty() {
                return false;
            }
            match name.as_str() {
                "rgb" | "rgba" | "hsl" | "hsla" | "calc" | "min" | "max" | "clamp"
                | "linear-gradient" | "repeating-linear-gradient" | "radial-gradient"
                | "repeating-radial-gradient" => {}
                "url" => {
                    // 取到配对的 `)`（尊重引号）；URL 内不允许再出现括号
                    let mut j = i + 1;
                    let mut quote: Option<char> = None;
                    while j < chars.len() {
                        let c = chars[j];
                        if let Some(q) = quote {
                            if c == q {
                                quote = None;
                            }
                        } else if c == '"' || c == '\'' {
                            quote = Some(c);
                        } else if c == ')' {
                            break;
                        }
                        j += 1;
                    }
                    if j >= chars.len() {
                        return false;
                    }
                    let inner: String = chars[i + 1..j].iter().collect();
                    let t = inner.trim();
                    let t = if t.len() >= 2
                        && ((t.starts_with('"') && t.ends_with('"'))
                            || (t.starts_with('\'') && t.ends_with('\'')))
                    {
                        &t[1..t.len() - 1]
                    } else {
                        t
                    };
                    if !css_url_allowed(t.trim(), opts) {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        i += 1;
    }
    true
}

/// 清洗单条 CSS 声明（`prop: value`）；不安全则返回 `None`。
fn sanitize_css_declaration(raw: &str, opts: &SanitizeOptions) -> Option<String> {
    let raw = raw.trim();
    if raw.len() > MAX_CSS_DECL_VALUE_LEN + 128 {
        return None;
    }
    let (prop_raw, val_raw) = raw.split_once(':')?;
    let prop = prop_raw.trim().to_ascii_lowercase();
    if prop.is_empty() || prop.len() > 48 {
        return None;
    }
    let first = prop.chars().next()?;
    if !(first.is_ascii_alphabetic() || first == '-') {
        return None;
    }
    if !prop
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    if is_forbidden_css_prop(&prop) {
        return None;
    }
    // 换行/制表符等归一为空格
    let normalized: String = val_raw
        .chars()
        .map(|c| {
            if matches!(c, '\t' | '\n' | '\r' | '\u{000c}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let val = strip_css_comments(normalized.trim());
    let val = val.trim();
    if val.is_empty() || val.len() > MAX_CSS_DECL_VALUE_LEN {
        return None;
    }
    let (core, important) = split_css_important(val);
    let core = core.trim();
    if core.is_empty() {
        return None;
    }
    // 反斜杠转义、尖括号、花括号、@、反引号、控制字符一律拒绝（防 CSS 转义混淆与标签注入）
    if core.chars().any(|c| {
        c.is_control() || matches!(c, '\\' | '<' | '>' | '{' | '}' | '@' | '`')
    }) {
        return None;
    }
    if !css_value_structure_ok(core) {
        return None;
    }
    let lower = core.to_ascii_lowercase();
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains("javascript:")
        || compact.contains("vbscript:")
        || compact.contains("expression(")
        || compact.contains("behavior:")
        || compact.contains("-moz-binding")
        || compact.contains("progid:")
        || compact.contains("@import")
    {
        return None;
    }
    if !css_functions_allowed(core, opts) {
        return None;
    }
    // 不允许固定定位覆盖阅读区域（保留 absolute/relative 等邮件布局常用值）
    if prop == "position" && (compact.contains("fixed") || compact.contains("sticky")) {
        return None;
    }
    let mut out = format!("{}:{}", prop, core);
    if important {
        out.push_str(" !important");
    }
    Some(out)
}

/// 清洗声明块（多个声明以 `;` 分隔），只保留安全声明。
fn sanitize_style_declarations(input: &str, opts: &SanitizeOptions, max_len: usize) -> String {
    let mut out = String::new();
    for decl in split_css_declarations(input) {
        if let Some(clean) = sanitize_css_declaration(&decl, opts) {
            if out.len() + clean.len() + 1 > max_len {
                break;
            }
            if !out.is_empty() {
                out.push(';');
            }
            out.push_str(&clean);
        }
    }
    out
}

/// 清洗内联 `style` 属性值（先解码 HTML 实体再按声明过滤）。
fn sanitize_inline_style(raw: &str, opts: &SanitizeOptions) -> String {
    let decoded = decode_entities(raw);
    let no_comments = strip_css_comments(&decoded);
    sanitize_style_declarations(&no_comments, opts, MAX_INLINE_STYLE_LEN)
}

/// 清洗 CSS 选择器；含危险字符/针对内部占位 class 的选择器返回空串（整条规则丢弃）。
fn sanitize_css_selector(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() || s.len() > MAX_CSS_SELECTOR_LEN {
        return String::new();
    }
    let lower = s.to_ascii_lowercase();
    if lower.contains("remote-img-blocked")
        || lower.contains("url(")
        || lower.contains("expression")
        || lower.contains("javascript:")
        || lower.contains('@')
    {
        return String::new();
    }
    let mut cleaned = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            cleaned.push(' ');
            continue;
        }
        if matches!(c, '\\' | '<' | '{' | '}' | ';' | '@' | '`') {
            return String::new();
        }
        cleaned.push(c);
    }
    let trimmed = cleaned.trim().to_string();
    if trimmed.is_empty() {
        return String::new();
    }
    // 至少要有一个标签/类/ID/通配/属性选择符
    if trimmed
        .chars()
        .all(|c| !c.is_alphanumeric() && !matches!(c, '*' | '.' | '#' | '['))
    {
        return String::new();
    }
    trimmed
}

/// `@media` 条件白名单（只允许常见媒体查询字符）。
fn is_safe_css_media(cond: &str) -> bool {
    let t = cond.trim();
    if t.is_empty() || t.len() > 200 {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if lower.contains("url(")
        || lower.contains("expression")
        || lower.contains("javascript:")
        || lower.contains("/*")
    {
        return false;
    }
    t.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(c, ' ' | '\t' | '\n' | '\r' | '(' | ')' | ':' | ',' | '-' | '.' | '_')
            || !c.is_ascii()
    })
}

/// 从 `{` 开始取配对的花括号内容；返回 (内容, 右括号之后的位置)。
fn take_braced_block(src: &str, open: usize) -> Option<(&str, usize)> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    if open >= len || bytes[open] != b'{' {
        return None;
    }
    let content_start = open + 1;
    let mut i = content_start;
    let mut depth = 1usize;
    let mut quote: Option<u8> = None;
    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&src[content_start..i], i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    Some((&src[content_start..], len))
}

/// 找规则块的 `{`：`Ok(pos)`；遇到游离 `}` 或无 `{` 返回 `Err(下一个扫描位置)`。
fn find_rule_brace(src: &str, start: usize) -> Result<usize, usize> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut quote: Option<u8> = None;
    let mut bracket = 0usize;
    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' if bracket == 0 => return Ok(i),
            b'}' if bracket == 0 => return Err(i + 1),
            _ => {}
        }
        i += 1;
    }
    Err(len)
}

/// 找 at-rule 的前导结束符：返回 (位置, `{` 或 `;`)。
fn find_at_rule_end(src: &str, start: usize) -> (usize, Option<u8>) {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut quote: Option<u8> = None;
    let mut paren = 0usize;
    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'{' if paren == 0 => return (i, Some(b'{')),
            b';' if paren == 0 => return (i, Some(b';')),
            _ => {}
        }
        i += 1;
    }
    (len, None)
}

fn sanitize_css_rules(src: &str, opts: &SanitizeOptions, out: &mut String, depth: usize) {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        if bytes[i] == b'@' {
            let ns = i + 1;
            let mut j = ns;
            while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
                j += 1;
            }
            let name = src[ns..j].to_ascii_lowercase();
            let (end, term) = find_at_rule_end(src, j);
            match term {
                Some(b'{') => {
                    let Some((block, after)) = take_braced_block(src, end) else {
                        break;
                    };
                    // 只保留一层 @media；@import/@font-face/@keyframes 等全部丢弃
                    if name == "media" && depth == 0 {
                        let cond = src[j..end].trim();
                        if is_safe_css_media(cond) {
                            let mut inner = String::new();
                            sanitize_css_rules(block, opts, &mut inner, depth + 1);
                            if !inner.is_empty()
                                && out.len() + inner.len() + cond.len() < MAX_CSS_SHEET_LEN
                            {
                                out.push_str("@media ");
                                out.push_str(cond);
                                out.push('{');
                                out.push_str(&inner);
                                out.push('}');
                            }
                        }
                    }
                    i = after;
                }
                Some(b';') => i = end + 1,
                _ => break,
            }
            continue;
        }
        match find_rule_brace(src, i) {
            Ok(brace) => {
                let selector = sanitize_css_selector(&src[i..brace]);
                let Some((block, after)) = take_braced_block(src, brace) else {
                    break;
                };
                i = after;
                if selector.is_empty() {
                    continue;
                }
                let decls = sanitize_style_declarations(block, opts, MAX_CSS_RULE_DECLS_LEN);
                if decls.is_empty() {
                    continue;
                }
                if out.len() + selector.len() + decls.len() > MAX_CSS_SHEET_LEN {
                    break;
                }
                out.push_str(&selector);
                out.push('{');
                out.push_str(&decls);
                out.push('}');
            }
            Err(next) => {
                if next <= i {
                    break;
                }
                i = next;
            }
        }
    }
}

/// 清洗整段 `<style>` 文本：保守解析规则，只保留安全规则与声明。
fn sanitize_css_stylesheet(css: &str, opts: &SanitizeOptions) -> String {
    let cleaned = strip_css_comments(css);
    let mut out = String::new();
    sanitize_css_rules(&cleaned, opts, &mut out, 0);
    out
}

/// `class` 属性：仅保留简单标识符，过滤内部占位 class，防止伪造/注入。
fn sanitize_class_attr(raw: &str) -> String {
    let decoded = decode_entities(raw);
    let mut out: Vec<&str> = Vec::new();
    let mut total = 0usize;
    for tok in decoded.split_whitespace() {
        if tok.len() > 64 || total + tok.len() > 256 {
            continue;
        }
        if tok.eq_ignore_ascii_case("remote-img-blocked") {
            continue;
        }
        if tok
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        {
            out.push(tok);
            total += tok.len() + 1;
        }
    }
    out.join(" ")
}

fn is_simple_id(v: &str) -> bool {
    let t = v.trim();
    !t.is_empty()
        && t.len() <= 64
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn is_simple_token(v: &str) -> bool {
    v.len() <= 64
        && v.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, ' ' | '#' | '%' | '-' | '+' | '.' | ',' | '_')
        })
}

fn allowed_attr(tag: &str, attr: &str) -> bool {
    match attr {
        // 这些属性在任意允许标签上都可保留（值会被逐个校验/转义）
        "title" | "dir" | "lang" | "align" | "valign" | "width" | "height" | "class" | "id" => {
            return true
        }
        "style" => return true,
        _ => {}
    }
    match tag {
        "a" => matches!(attr, "href" | "name"),
        "img" => matches!(attr, "src" | "alt" | "border"),
        "table" => matches!(attr, "border" | "cellpadding" | "cellspacing" | "bgcolor"),
        "td" | "th" => matches!(attr, "colspan" | "rowspan" | "bgcolor" | "nowrap"),
        "col" | "colgroup" => matches!(attr, "span"),
        "ol" => matches!(attr, "start" | "type"),
        "ul" => matches!(attr, "type"),
        "li" => matches!(attr, "value"),
        "blockquote" | "q" => matches!(attr, "cite"),
        _ => false,
    }
}

/// 清洗后的 img 输出：或 `<img …>`，或阻止远程图片的可见占位。
fn render_img(attrs: &[(String, String)], opts: &SanitizeOptions) -> String {
    let src = attrs
        .iter()
        .find(|(k, _)| k == "src")
        .map(|(_, v)| v.trim().to_string())
        .unwrap_or_default();
    let alt = attrs
        .iter()
        .find(|(k, _)| k == "alt")
        .map(|(_, v)| decode_entities(v).trim().to_string())
        .unwrap_or_default();

    let mut out = String::new();
    let mut blocked_reason: Option<&str> = None;

    if !src.is_empty() {
        if is_safe_data_image(&src) {
            out.push_str(&format!("<img src=\"{}\"", escape_attr(src.trim())));
        } else if is_remote_image(&src) {
            if opts.allow_remote_images {
                out.push_str(&format!("<img src=\"{}\"", escape_attr(src.trim())));
            } else {
                blocked_reason = Some("远程图片默认不加载");
            }
        } else if src.to_lowercase().starts_with("cid:") {
            blocked_reason = Some("内嵌图片（cid）暂不渲染");
        } else if !src.is_empty() {
            blocked_reason = Some("不安全的图片地址已阻止");
        }
    }

    if let Some(reason) = blocked_reason {
        let label = if alt.is_empty() {
            format!("[已阻止图片：{reason}]")
        } else {
            format!("[已阻止图片：{alt} · {reason}]")
        };
        return format!(
            "<span class=\"remote-img-blocked\" title=\"{}\">{}</span>",
            escape_attr(reason),
            escape_text(&label)
        );
    }

    if opts.allow_remote_images && is_remote_image(&src) {
        out.push_str(" referrerpolicy=\"no-referrer\" loading=\"lazy\"");
    }
    if !alt.is_empty() {
        out.push_str(&format!(" alt=\"{}\"", escape_attr(&alt)));
    }
    for (k, v) in attrs {
        match k.as_str() {
            "style" => {
                let cleaned = sanitize_inline_style(v, opts);
                if !cleaned.is_empty() {
                    out.push_str(&format!(" style=\"{}\"", escape_attr(&cleaned)));
                }
            }
            "title" => {
                out.push_str(&format!(" title=\"{}\"", escape_attr(v)));
            }
            "class" => {
                let cleaned = sanitize_class_attr(v);
                if !cleaned.is_empty() {
                    out.push_str(&format!(" class=\"{}\"", escape_attr(&cleaned)));
                }
            }
            "id" => {
                let decoded = decode_entities(v);
                let t = decoded.trim();
                if is_simple_id(t) {
                    out.push_str(&format!(" id=\"{}\"", escape_attr(t)));
                }
            }
            "width" | "height" | "border" => {
                if is_simple_token(v.trim()) {
                    out.push_str(&format!(" {}=\"{}\"", k, escape_attr(v.trim())));
                }
            }
            _ => {}
        }
    }
    out.push('>');
    out
}

fn render_open_tag(name: &str, attrs: &[(String, String)], opts: &SanitizeOptions) -> (String, bool) {
    if name == "img" {
        return (render_img(attrs, opts), true);
    }
    let mut out = format!("<{name}");
    let mut has_href = false;
    for (k, v) in attrs {
        if !allowed_attr(name, k) {
            continue;
        }
        match (name, k.as_str()) {
            ("a", "href") => {
                if is_safe_href(v) {
                    out.push_str(&format!(" href=\"{}\"", escape_attr_decoded(v.trim())));
                    has_href = true;
                }
            }
            ("blockquote" | "q", "cite") => {
                if is_safe_href(v) {
                    out.push_str(&format!(" cite=\"{}\"", escape_attr_decoded(v.trim())));
                }
            }
            (_, "style") => {
                let cleaned = sanitize_inline_style(v, opts);
                if !cleaned.is_empty() {
                    out.push_str(&format!(" style=\"{}\"", escape_attr(&cleaned)));
                }
            }
            (_, "class") => {
                let cleaned = sanitize_class_attr(v);
                if !cleaned.is_empty() {
                    out.push_str(&format!(" class=\"{}\"", escape_attr(&cleaned)));
                }
            }
            (_, "id") => {
                let decoded = decode_entities(v);
                let t = decoded.trim();
                if is_simple_id(t) {
                    out.push_str(&format!(" id=\"{}\"", escape_attr(t)));
                }
            }
            (_, "title" | "alt" | "name") => {
                out.push_str(&format!(" {k}=\"{}\"", escape_attr_decoded(v)));
            }
            (_, "dir" | "lang") => {
                if is_simple_token(v.trim()) {
                    out.push_str(&format!(" {k}=\"{}\"", escape_attr_decoded(v.trim())));
                }
            }
            (_, "bgcolor") => {
                if is_simple_token(v.trim()) || v.trim().starts_with('#') && is_simple_token(&v.trim()[1..]) {
                    out.push_str(&format!(" bgcolor=\"{}\"", escape_attr_decoded(v.trim())));
                }
            }
            _ => {
                if is_simple_token(v.trim()) {
                    out.push_str(&format!(" {k}=\"{}\"", escape_attr_decoded(v.trim())));
                }
            }
        }
    }
    if name == "a" && has_href {
        out.push_str(" target=\"_blank\" rel=\"noopener noreferrer nofollow\"");
    }
    out.push('>');
    (out, false)
}

/// 从 `<style>` 开始标签之后的位置取出原始 CSS 文本与闭合标签之后的位置（相对偏移）。
/// 未闭合时消费到结尾（与浏览器 raw-text 元素行为一致）。
fn take_raw_style(rest: &str) -> (&str, usize) {
    let lower = rest.to_ascii_lowercase();
    let bytes = rest.as_bytes();
    let needle = "</style";
    let mut from = 0usize;
    while let Some(p) = lower[from..].find(needle) {
        let pos = from + p;
        let after_name = pos + needle.len();
        let next = bytes.get(after_name).copied();
        let boundary = matches!(
            next,
            None | Some(b'>') | Some(b'/') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
        );
        if boundary {
            if let Some(gt) = rest[after_name..].find('>') {
                return (&rest[..pos], after_name + gt + 1);
            }
            return (&rest[..pos], rest.len());
        }
        from = after_name;
    }
    (rest, rest.len())
}

/// 对 HTML 片段做安全清洗（输出可嵌入页面的安全 HTML 片段）。
pub fn sanitize_html(html: &str, opts: &SanitizeOptions) -> String {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(html.len());
    let mut stack: Vec<String> = Vec::new();
    let mut skip_stack: Vec<String> = Vec::new();
    let mut text_start = 0usize;

    macro_rules! flush_text {
        ($end:expr) => {
            if $end > text_start {
                let seg = &html[text_start..$end];
                if skip_stack.is_empty() {
                    out.push_str(&escape_text(seg));
                }
            }
        };
    }

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let seg_end = i;
        // 注释
        if html[i..].starts_with("<!--") {
            flush_text!(seg_end);
            i = match html[i + 4..].find("-->") {
                Some(p) => i + 4 + p + 3,
                None => len,
            };
            text_start = i;
            continue;
        }
        // doctype / 处理指令 / CDATA
        if html[i..].starts_with("<!") || html[i..].starts_with("<?") {
            flush_text!(seg_end);
            i = match html[i..].find('>') {
                Some(p) => i + p + 1,
                None => len,
            };
            text_start = i;
            continue;
        }
        // 闭合标签
        if html[i..].starts_with("</") {
            let mut j = i + 2;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let ns = j;
            while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b':') {
                j += 1;
            }
            let name = html[ns..j].to_ascii_lowercase();
            let Some(gt) = html[j..].find('>') else {
                // 未闭合的 "<"：当普通文本
                i += 1;
                continue;
            };
            flush_text!(seg_end);
            i = j + gt + 1;
            text_start = i;
            if name.is_empty() {
                continue;
            }
            if !skip_stack.is_empty() {
                if let Some(pos) = skip_stack.iter().rposition(|n| *n == name) {
                    skip_stack.truncate(pos);
                }
                continue;
            }
            if is_void(&name) || !is_allowed_tag(&name) || is_drop_content_tag(&name) {
                continue;
            }
            if let Some(pos) = stack.iter().rposition(|n| *n == name) {
                while stack.len() > pos {
                    let t = stack.pop().unwrap();
                    out.push_str(&format!("</{t}>"));
                }
            }
            continue;
        }
        // 开始标签：`<` 后必须紧跟 ASCII 字母
        if i + 1 >= len || !bytes[i + 1].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        let ns = j;
        while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-' || bytes[j] == b':') {
            j += 1;
        }
        let name = html[ns..j].to_ascii_lowercase();
        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut self_closing = false;
        let mut closed = false;
        while j < len {
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= len {
                break;
            }
            if bytes[j] == b'>' {
                j += 1;
                closed = true;
                break;
            }
            if bytes[j] == b'/' {
                if j + 1 < len && bytes[j + 1] == b'>' {
                    self_closing = true;
                    j += 2;
                    closed = true;
                    break;
                }
                j += 1;
                continue;
            }
            // 属性名
            let an = j;
            while j < len
                && !bytes[j].is_ascii_whitespace()
                && bytes[j] != b'='
                && bytes[j] != b'>'
                && bytes[j] != b'/'
            {
                j += 1;
            }
            let aname = html[an..j].to_ascii_lowercase();
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let mut aval = String::new();
            if j < len && bytes[j] == b'=' {
                j += 1;
                while j < len && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < len && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let q = bytes[j];
                    j += 1;
                    let vs = j;
                    while j < len && bytes[j] != q {
                        j += 1;
                    }
                    aval = html[vs..j].to_string();
                    if j < len {
                        j += 1;
                    }
                } else {
                    let vs = j;
                    while j < len && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                        j += 1;
                    }
                    aval = html[vs..j].to_string();
                }
            }
            if !aname.is_empty() {
                attrs.push((aname, aval));
            }
        }
        if !closed {
            // 标签未闭合：丢弃到结尾（保守）
            flush_text!(seg_end);
            i = len;
            text_start = i;
            break;
        }
        flush_text!(seg_end);
        i = j;
        text_start = i;

        if !skip_stack.is_empty() {
            if is_drop_content_tag(&name) && !self_closing && !is_void(&name) {
                skip_stack.push(name);
            }
            continue;
        }

        // 原始文本 `<style>`：保守清洗 CSS 后保留（只限 skip_stack 为空时）
        if name == "style" {
            let (raw_css, after) = take_raw_style(&html[i..]);
            i += after;
            text_start = i;
            let cleaned = sanitize_css_stylesheet(raw_css, opts);
            if !cleaned.is_empty() {
                out.push_str("<style>");
                out.push_str(&cleaned);
                out.push_str("</style>");
            }
            continue;
        }

        if is_drop_content_tag(&name) {
            if !self_closing && !is_void(&name) {
                skip_stack.push(name);
            }
            continue;
        }
        if !is_allowed_tag(&name) {
            continue;
        }
        let (rendered, special_void) = render_open_tag(&name, &attrs, opts);
        out.push_str(&rendered);
        if special_void || is_void(&name) {
            continue;
        }
        stack.push(name);
        let _ = self_closing;
    }
    if text_start < len && skip_stack.is_empty() {
        out.push_str(&escape_text(&html[text_start..]));
    }
    while let Some(t) = stack.pop() {
        out.push_str(&format!("</{t}>"));
    }
    out
}

const BASE_CSS: &str = "\
html,body{margin:0;padding:0;background:#ffffff;color:#1f2430;}\
body{font-family:system-ui,-apple-system,'Segoe UI','Microsoft YaHei',sans-serif;font-size:14px;line-height:1.6;word-break:break-word;padding:2px;}\
img{max-width:100%;height:auto;}\
a{color:#4f5ff5;}\
pre{white-space:pre-wrap;word-break:break-word;background:#f6f7fb;padding:8px;border-radius:6px;}\
blockquote{margin:6px 0;padding:2px 10px;border-left:3px solid #d5d9e4;color:#4b5263;}\
table{border-collapse:collapse;max-width:100%;}\
td,th{padding:4px 6px;}\
.remote-img-blocked{display:inline-block;background:#f1f3fb;border:1px dashed #c5cad6;color:#6b7280;font-size:12px;padding:3px 8px;border-radius:6px;}\
";

/// 将 HTML 中形如 `src="cid:xxx"` 的引用替换为调用方提供的安全 `data:image/...;base64,...` 地址。
///
/// 只处理标签内的 `src` 属性（引号包围或未加引号），文本节点中的 `cid:` 不会被改写。
/// `cid_map` 的键应为规范化后的 Content-ID（去尖括号、trim、小写），值必须由调用方保证是
/// 位图 `data:` URL；替换结果仍会经过 [`sanitize_html`] 的图片白名单校验。
pub fn resolve_cid_sources(html: &str, cid_map: &std::collections::HashMap<String, String>) -> String {
    if cid_map.is_empty() || !html.to_ascii_lowercase().contains("cid:") {
        return html.to_string();
    }
    let b = html.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(html.len());
    let mut i = 0usize;
    let mut in_tag = false;
    let mut last = 0usize;
    while i < n {
        let c = b[i];
        if c == b'<' {
            in_tag = true;
            i += 1;
            continue;
        }
        if c == b'>' {
            in_tag = false;
            i += 1;
            continue;
        }
        if !in_tag {
            i += 1;
            continue;
        }
        if c == b'<' {
            i += 1;
            continue;
        }
        // 必须位于属性名边界：前面是空白
        let prev_ws = i == 0 || matches!(b[i - 1], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/');
        if prev_ws && i + 3 <= n && b[i..i + 3].eq_ignore_ascii_case(b"src") {
            let mut j = i + 3;
            while j < n && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < n && b[j] == b'=' {
                j += 1;
                while j < n && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < n {
                    let (vstart, vend, next) = if b[j] == b'"' || b[j] == b'\'' {
                        let q = b[j];
                        let vs = j + 1;
                        let mut ve = vs;
                        while ve < n && b[ve] != q {
                            ve += 1;
                        }
                        (vs, ve, (ve + 1).min(n))
                    } else {
                        let vs = j;
                        let mut ve = vs;
                        while ve < n && !b[ve].is_ascii_whitespace() && b[ve] != b'>' {
                            ve += 1;
                        }
                        (vs, ve, ve)
                    };
                    let val = &html[vstart..vend];
                    let val_trim = val.trim();
                    if val_trim.len() > 4 && val_trim.to_ascii_lowercase().starts_with("cid:") {
                        let id = val_trim[4..]
                            .trim()
                            .trim_start_matches('<')
                            .trim_end_matches('>')
                            .trim()
                            .to_ascii_lowercase();
                        if let Some(data_url) = cid_map.get(&id) {
                            out.push_str(&html[last..vstart]);
                            out.push_str(data_url);
                            last = vend;
                        }
                    }
                    i = next;
                    continue;
                }
            }
        }
        i += 1;
    }
    out.push_str(&html[last..]);
    out
}

/// 注入邮件预览文档的固定行为脚本，只做两件事：
/// 1. 读取内容高度并以 `postMessage` 发给父窗口（用于气泡自适应高度）；
/// 2. 用户单击正文的非控件区域（非链接/按钮/输入、非滚动条、无选中文字、非双击）时，
///    向父窗口发一条 `{"type":"expand"}` 信号，由父页面打开全屏阅读层；
/// 3. 按下 Esc 时向父窗口发 `{"type":"escape"}` 信号，让全屏阅读层在焦点位于 iframe 内时也能关闭。
/// 脚本不读取、不发送任何邮件正文或表单数据，也不发起网络请求。
///
/// 该常量文本的 SHA-256（见 [`frame_script_sha256`]）同时登记在：
/// - 文档自身的 `<meta http-equiv="Content-Security-Policy">`（`script-src`）；
/// - `src-tauri/tauri.conf.json` 应用级 CSP 的 `script-src`（srcdoc iframe 继承）。
///
/// 任何改动都必须同步更新两处哈希，否则脚本会被拦截（测试 `frame_script_hash_registered_in_tauri_csp`
/// 会校验 tauri.conf.json 一致性）。
pub const FRAME_SCRIPT: &str = r#"(function(){var last=-1,t=null;function send(){t=null;var d=document.documentElement,b=document.body;var h=Math.ceil(Math.max(d?d.scrollHeight:0,b?b.scrollHeight:0,b?b.offsetHeight:0));if(h>0&&h!==last){last=h;try{parent.postMessage({source:"mailthread-frame",type:"height",height:h},"*");}catch(e){}}}function s(){if(t===null){t=setTimeout(send,40);}}if(typeof ResizeObserver!=="undefined"){try{var ro=new ResizeObserver(s);ro.observe(document.documentElement);if(document.body){ro.observe(document.body);}}catch(e){}}window.addEventListener("load",s);window.addEventListener("resize",s);document.addEventListener("load",s,true);if(document.readyState==="loading"){document.addEventListener("DOMContentLoaded",s);}send();s();var ct=null;function hasSel(){try{var g=window.getSelection?window.getSelection():null;return !!(g&&String(g).length>0);}catch(e){return false;}}function isCtl(el){while(el&&el.nodeType===1){var n=el.tagName;if(n==="A"||n==="BUTTON"||n==="INPUT"||n==="SELECT"||n==="TEXTAREA"||n==="LABEL"||n==="SUMMARY"||n==="VIDEO"||n==="AUDIO")return true;el=el.parentElement;}return false;}document.addEventListener("click",function(ev){try{if(ev.defaultPrevented||ev.button||ev.ctrlKey||ev.metaKey||ev.shiftKey||ev.altKey)return;var d=document.documentElement;if(ev.clientX>d.clientWidth||ev.clientY>d.clientHeight)return;if(isCtl(ev.target))return;if(ct){clearTimeout(ct);}ct=setTimeout(function(){ct=null;if(hasSel())return;try{parent.postMessage({source:"mailthread-frame",type:"expand"},"*");}catch(e){}},260);}catch(e){}},false);document.addEventListener("dblclick",function(){if(ct){clearTimeout(ct);ct=null;}},true);document.addEventListener("mousedown",function(ev){if(ev.detail>1&&ct){clearTimeout(ct);ct=null;}},true);document.addEventListener("keydown",function(ev){if(ev.key==="Escape"){try{parent.postMessage({source:"mailthread-frame",type:"escape"},"*");}catch(e){}}},false);})();"#;

/// [`FRAME_SCRIPT`] 的 CSP 哈希关键字（`sha256-<Base64>`）。
pub fn frame_script_sha256() -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(FRAME_SCRIPT.as_bytes());
    format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    )
}

/// 输出可直接放入 `<iframe sandbox="allow-scripts ...">` 的完整安全文档（含 CSP 二次防线与基础样式）。
///
/// 文档内联只允许两段内容：清洗后的邮件样式，以及末尾注入的 [`FRAME_SCRIPT`]（按 SHA-256 哈希精确放行）；
/// 邮件里原有的 `<script>` 已被 [`sanitize_html`] 剥离，且哈希不匹配的脚本仍会被 `script-src` 拦截。
pub fn sanitize_document(html: &str, opts: &SanitizeOptions) -> String {
    let body = sanitize_html(html, opts);
    let script_csp = format!("script-src '{}'", frame_script_sha256());
    let csp = if opts.allow_remote_images {
        format!(
            "default-src 'none'; img-src data: https: http:; style-src 'unsafe-inline'; font-src 'none'; media-src 'none'; {script_csp}; object-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none';"
        )
    } else {
        format!(
            "default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src 'none'; media-src 'none'; {script_csp}; object-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none';"
        )
    };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\"><style>{BASE_CSS}</style></head><body>{body}<script>{FRAME_SCRIPT}</script></body></html>"
    )
}

fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "li"
            | "tr"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "blockquote"
            | "pre"
            | "table"
            | "ul"
            | "ol"
            | "dl"
            | "dt"
            | "dd"
            | "hr"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "center"
    )
}

/// HTML → 纯文本（用于无 text/plain 的邮件展示与摘要；script/style 等内容丢弃）。
pub fn html_to_text(html: &str) -> String {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut raw = String::new();
    let mut i = 0usize;
    let mut skip: Vec<String> = Vec::new();
    for _ in 0..4 {
        raw.push('\n');
    }
    while i < len {
        if bytes[i] != b'<' {
            let start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            if skip.is_empty() {
                raw.push_str(&decode_entities(&html[start..i]));
            }
            continue;
        }
        // 标签
        if html[i..].starts_with("<!--") {
            i = match html[i + 4..].find("-->") {
                Some(p) => i + 4 + p + 3,
                None => len,
            };
            continue;
        }
        if html[i..].starts_with("<!") || html[i..].starts_with("<?") {
            i = match html[i..].find('>') {
                Some(p) => i + p + 1,
                None => len,
            };
            continue;
        }
        let closing = html[i..].starts_with("</");
        let mut j = if closing { i + 2 } else { i + 1 };
        let ns = j;
        while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
            j += 1;
        }
        let name = html[ns..j].to_ascii_lowercase();
        let Some(gt_pos) = html[j..].find('>') else {
            i += 1;
            continue;
        };
        let tag_end = j + gt_pos;
        let self_closing = tag_end > i && bytes[tag_end - 1] == b'/';
        i = tag_end + 1;
        if name.is_empty() {
            continue;
        }
        if !skip.is_empty() {
            if closing {
                if let Some(pos) = skip.iter().rposition(|n| *n == name) {
                    skip.truncate(pos);
                }
            } else if is_drop_content_tag(&name) && !self_closing && !is_void(&name) {
                skip.push(name);
            }
            continue;
        }
        if !closing && is_drop_content_tag(&name) && !self_closing && !is_void(&name) {
            skip.push(name);
            continue;
        }
        if name == "br" {
            raw.push('\n');
        } else if is_block_tag(&name) {
            raw.push('\n');
            if !closing && matches!(name.as_str(), "li") {
                raw.push_str("- ");
            }
        } else if matches!(name.as_str(), "td" | "th") {
            raw.push(' ');
        }
    }

    // 规范化：每行去首尾空白、压缩行内空白、连续空行最多一个；
    // 去掉零宽字符（\u200B-\u200D / \u2060 / \uFEFF）——营销邮件常用它们做占位，
    // 留着会在纯文本里变成看不到的神秘字符。
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(*c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}'))
        .collect();
    let mut lines: Vec<String> = Vec::new();
    for line in cleaned.replace('\u{00a0}', " ").split('\n') {
        let collapsed: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            if !lines.is_empty() && lines.last().map(|l| !l.is_empty()).unwrap_or(false) {
                lines.push(String::new());
            }
        } else {
            lines.push(collapsed);
        }
    }
    while lines.last().map(|l| l.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    lines.join("\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocked(html: &str) -> String {
        sanitize_html(html, &SanitizeOptions::default())
    }

    #[test]
    fn strips_scripts_and_event_handlers() {
        let html = r#"<p onclick="alert(1)">Hello</p><script>alert('x')</script><img src="https://evil.test/track.png" onerror="alert(2)"><a href="javascript:alert(3)" onmouseover="x()">click</a>"#;
        let out = blocked(html);
        assert!(!out.to_lowercase().contains("<script"));
        assert!(!out.to_lowercase().contains("alert('x')"));
        assert!(!out.to_lowercase().contains("onclick"));
        assert!(!out.to_lowercase().contains("onerror"));
        assert!(!out.to_lowercase().contains("onmouseover"));
        assert!(!out.to_lowercase().contains("javascript:"));
        assert!(out.contains("Hello"));
        assert!(out.contains("click"));
        assert!(!out.contains("evil.test"), "远程图片地址不应出现在默认输出中");
        assert!(out.contains("remote-img-blocked"));
    }

    #[test]
    fn blocks_entity_obfuscated_javascript_urls() {
        for href in [
            "jav&#x61;script:alert(1)",
            "java&#115;cript:alert(1)",
            "java\tscript:alert(1)",
            "&#106;avascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "javascript&colon;alert(1)",
            "data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
            "vbscript:msgbox(1)",
            "file:///C:/Windows/system32/",
        ] {
            let out = blocked(&format!("<a href=\"{href}\">x</a>"));
            assert!(!out.contains("href="), "危险链接应被丢弃: {href} -> {out}");
            assert!(out.contains(">x</a>"));
        }
        let ok = blocked(r#"<a href="https://example.com/a?b=1&amp;c=2" target="_self">ok</a>"#);
        assert!(ok.contains("href=\"https://example.com/a?b=1&amp;c=2\""));
        assert!(ok.contains("rel=\"noopener noreferrer nofollow\""));
        assert!(ok.contains("target=\"_blank\""));
        assert!(!ok.contains("target=\"_self\""), "不接受来信指定的 target");
    }

    #[test]
    fn remote_images_blocked_by_default_and_allowed_on_opt_in() {
        let html = r#"<p>hi</p><img src="https://cdn.example.com/a.png" alt="logo" width="100" onload="x()">"#;
        let out = blocked(html);
        assert!(!out.contains("https://cdn.example.com/a.png"));
        assert!(out.contains("remote-img-blocked"));
        assert!(out.contains("logo"));

        let allow = sanitize_html(
            html,
            &SanitizeOptions {
                allow_remote_images: true,
            },
        );
        assert!(allow.contains("src=\"https://cdn.example.com/a.png\""));
        assert!(allow.contains("referrerpolicy=\"no-referrer\""));
        assert!(!allow.contains("onload"));
    }

    #[test]
    fn allows_only_raster_data_images_and_blocks_svg() {
        let png = "data:image/png;base64,iVBORw0KGgo=";
        let out = blocked(&format!("<img src=\"{png}\" alt=\"p\">"));
        assert!(out.contains(&format!("src=\"{png}\"")));
        let out = blocked("<img src=\"data:image/svg+xml;base64,PHN2Zz48c2NyaXB0PmFsZXJ0KDEpPC9zY3JpcHQ+PC9zdmc+\">");
        assert!(!out.contains("data:image/svg+xml"));
        assert!(out.contains("remote-img-blocked") || out.contains("已阻止"));
    }

    #[test]
    fn drops_dangerous_elements_with_content() {
        let html = r#"<div>before<iframe src="https://evil.test">secret</iframe><svg onload="alert(1)"><circle/></svg><style>body{background:url(https://evil.test/x)}</style><object data="x">obj</object><form action="https://evil.test"><input name="p"><button>send</button></form>after</div>"#;
        let out = blocked(html);
        assert!(out.contains("before"));
        assert!(out.contains("after"));
        for bad in ["iframe", "secret", "svg", "onload", "style", "object", "form", "input", "button", "evil.test", "send"] {
            assert!(!out.to_lowercase().contains(&bad.to_lowercase()), "应丢弃: {bad} -> {out}");
        }
    }

    #[test]
    fn strips_dangerous_styles_and_keeps_safe_ones() {
        // 声明级过滤：危险的 background:url(...) 被丢弃，安全的 color 保留
        let out = blocked(r#"<p style="color:#333;background:url(https://track.test/p.gif)">a</p>"#);
        assert!(!out.contains("url("), "{out}");
        assert!(!out.contains("track.test"), "{out}");
        assert!(!out.contains("background"), "{out}");
        assert!(out.contains("style=\"color:#333\""), "{out}");

        let out = blocked(r#"<p style="color:#333;font-size:14px">a</p>"#);
        assert!(out.contains("style=\"color:#333;font-size:14px\""));

        let out = blocked(r#"<p style="width:expression(alert(1))">a</p>"#);
        assert!(!out.contains("expression"));
        assert!(!out.contains("style="));

        let out = blocked(r#"<td background="https://track.test/x.png">c</td>"#);
        assert!(!out.contains("track.test"));

        // 允许远程图片时，CSS 背景图也按策略保留
        let allow = sanitize_html(
            r#"<p style="color:#333;background-image:url('https://cdn.test/bg.png') no-repeat">a</p>"#,
            &SanitizeOptions {
                allow_remote_images: true,
            },
        );
        assert!(
            allow.contains(
                "style=\"color:#333;background-image:url('https://cdn.test/bg.png') no-repeat\""
            ),
            "{allow}"
        );
    }

    #[test]
    fn style_tag_css_keeps_safe_rules_and_drops_dangerous_ones() {
        let html = r#"<html><head><title>T</title><style>
            /* comment */
            body { background-color:#f5f5f5; color:#222; }
            @import url("https://evil.test/a.css");
            .hero { background-image:url(https://cdn.test/bg.png); padding:8px; width:expression(alert(1)); }
            @font-face { font-family:x; src:url(https://evil.test/f.woff); }
            @media screen and (max-width: 600px) { .hero { padding:4px; } .bad{background:url(javascript:alert(1))} }
        </style></head><body><div class="hero" id="main" onclick="x()">Hi</div></body></html>"#;
        let out = blocked(html);
        assert!(
            out.contains("<style>body{background-color:#f5f5f5;color:#222}"),
            "{out}"
        );
        assert!(out.contains(".hero{padding:8px}"), "{out}");
        assert!(
            out.contains("@media screen and (max-width: 600px){.hero{padding:4px}}"),
            "{out}"
        );
        assert!(out.contains("<div class=\"hero\" id=\"main\">Hi</div>"), "{out}");
        for bad in [
            "evil.test",
            "@import",
            "@font-face",
            "cdn.test",
            "url(",
            "expression",
            "javascript:",
            "comment",
            "onclick",
        ] {
            assert!(!out.contains(bad), "应移除 {bad}: {out}");
        }
        assert!(!out.contains("T</title>"));

        // 允许远程图片：CSS 背景图保留，但 @import / @font-face / javascript: 仍丢弃
        let allow = sanitize_html(
            html,
            &SanitizeOptions {
                allow_remote_images: true,
            },
        );
        assert!(
            allow.contains(".hero{background-image:url(https://cdn.test/bg.png);padding:8px}"),
            "{allow}"
        );
        assert!(allow.contains("@media screen and (max-width: 600px){.hero{padding:4px}}"));
        for bad in ["evil.test", "@import", "@font-face", "javascript:", "expression"] {
            assert!(!allow.contains(bad), "应移除 {bad}: {allow}");
        }

        // 文档模式同样保留安全 CSS，CSP 已允许内联样式
        let doc = sanitize_document(
            "<style>p{color:#123456}</style><p>正文</p>",
            &SanitizeOptions::default(),
        );
        assert!(doc.contains("<style>p{color:#123456}</style>"), "{doc}");
        assert!(doc.contains("style-src 'unsafe-inline'"));
    }

    #[test]
    fn css_obfuscation_dangerous_properties_and_urls_are_rejected() {
        let out = blocked(
            r#"<p style="color:red; background:u\72l(javascript:alert(1)); width:e/**/xpression(alert(1)); behavior:url(x.htc); position:fixed; font-weight:bold !important; margin: 0 auto">a</p>"#,
        );
        assert!(
            out.contains("style=\"color:red;font-weight:bold !important;margin:0 auto\""),
            "{out}"
        );
        for bad in [
            "\\",
            "expression",
            "behavior",
            "position",
            "url(",
            "javascript:",
            "xpression",
        ] {
            assert!(!out.contains(bad), "应移除 {bad}: {out}");
        }

        // HTML 实体解码后再校验 URL 方案
        let ent = blocked(
            r#"<p style="background-image:url(&#106;avascript:alert(1));color:blue">x</p>"#,
        );
        assert!(ent.contains("style=\"color:blue\""), "{ent}");
        assert!(!ent.contains("javascript:") && !ent.contains("background"));

        // fixed / sticky 定位被丢弃
        let pos = blocked(r#"<p style="position:sticky;color:green">x</p>"#);
        assert!(!pos.contains("position"), "{pos}");
        assert!(pos.contains("color:green"));

        // 相对 URL / 不明协议一律拒绝
        let rel = blocked(r#"<p style="background-image:url(bg.png)">x</p>"#);
        assert!(
            !rel.contains("bg.png") && !rel.contains("style="),
            "{rel}"
        );
        let svg_data = blocked(
            r#"<p style="background-image:url('data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=')">x</p>"#,
        );
        assert!(!svg_data.contains("svg"), "{svg_data}");

        // data:image 位图背景保留
        let png = "data:image/png;base64,iVBORw0KGgo=";
        let data = blocked(&format!(
            r#"<p style="background-image:url('{png}')">x</p>"#
        ));
        assert!(data.contains(png), "{data}");

        // 未闭合引号 / 括号 / 函数白名单
        let bad_func = blocked(
            r#"<p style="color:expression(1); width:attr(data-x); background-image:image-set('a.png')">x</p>"#,
        );
        assert!(!bad_func.contains("style="), "{bad_func}");
    }

    #[test]
    fn style_tag_cannot_break_out_and_keeps_rendering_siblings() {
        let out = blocked(
            r#"<style>p{color:red}</style><script>alert(1)</script><p>x</p>"#,
        );
        assert!(out.contains("<style>p{color:red}</style>"), "{out}");
        assert!(!out.contains("<script") && !out.contains("alert"), "{out}");
        assert!(out.contains("<p>x</p>"));

        // 大小写 / 空白结束标签
        let out2 = blocked(r#"<style>p{color:red;}</style ><b>ok</b>"#);
        assert!(out2.contains("<style>p{color:red}</style>"), "{out2}");
        assert!(out2.contains("<b>ok</b>"), "{out2}");

        // 未闭合 style：CSS 清洗后保留，危险 img 事件丢弃
        let out3 = blocked("<style>p{color:red}");
        assert_eq!(out3, "<style>p{color:red}</style>");
        let evil = blocked("<style>p{color:red}</style><img src=x onerror=alert(1)>");
        assert!(!evil.contains("onerror") && !evil.contains("alert"), "{evil}");

        // 选择器里的标签闭合注入无效
        let sel = blocked("<style>p</style><script>x</script>{color:red}</style><p>ok</p>");
        assert!(!sel.contains("<script") && !sel.contains("x</script"), "{sel}");
        assert!(sel.contains("<p>ok</p>"));
    }

    #[test]
    fn class_and_id_preserved_for_email_css_but_internal_placeholder_protected() {
        let out = blocked(
            r#"<div class="hero  bad&#x22;x remote-img-blocked" id="sec-1" onclick="x()">a</div>"#,
        );
        assert!(out.contains("class=\"hero\""), "{out}");
        assert!(out.contains("id=\"sec-1\""), "{out}");
        assert!(!out.contains("onclick"));
        assert!(!out.contains("remote-img-blocked"));

        // 邮件 CSS 不能针对内部占位 class 隐藏占位
        let css = blocked(
            "<style>.remote-img-blocked{display:none} p{color:red}</style><p>x</p>",
        );
        assert!(!css.contains("remote-img-blocked"), "{css}");
        assert!(css.contains("p{color:red}"), "{css}");
    }

    #[test]
    fn escapes_text_and_balances_tags() {
        let out = blocked("<div><b>1 < 2 &amp; 3 > 2</b><i>unclosed");
        assert!(out.contains("1 &lt; 2 &amp; 3 &gt; 2"));
        assert!(out.ends_with("</i></div>"), "未闭合标签应被补齐: {out}");
        let stray = blocked("</div></script></p>text");
        assert_eq!(stray, "text");
    }

    #[test]
    fn sanitize_document_has_locked_down_csp() {
        let doc = sanitize_document("<p>x</p><img src=\"https://t.test/a.png\">", &SanitizeOptions::default());
        assert!(doc.contains("Content-Security-Policy"));
        assert!(doc.contains("default-src 'none'"));
        assert!(doc.contains("img-src data:;"));
        let script_src = format!("script-src '{}'", frame_script_sha256());
        assert!(doc.contains(&script_src), "{doc}");
        let script_directive = doc
            .split("script-src ")
            .nth(1)
            .and_then(|s| s.split(';').next())
            .unwrap_or("")
            .trim()
            .to_string();
        assert_eq!(
            script_directive,
            format!("'{}'", frame_script_sha256()),
            "script-src 只应放行固定脚本哈希: {doc}"
        );
        assert!(!script_directive.contains("unsafe-inline"));
        assert!(!script_directive.contains("'self'"));
        assert!(doc.contains("<script>"));
        assert!(doc.contains(FRAME_SCRIPT));
        assert!(!doc.contains("https://t.test/a.png"));
        let doc2 = sanitize_document(
            "<img src=\"https://t.test/a.png\">",
            &SanitizeOptions {
                allow_remote_images: true,
            },
        );
        assert!(doc2.contains("img-src data: https: http:"));
        assert!(doc2.contains("https://t.test/a.png"));
        assert!(doc2.contains(&script_src));
    }

    #[test]
    fn frame_script_is_fixed_and_registered_in_tauri_csp() {
        // 脚本里不得出现邮件内容/动态拼装入口；只做尺寸上报与「点击放大」信号转发
        assert!(FRAME_SCRIPT.contains("postMessage"));
        assert!(FRAME_SCRIPT.contains("scrollHeight"));
        assert!(FRAME_SCRIPT.contains(r#"type:"expand""#));
        assert!(FRAME_SCRIPT.contains(r#"type:"escape""#));
        assert!(FRAME_SCRIPT.contains(r#"ev.key==="Escape""#));
        assert!(FRAME_SCRIPT.contains(r#"addEventListener("click""#));
        assert!(FRAME_SCRIPT.contains(r#"n==="A""#));
        assert!(FRAME_SCRIPT.contains("hasSel"));
        assert!(!FRAME_SCRIPT.contains("innerHTML"));
        assert!(!FRAME_SCRIPT.contains("XMLHttpRequest"));
        assert!(!FRAME_SCRIPT.contains("fetch("));
        assert!(!FRAME_SCRIPT.contains("localStorage"));
        assert!(!FRAME_SCRIPT.contains("document.cookie"));
        let hash = frame_script_sha256();
        assert!(hash.starts_with("sha256-"));
        let conf = include_str!("../../../src-tauri/tauri.conf.json");
        let needle = format!("'{}'", hash);
        assert!(
            conf.contains(&needle),
            "tauri.conf.json 的 CSP 未登记当前脚本哈希 {needle}（改脚本后必须同步重算）"
        );
        // 应用级 CSP 不得放开 unsafe-inline / unsafe-eval 脚本
        assert!(!conf.contains("script-src 'self' 'unsafe-inline'"));
        assert!(!conf.contains("'unsafe-eval'"));
        // 清洗后的邮件里原有的脚本标签、事件处理器仍被剥离
        let blocked_doc = sanitize_document(
            "<p onclick=\"x()\">ok</p><script>parent.postMessage({height:9999},\"*\")</script>",
            &SanitizeOptions::default(),
        );
        assert!(!blocked_doc.contains("onclick"));
        assert!(!blocked_doc.contains("parent.postMessage({height:9999}"));
        assert_eq!(blocked_doc.matches("<script>").count(), 1, "{blocked_doc}");
        assert_eq!(blocked_doc.matches("</script>").count(), 1, "{blocked_doc}");
    }

    #[test]
    fn html_to_text_extracts_readable_text() {
        let html = r#"<html><head><title>T</title><style>.x{color:red}</style></head><body><p>你好，<b>张三</b>：</p><p>请查收附件 &amp; 回复。</p><script>alert(1)</script><ul><li>第一项</li><li>第二项</li></ul></body></html>"#;
        let t = html_to_text(html);
        assert!(t.contains("你好，张三："));
        assert!(t.contains("请查收附件 & 回复。"));
        assert!(t.contains("- 第一项"));
        assert!(!t.contains("alert"));
        assert!(!t.contains("color:red"));
        assert!(!t.contains("title"));
    }

    #[test]
    fn preserves_normal_formatting_and_tables() {
        let html = r#"<div><h2>标题</h2><p>段落<br>换行</p><blockquote>引用</blockquote><table><tr><th>项目</th><td>金额</td></tr></table><a href="mailto:a@b.com">邮件</a></div>"#;
        let out = blocked(html);
        assert!(out.contains("<h2>标题</h2>"));
        assert!(out.contains("<br>"));
        assert!(out.contains("<blockquote>引用</blockquote>"));
        assert!(out.contains("<table><tr><th>项目</th><td>金额</td></tr></table>"));
        assert!(out.contains("href=\"mailto:a@b.com\""));
    }

    #[test]
    fn decodes_named_entities_and_strips_zero_width_in_text() {
        // 实体解码（含 &zwj; &mdash; &hellip; 等）
        let t = html_to_text("<p>A&zwj;B&zwnj;C &mdash; D&hellip; E&nbsp;F &copy;</p>");
        assert_eq!(t, "ABC — D… E F ©");
        assert!(!t.contains('&'));
        // 原始零宽字符同样被清理
        let t2 = html_to_text("<p>a\u{200d}\u{200c}b\u{feff}c</p>");
        assert_eq!(t2, "abc");
        // 数字实体与十六进制实体仍可用
        assert_eq!(html_to_text("<p>&#20013;&#x6587;</p>"), "中文");
    }


    #[test]
    fn resolve_cid_sources_replaces_only_src_attributes() {
        use std::collections::HashMap;
        let mut map = HashMap::new();
        map.insert(
            "logo@example.com".to_string(),
            "data:image/png;base64,iVBORw0KGgo=".to_string(),
        );
        let html = r#"<p>cid:logo@example.com</p><img src="CID:Logo@Example.com" alt="logo"><img src='cid:missing@x'><img src=cid:logo@example.com>"#;
        let out = resolve_cid_sources(html, &map);
        assert!(out.contains(r#"<p>cid:logo@example.com</p>"#), "text node must stay");
        assert!(out.contains(r#"<img src="data:image/png;base64,iVBORw0KGgo=" alt="logo">"#), "{out}");
        assert!(out.contains(r#"<img src='cid:missing@x'>"#), "{out}");
        assert!(out.contains(r#"<img src=data:image/png;base64,iVBORw0KGgo=>"#), "{out}");
        // 替换后的图片仍符合清洗白名单（data:image/png 允许），缺失的 cid 保持占位
        let cleaned = sanitize_html(&out, &SanitizeOptions::default());
        assert!(cleaned.contains("data:image/png;base64,iVBORw0KGgo="));
        assert!(cleaned.contains("内嵌图片"));
        // 空映射原样返回
        let empty = HashMap::new();
        assert_eq!(resolve_cid_sources(html, &empty), html);
    }

}

