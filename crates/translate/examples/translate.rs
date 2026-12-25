//! 开发/验证用命令行：
//!   cargo run -p translate --example translate -- <数据目录> "text to translate"
//! 模型未安装时会先从镜像下载到 `<数据目录>/models/...` 并校验。

use std::path::PathBuf;
use translate::{default_dll_path, install_model, model_dir, model_installed, translate_en_zh};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: translate <data_root> <text>");
        std::process::exit(2);
    }
    let root = PathBuf::from(&args[1]);
    let text = args[2..].join(" ");
    let dir = model_dir(&root);
    if !model_installed(&dir) {
        eprintln!("installing model into {} ...", dir.display());
        if let Err(e) = install_model(&dir) {
            eprintln!("install failed: {e}");
            std::process::exit(1);
        }
    }
    let exe_dir = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let dll = default_dll_path(&exe_dir);
    match translate_en_zh(&dir, &dll, &text) {
        Ok(out) => println!("{out}"),
        Err(e) => {
            eprintln!("translate failed: {e}");
            std::process::exit(1);
        }
    }
}
