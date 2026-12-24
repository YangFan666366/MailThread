//! fetch-mail：IMAP 拉取 + MIME 解析 CLI（S0 原型）。
//!
//! 子命令：
//! - `parse <file.eml>`：解析单个 .eml 文件，以 JSON 打印归一化 `Message`。
//! - `fetch ...`：连接 IMAP、登录、拉取指定邮箱最近 N 封邮件并解析。
//!
//! 参数手工解析，不引入额外 CLI 框架。
//! TLS 支持由可选 feature `tls` 控制（默认关，原因见 Cargo.toml 注释）。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;

use mime_core::{parse, Message};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return ExitCode::from(2);
    }
    match args[0].as_str() {
        "parse" => {
            if args.len() < 2 {
                eprintln!("用法: fetch-mail parse <file.eml>");
                return ExitCode::from(2);
            }
            cmd_parse(&args[1])
        }
        "fetch" => cmd_fetch(&args[1..]),
        "-h" | "--help" | "help" => {
            print_usage();
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("未知子命令: {other}\n");
            print_usage();
            ExitCode::from(2)
        }
    }
}

fn print_usage() {
    eprintln!(
        "fetch-mail — IMAP 拉取 + MIME 解析原型 (S0)\n\n\
         用法:\n  \
           fetch-mail parse <file.eml>\n  \
           fetch-mail fetch --host <HOST> --user <USER> --pass <PASS> [--port 993] [--mailbox INBOX] [--limit 20] [--plain]\n\n\
         选项:\n  \
           --plain   明文连接（默认；本构建未启用 TLS）"
    );
    #[cfg(feature = "tls")]
    eprintln!("\n  未加 --plain 时走 TLS（默认端口 993）。");
}

fn summary_line(msg: &Message) -> String {
    let from = msg
        .from
        .first()
        .map(|a| match &a.name {
            Some(n) => format!("{n} <{}>", a.address),
            None => a.address.clone(),
        })
        .unwrap_or_else(|| "?".into());
    let text_len = msg
        .body_text
        .as_ref()
        .map(|s| s.chars().count())
        .unwrap_or(0);
    let atts: Vec<_> = msg
        .attachments
        .iter()
        .filter_map(|a| a.filename.clone())
        .collect();
    format!(
        "  subject={:?} | from={} | date={:?} | text={}字 | html={} | 附件={:?}",
        msg.subject,
        from,
        msg.date,
        text_len,
        msg.body_html.is_some(),
        atts
    )
}

fn cmd_parse(path: &str) -> ExitCode {
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("读取失败 {path}: {e}");
            return ExitCode::from(1);
        }
    };
    match parse(&raw) {
        Ok(msg) => {
            println!("{}", serde_json::to_string_pretty(&msg).expect("serialize"));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("解析失败 {path}: {e}");
            ExitCode::from(1)
        }
    }
}

struct FetchOpts {
    host: String,
    port: u16,
    user: String,
    pass: String,
    mailbox: String,
    limit: u32,
    plain: bool,
}

fn parse_fetch_args(args: &[String]) -> Result<FetchOpts, String> {
    let mut host: Option<String> = None;
    let mut port: u16 = 993;
    let mut user: Option<String> = None;
    let mut pass: Option<String> = None;
    let mut mailbox = "INBOX".to_string();
    let mut limit: u32 = 20;
    let mut plain = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].clone();
        let take = |i: &mut usize, rest: &[String]| -> Result<String, String> {
            *i += 1;
            rest.get(*i)
                .cloned()
                .ok_or_else(|| format!("{arg} 缺少参数值"))
        };
        match args[i].as_str() {
            "--host" => host = Some(take(&mut i, args)?),
            "--port" => {
                port = take(&mut i, args)?
                    .parse()
                    .map_err(|_| "--port 需为数字".to_string())?
            }
            "--user" => user = Some(take(&mut i, args)?),
            "--pass" => pass = Some(take(&mut i, args)?),
            "--mailbox" => mailbox = take(&mut i, args)?,
            "--limit" => {
                limit = take(&mut i, args)?
                    .parse()
                    .map_err(|_| "--limit 需为数字".to_string())?
            }
            "--plain" => plain = true,
            other => return Err(format!("未知参数: {other}")),
        }
        i += 1;
    }

    Ok(FetchOpts {
        host: host.ok_or("缺少 --host")?,
        port,
        user: user.ok_or("缺少 --user")?,
        pass: pass.ok_or("缺少 --pass")?,
        mailbox,
        limit,
        plain,
    })
}

fn cmd_fetch(args: &[String]) -> ExitCode {
    let opts = match parse_fetch_args(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n");
            print_usage();
            return ExitCode::from(2);
        }
    };

    #[cfg(feature = "tls")]
    {
        if !opts.plain {
            return tls_fetch(&opts);
        }
    }

    plain_fetch(&opts)
}

fn plain_fetch(opts: &FetchOpts) -> ExitCode {
    let stream = match TcpStream::connect((opts.host.as_str(), opts.port)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("TCP 连接失败: {e}");
            return ExitCode::from(1);
        }
    };
    let mut client = imap::Client::new(stream);
    if let Err(e) = client.read_greeting() {
        eprintln!("读取服务器问候失败: {e}");
        return ExitCode::from(1);
    }
    let session = match client.login(&opts.user, &opts.pass) {
        Ok(s) => s,
        Err((e, _)) => {
            eprintln!("登录失败: {e}");
            return ExitCode::from(1);
        }
    };
    run_fetch(session, opts)
}

#[cfg(feature = "tls")]
fn tls_fetch(opts: &FetchOpts) -> ExitCode {
    let tls = match native_tls::TlsConnector::builder().build() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("初始化 TLS 失败: {e}");
            return ExitCode::from(1);
        }
    };
    let client = match imap::connect((opts.host.as_str(), opts.port), opts.host.as_str(), &tls) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("TLS 连接失败: {e}");
            return ExitCode::from(1);
        }
    };
    let session = match client.login(&opts.user, &opts.pass) {
        Ok(s) => s,
        Err((e, _)) => {
            eprintln!("登录失败: {e}");
            return ExitCode::from(1);
        }
    };
    run_fetch(session, opts)
}

fn run_fetch<S: Read + Write>(mut session: imap::Session<S>, opts: &FetchOpts) -> ExitCode {
    let mailbox = match session.select(&opts.mailbox) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("SELECT {} 失败: {e}", opts.mailbox);
            let _ = session.logout();
            return ExitCode::from(1);
        }
    };
    let exists = mailbox.exists;
    if exists == 0 {
        println!("邮箱 {} 为空。", opts.mailbox);
        let _ = session.logout();
        return ExitCode::SUCCESS;
    }
    let take = opts.limit.min(exists);
    let start = exists.saturating_sub(take) + 1;
    println!("邮箱 {} 共 {} 封，拉取 {start}:{exists} …", opts.mailbox, exists);

    let messages = match session.fetch(format!("{start}:{exists}"), "RFC822") {
        Ok(m) => m,
        Err(e) => {
            eprintln!("FETCH 失败: {e}");
            let _ = session.logout();
            return ExitCode::from(1);
        }
    };

    let mut ok = 0usize;
    let mut fail = 0usize;
    for (idx, fetch) in messages.iter().enumerate() {
        match fetch.body() {
            Some(raw) => match parse(raw) {
                Ok(msg) => {
                    ok += 1;
                    println!("[{}]", idx + 1);
                    println!("{}", summary_line(&msg));
                }
                Err(e) => {
                    fail += 1;
                    eprintln!("[{}] 解析失败: {e}", idx + 1);
                }
            },
            None => {
                fail += 1;
                eprintln!("[{}] 该邮件无 RFC822 body", idx + 1);
            }
        }
    }
    println!("拉取完成：成功解析 {ok} 封，失败 {fail} 封");
    let _ = session.logout();
    if fail == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
