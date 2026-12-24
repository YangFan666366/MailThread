//! windres 包装器（本环境专用）。
//!
//! 本环境只有 MSYS2 binutils（真 windres，但缺 gcc 预处理器）与我们自己的
//! 「透传预处理器垫片」。直接调用真 windres 会因找不到 x86_64-w64-mingw32-gcc
//! 而预处理失败；而把垫片直接放到 PATH 又会被 rustc 误当作 host 链接器。
//!
//! 因此本包装器：仅在子进程的 PATH 最前面注入私有 pp-shim 目录，
//! 再调用真实的 windres。这样 build script（embed-resource）能正常编译资源，
//! 又不会污染 rustc 的链接器查找。

use std::process::Command;

const REAL_WINDRES: &str = r"E:\rust\dl\binutils\ucrt64\bin\windres.exe";

fn main() {
    let pp_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("pp-shim")));

    let mut cmd = Command::new(REAL_WINDRES);
    cmd.args(std::env::args_os().skip(1));
    if let Some(pp) = pp_dir {
        let old = std::env::var_os("PATH").unwrap_or_default();
        let mut new_path = pp.into_os_string();
        new_path.push(";");
        new_path.push(&old);
        cmd.env("PATH", new_path);
    }
    match cmd.status() {
        Ok(s) => std::process::exit(s.code().unwrap_or(1)),
        Err(e) => {
            eprintln!("windres-wrapper: failed to run {REAL_WINDRES}: {e}");
            std::process::exit(1);
        }
    }
}
