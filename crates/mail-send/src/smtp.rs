//! SMTP 传输：TLS（隐式/STARTTLS）/ 明文；PLAIN、LOGIN、XOAUTH2 认证。

use std::time::Duration;

use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::transport::smtp::SmtpTransport;
use lettre::Transport;

use crate::compose::BuiltMessage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsMode {
    /// 明文连接（仅本地 mock / 可信中继）
    None,
    /// 先明文连接，再用 STARTTLS 升级
    StartTls,
    /// 隐式 TLS（如 465 端口 SMTPS）
    Wrapper,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmtpAuth {
    None,
    Password { user: String, pass: String },
    XOAuth2 { user: String, access_token: String },
}

#[derive(Debug, Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub tls: TlsMode,
    pub auth: SmtpAuth,
    pub timeout_secs: u64,
}

/// 发送已构建邮件；错误为可读中文描述。
pub fn send_built(config: &SmtpConfig, built: &BuiltMessage) -> Result<(), String> {
    let host = config.host.trim();
    if host.is_empty() {
        return Err("未配置 SMTP 服务器".into());
    }
    let mut builder = SmtpTransport::builder_dangerous(host).port(config.port);
    match config.tls {
        TlsMode::None => {
            builder = builder.tls(Tls::None);
        }
        TlsMode::Wrapper => {
            let params = TlsParameters::new(host.to_string())
                .map_err(|e| format!("TLS 参数错误: {e}"))?;
            builder = builder.tls(Tls::Wrapper(params));
        }
        TlsMode::StartTls => {
            let params = TlsParameters::new(host.to_string())
                .map_err(|e| format!("TLS 参数错误: {e}"))?;
            builder = builder.tls(Tls::Required(params));
        }
    }
    match &config.auth {
        SmtpAuth::None => {}
        SmtpAuth::Password { user, pass } => {
            builder = builder
                .credentials(Credentials::new(user.clone(), pass.clone()))
                .authentication(vec![Mechanism::Plain, Mechanism::Login]);
        }
        SmtpAuth::XOAuth2 { user, access_token } => {
            builder = builder
                .credentials(Credentials::new(user.clone(), access_token.clone()))
                .authentication(vec![Mechanism::Xoauth2]);
        }
    }
    let transport = builder
        .timeout(Some(Duration::from_secs(config.timeout_secs.max(1))))
        .build();
    transport
        .send(&built.email)
        .map(|_| ())
        .map_err(|e| format!("SMTP 发送失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::{build_message, ComposeDraft};
    use base64::Engine as _;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    struct MockSmtp {
        port: u16,
        received: Arc<Mutex<Vec<Vec<u8>>>>,
        auth_lines: Arc<Mutex<Vec<String>>>,
    }

    /// 极简 SMTP 服务器：EHLO / AUTH(任意) / MAIL / RCPT / DATA / QUIT，记录收到的 DATA。
    fn spawn_mock_smtp() -> MockSmtp {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let received: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let auth_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let r2 = received.clone();
        let a2 = auth_lines.clone();
        thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut writer = stream.try_clone().unwrap();
            let mut reader = BufReader::new(stream);
            let _ = write!(writer, "220 mock.smtp.local ESMTP ready\r\n");
            let mut in_data = false;
            let mut data_buf: Vec<u8> = Vec::new();
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if in_data {
                    if line == ".\r\n" || line == ".\n" {
                        in_data = false;
                        r2.lock().unwrap().push(std::mem::take(&mut data_buf));
                        let _ = write!(writer, "250 2.0.0 OK queued\r\n");
                    } else {
                        let l = match line.strip_prefix("..") {
                            Some(rest) => format!(".{rest}"),
                            None => line.clone(),
                        };
                        data_buf.extend_from_slice(l.as_bytes());
                    }
                    continue;
                }
                let up = line.to_uppercase();
                if up.starts_with("EHLO") {
                    let _ = write!(
                        writer,
                        "250-mock.smtp.local\r\n250-SIZE 10485760\r\n250-AUTH PLAIN LOGIN XOAUTH2\r\n250 8BITMIME\r\n"
                    );
                } else if up.starts_with("HELO") {
                    let _ = write!(writer, "250 mock.smtp.local\r\n");
                } else if up.starts_with("AUTH ") {
                    a2.lock().unwrap().push(line.trim_end().to_string());
                    let _ = write!(writer, "235 2.7.0 Authentication successful\r\n");
                } else if up.starts_with("MAIL FROM") || up.starts_with("RCPT TO") {
                    let _ = write!(writer, "250 2.1.0 OK\r\n");
                } else if up.starts_with("DATA") {
                    in_data = true;
                    let _ = write!(writer, "354 End data with <CR><LF>.<CR><LF>\r\n");
                } else if up.starts_with("QUIT") {
                    let _ = write!(writer, "221 2.0.0 Bye\r\n");
                    break;
                } else {
                    let _ = write!(writer, "250 OK\r\n");
                }
            }
        });
        MockSmtp {
            port,
            received,
            auth_lines,
        }
    }

    fn draft() -> ComposeDraft {
        ComposeDraft {
            from_name: Some("Alice".into()),
            from_email: "alice@example.com".into(),
            to: vec!["Bob <bob@acme.io>".into()],
            subject: "Hi Bob".into(),
            body: "hello from smtp test".into(),
            ..Default::default()
        }
    }

    #[test]
    fn send_plain_with_password_auth_to_mock_smtp() {
        let mock = spawn_mock_smtp();
        let built = build_message(&draft()).unwrap();
        let cfg = SmtpConfig {
            host: "127.0.0.1".into(),
            port: mock.port,
            tls: TlsMode::None,
            auth: SmtpAuth::Password {
                user: "alice@example.com".into(),
                pass: "s3cret".into(),
            },
            timeout_secs: 5,
        };
        send_built(&cfg, &built).unwrap();

        let recv = mock.received.lock().unwrap();
        assert_eq!(recv.len(), 1);
        let parsed = mime_core::parse(&recv[0]).unwrap();
        assert_eq!(parsed.subject.as_deref(), Some("Hi Bob"));
        assert!(parsed
            .body_text
            .as_deref()
            .unwrap_or("")
            .contains("hello from smtp test"));

        // AUTH PLAIN 的 base64 解出 \0user\0pass
        let auth = mock.auth_lines.lock().unwrap()[0].clone();
        assert!(auth.to_uppercase().starts_with("AUTH PLAIN "));
        let b64 = auth.split_whitespace().last().unwrap();
        let decoded = String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(b64)
                .unwrap(),
        )
        .unwrap();
        assert!(decoded.contains("alice@example.com"));
        assert!(decoded.contains("s3cret"));
    }

    #[test]
    fn send_xoauth2_carries_bearer_token() {
        let mock = spawn_mock_smtp();
        let built = build_message(&draft()).unwrap();
        let cfg = SmtpConfig {
            host: "127.0.0.1".into(),
            port: mock.port,
            tls: TlsMode::None,
            auth: SmtpAuth::XOAuth2 {
                user: "alice@example.com".into(),
                access_token: "tok-abc-123".into(),
            },
            timeout_secs: 5,
        };
        send_built(&cfg, &built).unwrap();

        let auth = mock.auth_lines.lock().unwrap()[0].clone();
        assert!(auth.to_uppercase().starts_with("AUTH XOAUTH2 "), "auth={auth}");
        let b64 = auth.split_whitespace().last().unwrap();
        let decoded = String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(b64)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            decoded,
            "user=alice@example.com\x01auth=Bearer tok-abc-123\x01\x01"
        );
        assert_eq!(mock.received.lock().unwrap().len(), 1);
    }

    #[test]
    fn unreachable_smtp_returns_readable_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let built = build_message(&draft()).unwrap();
        let cfg = SmtpConfig {
            host: "127.0.0.1".into(),
            port,
            tls: TlsMode::None,
            auth: SmtpAuth::None,
            timeout_secs: 3,
        };
        let err = send_built(&cfg, &built).unwrap_err();
        assert!(err.contains("SMTP 发送失败"), "err = {err}");
    }

    #[test]
    fn empty_host_is_rejected() {
        let built = build_message(&draft()).unwrap();
        let cfg = SmtpConfig {
            host: "  ".into(),
            port: 25,
            tls: TlsMode::None,
            auth: SmtpAuth::None,
            timeout_secs: 3,
        };
        assert!(send_built(&cfg, &built).unwrap_err().contains("未配置 SMTP"));
    }
}
