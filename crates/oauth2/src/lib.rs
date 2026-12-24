//! oauth2：OAuth 2.0 授权码 + PKCE、token 交换与刷新。
//!
//! 对应 S2「OAuth2」：
//! - PKCE（S256）生成 code_verifier / code_challenge 与授权 URL；
//! - `exchange_code`：授权码 → access_token / refresh_token（POST 表单）；
//! - `refresh_access_token`：refresh_token → 新 access_token（响应未返回新 refresh_token 时保留旧值）；
//! - 错误响应（`{"error":"invalid_grant",...}`）转成可读中文错误。
//!
//! HTTP 用 ureq（native-tls），与 IMAP/SMTP 的 TLS 栈一致。

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

const B64URL: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// OAuth2 客户端配置（桌面应用按服务商预置）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthConfig {
    pub auth_endpoint: String,
    pub token_endpoint: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
    /// 附加授权参数（如 Google 的 `access_type=offline`、`prompt=consent`）
    pub extra_auth_params: Vec<(String, String)>,
}

impl OAuthConfig {
    pub fn new(
        auth_endpoint: impl Into<String>,
        token_endpoint: impl Into<String>,
        client_id: impl Into<String>,
        scopes: &[&str],
    ) -> Self {
        Self {
            auth_endpoint: auth_endpoint.into(),
            token_endpoint: token_endpoint.into(),
            client_id: client_id.into(),
            client_secret: None,
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
            extra_auth_params: Vec::new(),
        }
    }
}

/// 令牌集合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_in: Option<i64>,
    #[serde(default)]
    pub token_type: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    /// 绝对过期时间（Unix 秒），由 expires_in 换算
    #[serde(default)]
    pub expires_at: Option<i64>,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn random_b64url(n: usize) -> String {
    let mut buf = vec![0u8; n];
    getrandom::fill(&mut buf).expect("系统随机数不可用");
    B64URL.encode(buf)
}

/// 生成 PKCE `code_verifier`（32 字节随机 → 43 字符 base64url，符合 RFC 7636 长度 43–128）。
pub fn generate_code_verifier() -> String {
    random_b64url(32)
}

/// 生成防 CSRF 的 `state`。
pub fn generate_state() -> String {
    random_b64url(16)
}

/// S256 `code_challenge = BASE64URL-NOPAD(SHA256(verifier))`。
pub fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    B64URL.encode(digest)
}

/// 严格 percent-encode（RFC 3986 unreserved 之外全部 %XX）。
fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 构造浏览器授权 URL（含 PKCE challenge 与 state）。
pub fn build_auth_url(
    cfg: &OAuthConfig,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> String {
    let mut params: Vec<(String, String)> = vec![
        ("response_type".into(), "code".into()),
        ("client_id".into(), cfg.client_id.clone()),
        ("redirect_uri".into(), redirect_uri.to_string()),
        ("scope".into(), cfg.scopes.join(" ")),
        ("state".into(), state.to_string()),
        ("code_challenge".into(), code_challenge.to_string()),
        ("code_challenge_method".into(), "S256".into()),
    ];
    params.extend(cfg.extra_auth_params.iter().cloned());
    let q: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{}={}", pct(k), pct(v)))
        .collect();
    let sep = if cfg.auth_endpoint.contains('?') {
        '&'
    } else {
        '?'
    };
    format!("{}{}{}", cfg.auth_endpoint, sep, q.join("&"))
}

fn parse_token_response(status: u16, body: &str) -> Result<TokenSet, String> {
    if !(200..300).contains(&status) {
        #[derive(Deserialize)]
        struct TokenError {
            error: String,
            #[serde(default)]
            error_description: Option<String>,
        }
        if let Ok(e) = serde_json::from_str::<TokenError>(body) {
            let desc = e
                .error_description
                .map(|d| format!("（{d}）"))
                .unwrap_or_default();
            return Err(format!("OAuth2 令牌端点返回错误: {}{}", e.error, desc));
        }
        let snippet: String = body.chars().take(200).collect();
        return Err(format!("OAuth2 令牌端点返回 HTTP {status}: {snippet}"));
    }
    let mut ts: TokenSet =
        serde_json::from_str(body).map_err(|e| format!("解析令牌响应失败: {e}"))?;
    if ts.access_token.is_empty() {
        return Err("令牌响应缺少 access_token".into());
    }
    if let Some(exp) = ts.expires_in {
        ts.expires_at = Some(now_unix() + exp);
    }
    Ok(ts)
}

fn post_form(token_endpoint: &str, form: &[(&str, String)]) -> Result<(u16, String), String> {
    let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
    match ureq::post(token_endpoint)
        .set("Accept", "application/json")
        .send_form(&pairs)
    {
        Ok(r) => {
            let status = r.status();
            let body = r
                .into_string()
                .map_err(|e| format!("读取令牌响应失败: {e}"))?;
            Ok((status, body))
        }
        Err(ureq::Error::Status(code, r)) => Ok((code, r.into_string().unwrap_or_default())),
        Err(e) => Err(format!("请求令牌端点失败: {e}")),
    }
}

fn push_client_auth(form: &mut Vec<(&'static str, String)>, cfg: &OAuthConfig) {
    form.push(("client_id", cfg.client_id.clone()));
    if let Some(sec) = &cfg.client_secret {
        if !sec.is_empty() {
            form.push(("client_secret", sec.clone()));
        }
    }
}

/// 授权码换令牌（含 PKCE code_verifier）。
pub fn exchange_code(
    cfg: &OAuthConfig,
    redirect_uri: &str,
    code: &str,
    code_verifier: &str,
) -> Result<TokenSet, String> {
    let mut form: Vec<(&'static str, String)> = vec![
        ("grant_type", "authorization_code".into()),
        ("code", code.to_string()),
        ("redirect_uri", redirect_uri.to_string()),
        ("code_verifier", code_verifier.to_string()),
    ];
    push_client_auth(&mut form, cfg);
    let (status, body) = post_form(&cfg.token_endpoint, &form)?;
    parse_token_response(status, &body)
}

/// 用 refresh_token 刷新 access_token；响应不含新 refresh_token 时保留原值。
pub fn refresh_access_token(cfg: &OAuthConfig, refresh_token: &str) -> Result<TokenSet, String> {
    let mut form: Vec<(&'static str, String)> = vec![
        ("grant_type", "refresh_token".into()),
        ("refresh_token", refresh_token.to_string()),
    ];
    push_client_auth(&mut form, cfg);
    let (status, body) = post_form(&cfg.token_endpoint, &form)?;
    let mut ts = parse_token_response(status, &body)?;
    if ts.refresh_token.is_none() {
        ts.refresh_token = Some(refresh_token.to_string());
    }
    Ok(ts)
}

// ---------------------------------------------------------------------------
// 测试（内嵌极简 HTTP 服务器，不依赖外网）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    struct MockHttp {
        port: u16,
        requests: Arc<Mutex<Vec<String>>>,
    }

    /// 处理一条连接的极简 HTTP 服务器；记录完整请求（含 body）。
    fn spawn_mock_http(status: u16, body: &'static str) -> MockHttp {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let r2 = requests.clone();
        thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut writer = stream.try_clone().unwrap();
            let mut reader = BufReader::new(stream);
            let mut req = String::new();
            let mut content_length = 0usize;
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                req.push_str(&line);
                if line == "\r\n" || line == "\n" {
                    break;
                }
                let low = line.to_lowercase();
                if let Some(rest) = low.strip_prefix("content-length:") {
                    content_length = rest.trim().parse().unwrap_or(0);
                }
            }
            let mut body_bytes = vec![0u8; content_length];
            let _ = reader.read_exact(&mut body_bytes);
            req.push_str(&String::from_utf8_lossy(&body_bytes));
            r2.lock().unwrap().push(req);
            let reason = if status == 200 { "OK" } else { "Bad Request" };
            let _ = write!(
                writer,
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
        });
        MockHttp { port, requests }
    }

    fn cfg_for(port: u16) -> OAuthConfig {
        OAuthConfig {
            auth_endpoint: "http://127.0.0.1/auth".into(),
            token_endpoint: format!("http://127.0.0.1:{port}/token"),
            client_id: "cid-123".into(),
            client_secret: Some("sec-456".into()),
            scopes: vec!["https://mail.google.com/".into(), "email".into()],
            extra_auth_params: vec![],
        }
    }

    #[test]
    fn pkce_matches_rfc7636_vector_and_generates_valid_values() {
        // RFC 7636 附录 B 的测试向量
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let v = generate_code_verifier();
        assert_eq!(v.len(), 43);
        assert!(v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        let s1 = generate_state();
        let s2 = generate_state();
        assert_ne!(s1, s2);
        assert!(s1.len() >= 20);
    }

    #[test]
    fn auth_url_contains_all_pkce_params_encoded() {
        let mut cfg = cfg_for(1);
        cfg.auth_endpoint = "https://accounts.google.com/o/oauth2/v2/auth".into();
        cfg.extra_auth_params = vec![
            ("access_type".into(), "offline".into()),
            ("prompt".into(), "consent".into()),
        ];
        let url = build_auth_url(&cfg, "http://127.0.0.1:53682/callback", "st&ate", "chal_1");
        assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
        assert!(url.contains("response_type=code"));
        assert!(url.contains("client_id=cid-123"));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A53682%2Fcallback"));
        assert!(url.contains("scope=https%3A%2F%2Fmail.google.com%2F%20email"));
        assert!(url.contains("state=st%26ate"));
        assert!(url.contains("code_challenge=chal_1"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("access_type=offline"));
        assert!(url.contains("prompt=consent"));
    }

    #[test]
    fn exchange_code_posts_pkce_form_and_parses_tokens() {
        let mock = spawn_mock_http(
            200,
            r#"{"access_token":"at-1","refresh_token":"rt-1","expires_in":3600,"token_type":"Bearer"}"#,
        );
        let cfg = cfg_for(mock.port);
        let ts = exchange_code(
            &cfg,
            "http://127.0.0.1:1/callback",
            "code-abc",
            "ver-xyz",
        )
        .unwrap();
        assert_eq!(ts.access_token, "at-1");
        assert_eq!(ts.refresh_token.as_deref(), Some("rt-1"));
        assert_eq!(ts.expires_in, Some(3600));
        assert!(ts.expires_at.unwrap() >= now_unix() + 3500);

        let req = mock.requests.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /token"), "req head: {}", &req[..40.min(req.len())]);
        assert!(req.contains("grant_type=authorization_code"));
        assert!(req.contains("code=code-abc"));
        assert!(req.contains("code_verifier=ver-xyz"));
        assert!(req.contains("client_id=cid-123"));
        assert!(req.contains("client_secret=sec-456"));
        assert!(req.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A1%2Fcallback"));
    }

    #[test]
    fn refresh_keeps_old_refresh_token_when_omitted() {
        let mock = spawn_mock_http(200, r#"{"access_token":"at-2","expires_in":3600}"#);
        let cfg = cfg_for(mock.port);
        let ts = refresh_access_token(&cfg, "rt-old").unwrap();
        assert_eq!(ts.access_token, "at-2");
        assert_eq!(ts.refresh_token.as_deref(), Some("rt-old"));
        assert!(ts.expires_at.is_some());

        let req = mock.requests.lock().unwrap()[0].clone();
        assert!(req.contains("grant_type=refresh_token"));
        assert!(req.contains("refresh_token=rt-old"));
    }

    #[test]
    fn token_endpoint_error_is_reported_readably() {
        let mock = spawn_mock_http(
            400,
            r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#,
        );
        let cfg = cfg_for(mock.port);
        let err = exchange_code(&cfg, "http://127.0.0.1:1/cb", "bad", "v").unwrap_err();
        assert!(err.contains("invalid_grant"), "err = {err}");
        assert!(err.contains("expired or revoked"), "err = {err}");
    }
}
