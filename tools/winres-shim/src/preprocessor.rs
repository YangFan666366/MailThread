//! `x86_64-w64-mingw32-gcc` 预处理器垫片。
//!
//! GNU windres 预处理 rc 时默认调用 `<target>-gcc -E -xc -DRC_INVOKED ...`。
//! 本环境只有 binutils 没有 gcc，故提供最小透传：读取 rc 文件，
//! 去掉 `#pragma` 行，原样输出（供 windres 解析）。
//! 仅用于构建资源（图标/版本信息/manifest），不参与任何 C 编译。

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut input: Option<String> = None;
    for a in &args {
        if a.starts_with('-') {
            continue;
        }
        if std::path::Path::new(a).is_file() {
            input = Some(a.clone());
        }
    }
    let Some(path) = input else {
        eprintln!("gcc-shim(preprocessor): no input file in args: {args:?}");
        std::process::exit(1);
    };
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("gcc-shim(preprocessor): read {path}: {e}");
            std::process::exit(1);
        }
    };
    let text = String::from_utf8_lossy(&data);
    let filtered = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("#pragma"))
        .collect::<Vec<_>>()
        .join("\n");
    let out = std::io::stdout();
    let mut lock = out.lock();
    let _ = lock.write_all(filtered.as_bytes());
    let _ = lock.write_all(b"\n");
}
