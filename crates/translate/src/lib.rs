//! 本地离线英译中（可选功能）。
//!
//! 组成：
//! - `native/ort_shim.c`：对 ONNX Runtime C API 的最小封装（运行时 `LoadLibrary` 加载 `onnxruntime.dll`，不静态链接）；
//! - OPUS-MT `Helsinki-NLP/opus-mt-en-zh` 的量化 ONNX 导出（Xenova 版）：encoder + decoder(首步) + decoder_with_past(后续步)；
//! - HuggingFace `tokenizers` 读取 `tokenizer.json`（`normalizer` 置空后加载，避免 Precompiled 空 charsmap 触发 panic）；
//! - 模型文件按 SHA-256 校验下载到本地数据目录；翻译过程**不发起任何网络请求**、不记录邮件内容。
//!
//! 注意：模型权重许可为 Apache-2.0（Helsinki-NLP/opus-mt-en-zh），ONNX Runtime 为 MIT。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokenizers::Tokenizer;

pub const MODEL_ID: &str = "opus-mt-en-zh-q8-v1";
pub const MODEL_SUBDIR: &str = "opus-mt-en-zh-v1";
pub const TARGET_LANG_ZH: &str = "zh";
pub const DEFAULT_MIRROR: &str = "https://hf-mirror.com/Xenova/opus-mt-en-zh/resolve/main";
pub const MAX_INPUT_CHARS: usize = 12_000;

const ENCODER_FILE: &str = "encoder_model_quantized.onnx";
const DECODER_FILE: &str = "decoder_model_quantized.onnx";
const DECODER_PAST_FILE: &str = "decoder_with_past_model_quantized.onnx";
const TOKENIZER_FILE: &str = "tokenizer.json";
const MANIFEST_FILE: &str = "manifest.json";

const D_MODEL: usize = 512;
const HEADS: usize = 8;
const HEAD_DIM: usize = 64;
const LAYERS: usize = 6;
const PAD_ID: i64 = 65000;
const EOS_ID: i64 = 0;

/// 模型文件清单（原始下载文件的大小与 SHA-256；模型仓库固定版本，校验不通过则拒绝安装）。
pub struct ModelFile {
    pub name: &'static str,
    pub remote_path: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub is_tokenizer: bool,
}

pub const MODEL_FILES: &[ModelFile] = &[
    ModelFile {
        name: ENCODER_FILE,
        remote_path: "onnx/encoder_model_quantized.onnx",
        size: 52_899_742,
        sha256: "d3b7912bf6a9bd27e4c074c2df91d4ff3d5b4bc5f7f6c8d7cc9c805c98fbafee",
        is_tokenizer: false,
    },
    ModelFile {
        name: DECODER_FILE,
        remote_path: "onnx/decoder_model_quantized.onnx",
        size: 59_842_102,
        sha256: "2c66a3981099b40edbb3a0d65e015d05964d42fecb9780f8422776eff5939112",
        is_tokenizer: false,
    },
    ModelFile {
        name: DECODER_PAST_FILE,
        remote_path: "onnx/decoder_with_past_model_quantized.onnx",
        size: 56_570_638,
        sha256: "ae0e8420f002b7202ab1d5e1fc4f8843ba65bb99362520527089171f2b3351b5",
        is_tokenizer: false,
    },
    ModelFile {
        name: TOKENIZER_FILE,
        remote_path: "tokenizer.json",
        size: 6_380_952,
        sha256: "d0c7da27056e8f42adce9e76d8e792e5daa64e15f5acd2e7aabf0121877dd4c1",
        is_tokenizer: true,
    },
];

/// 原始下载总量（约 175.7MB）；安装后略小（tokenizer 去除 normalizer）。
pub const MODEL_DOWNLOAD_BYTES: u64 = 52_899_742 + 59_842_102 + 56_570_638 + 6_380_952;

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    model_id: String,
    version: u32,
    files: Vec<ManifestFile>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestFile {
    name: String,
    size: u64,
    sha256: String,
}

/// 数据目录下的模型存放目录。
pub fn model_dir(data_root: &Path) -> PathBuf {
    data_root.join("models").join(MODEL_SUBDIR)
}

/// 翻译运行时 DLL 的默认查找路径（可用环境变量覆盖，便于开发/测试）。
pub fn default_dll_path(exe_dir: &Path) -> PathBuf {
    if let Ok(p) = std::env::var("MAILTHREAD_ONNXRUNTIME_DLL") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    exe_dir.join("onnxruntime.dll")
}

/// 模型是否已完整安装（依据 manifest 与文件大小）。
pub fn model_installed(dir: &Path) -> bool {
    let Ok(manifest) = load_manifest(dir) else {
        return false;
    };
    if manifest.model_id != MODEL_ID {
        return false;
    }
    for f in MODEL_FILES {
        let Some(m) = manifest.files.iter().find(|x| x.name == f.name) else {
            return false;
        };
        let path = dir.join(f.name);
        match fs::metadata(&path) {
            Ok(md) if md.is_file() && md.len() == m.size => {}
            _ => return false,
        }
    }
    true
}

fn load_manifest(dir: &Path) -> Result<Manifest, String> {
    let raw = fs::read(dir.join(MANIFEST_FILE)).map_err(|e| format!("读取模型清单失败: {e}"))?;
    serde_json::from_slice::<Manifest>(&raw).map_err(|e| format!("模型清单格式无效: {e}"))
}

/// 模型目录当前占用空间（字节）。
pub fn model_size_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    for f in MODEL_FILES {
        if let Ok(md) = fs::metadata(dir.join(f.name)) {
            if md.is_file() {
                total += md.len();
            }
        }
    }
    total
}

fn tokenizer_is_fixed(path: &Path) -> bool {
    let Ok(raw) = fs::read(path) else {
        return false;
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return false;
    };
    let normalizer_ok = v.get("normalizer").map(|n| n.is_null()).unwrap_or(false);
    normalizer_ok && v.get("model").is_some()
}

fn fix_tokenizer_json(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut v: serde_json::Value =
        serde_json::from_slice(raw).map_err(|e| format!("tokenizer.json 解析失败: {e}"))?;
    let obj = v
        .as_object_mut()
        .ok_or_else(|| "tokenizer.json 不是 JSON 对象".to_string())?;
    obj.insert("normalizer".into(), serde_json::Value::Null);
    serde_json::to_vec(&v).map_err(|e| format!("tokenizer.json 重写失败: {e}"))
}

fn mirror_base() -> String {
    std::env::var("MAILTHREAD_MODEL_MIRROR")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MIRROR.to_string())
}

/// 下载并安装英→中离线模型（幂等）。
///
/// - 模型文件来自 `MAILTHREAD_MODEL_MIRROR`（默认 hf-mirror 镜像），逐个下载到 `.part` 后校验大小与 SHA-256；
/// - tokenizer.json 校验后将 `normalizer` 置为 null 再落盘（HuggingFace tokenizers 的 Precompiled 空值兼容问题）；
/// - 全部完成后写入 `manifest.json`；失败时保留已完成的文件，下次可续装。
pub fn install_model(dir: &Path) -> Result<(), String> {
    if model_installed(dir) {
        return Ok(());
    }
    fs::create_dir_all(dir).map_err(|e| format!("无法创建模型目录 {}: {e}", dir.display()))?;
    let base = mirror_base();
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(90))
        .build();

    for f in MODEL_FILES {
        let dest = dir.join(f.name);
        if f.is_tokenizer {
            if tokenizer_is_fixed(&dest) {
                continue;
            }
        } else if let Ok(md) = fs::metadata(&dest) {
            if md.is_file() && md.len() == f.size {
                continue;
            }
        }
        let part = dir.join(format!("{}.part", f.name));
        let _ = fs::remove_file(&part);
        let url = format!("{}/{}", base, f.remote_path);
        download_verified(&agent, &url, &part, f.size, f.sha256)
            .map_err(|e| format!("下载 {} 失败：{e}", f.name))?;
        if f.is_tokenizer {
            let raw = fs::read(&part).map_err(|e| format!("读取分词器临时文件失败: {e}"))?;
            let fixed = fix_tokenizer_json(&raw)?;
            fs::write(&dest, fixed).map_err(|e| format!("写入分词器失败: {e}"))?;
            let _ = fs::remove_file(&part);
        } else {
            fs::rename(&part, &dest).map_err(|e| format!("保存 {} 失败: {e}", f.name))?;
        }
    }

    let mut files = Vec::new();
    for f in MODEL_FILES {
        let path = dir.join(f.name);
        let raw = fs::read(&path).map_err(|e| format!("校验 {} 失败: {e}", f.name))?;
        files.push(ManifestFile {
            name: f.name.to_string(),
            size: raw.len() as u64,
            sha256: sha256_hex(&raw),
        });
    }
    let manifest = Manifest {
        model_id: MODEL_ID.to_string(),
        version: 1,
        files,
    };
    fs::write(
        dir.join(MANIFEST_FILE),
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写入模型清单失败: {e}"))?;
    if !model_installed(dir) {
        return Err("模型安装后完整性检查未通过".into());
    }
    Ok(())
}

fn download_verified(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<(), String> {
    let resp = match agent.get(url).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => {
            return Err(format!("服务器返回 HTTP {code}（{url}）"));
        }
        Err(e) => return Err(format!("网络请求失败：{e}（{url}）")),
    };
    let mut reader = resp.into_reader();
    let mut file = fs::File::create(dest).map_err(|e| format!("创建临时文件失败: {e}"))?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("下载中断: {e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > expected_size {
            let _ = fs::remove_file(dest);
            return Err(format!(
                "下载内容超出预期大小（>{expected_size} 字节），已中止"
            ));
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(|e| format!("写入临时文件失败: {e}"))?;
    }
    file.flush().map_err(|e| format!("写入临时文件失败: {e}"))?;
    drop(file);
    if total != expected_size {
        let _ = fs::remove_file(dest);
        return Err(format!(
            "下载不完整：得到 {total} 字节，应为 {expected_size} 字节"
        ));
    }
    let got = hex_encode(hasher.finalize().as_slice());
    if !got.eq_ignore_ascii_case(expected_sha256) {
        let _ = fs::remove_file(dest);
        return Err(format!(
            "SHA-256 校验失败（期望 {expected_sha256}，实际 {got}）"
        ));
    }
    Ok(())
}

/// 删除模型文件并释放已加载的翻译引擎。
pub fn remove_model(dir: &Path) -> Result<(), String> {
    unload_engine();
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| format!("删除模型目录失败 {}: {e}", dir.display()))?;
    }
    Ok(())
}

/// 释放已加载的引擎（模型切换/删除时调用）。
pub fn unload_engine() {
    if let Ok(mut g) = ENGINE.lock() {
        *g = None;
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex_encode(h.finalize().as_slice())
}

/// 译文缓存键：模型 + 目标语言 + 原文。
pub fn cache_key(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(MODEL_ID.as_bytes());
    h.update(b"\n");
    h.update(TARGET_LANG_ZH.as_bytes());
    h.update(b"\n");
    h.update(text.as_bytes());
    hex_encode(h.finalize().as_slice())
}

// ---------------------------------------------------------------------------
// 语言检测与文本切分
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
    Other,
}

fn is_han(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF)
}

/// 轻量语言判断：以汉字与拉丁字母占比区分中文 / 英文 / 其他。
pub fn detect_lang(text: &str) -> Lang {
    let mut han = 0usize;
    let mut latin = 0usize;
    let mut other_alpha = 0usize;
    for c in text.chars() {
        if is_han(c) {
            han += 1;
        } else if c.is_ascii_alphabetic() {
            latin += 1;
        } else if c.is_alphabetic() {
            other_alpha += 1;
        }
    }
    if han >= 2 && (han as f32) >= (latin + other_alpha) as f32 * 0.35 {
        Lang::Zh
    } else if latin >= 2 && latin >= other_alpha {
        Lang::En
    } else if han > 0 {
        Lang::Zh
    } else {
        Lang::Other
    }
}

/// 是否值得送去英→中翻译（需要是英文且不是纯符号/纯链接）。
pub fn needs_translation(text: &str) -> bool {
    let mut latin = 0usize;
    for c in text.chars() {
        if c.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    latin >= 3 && detect_lang(text) == Lang::En
}

/// 去掉零宽字符并统一换行。
fn clean_source(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for c in normalized.chars() {
        if matches!(c, '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}') {
            continue;
        }
        out.push(c);
    }
    out
}

/// 段落切分：空行分段；段落内换行压成空格；超长段落按句/词边界切成 <= max_chars 的块。
fn paragraphs_and_chunks(text: &str, max_chars: usize) -> Vec<Vec<String>> {
    let cleaned = clean_source(text);
    let mut paragraphs: Vec<String> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for line in cleaned.lines() {
        if line.trim().is_empty() {
            if !cur.is_empty() {
                paragraphs.push(cur.join(" "));
                cur.clear();
            }
        } else {
            let t = line.trim();
            if !t.is_empty() {
                cur.push(t);
            }
        }
    }
    if !cur.is_empty() {
        paragraphs.push(cur.join(" "));
    }
    paragraphs
        .into_iter()
        .map(|p| split_chunks(&p, max_chars))
        .collect()
}

fn split_chunks(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(40);
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let mut end = (start + max_chars).min(chars.len());
        if end < chars.len() {
            // 优先在句子边界截断
            let mut cut = None;
            for i in (start + max_chars / 3..end).rev() {
                if matches!(chars[i], '.' | '!' | '?' | ';' | ':' | '。' | '！' | '？' | '；') {
                    cut = Some(i + 1);
                    break;
                }
            }
            if cut.is_none() {
                for i in (start + max_chars / 3..end).rev() {
                    if chars[i].is_whitespace() {
                        cut = Some(i + 1);
                        break;
                    }
                }
            }
            if let Some(c) = cut {
                end = c;
            }
        }
        let seg: String = chars[start..end].iter().collect();
        let seg = seg.trim().to_string();
        if !seg.is_empty() {
            out.push(seg);
        }
        start = end;
    }
    out
}

// ---------------------------------------------------------------------------
// ONNX Runtime C shim FFI
// ---------------------------------------------------------------------------

mod ffi {
    use super::{c_char, c_int, c_void};

    #[repr(C)]
    pub struct MltSession {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct MltValue {
        _private: [u8; 0],
    }

    extern "C" {
        pub fn mlt_ort_init(
            dll_path_utf16: *const u16,
            err: *mut c_char,
            err_len: c_int,
        ) -> c_int;
        pub fn mlt_ort_version() -> *const c_char;
        pub fn mlt_ort_free(p: *mut c_void);
        pub fn mlt_session_create(
            model_data: *const c_void,
            model_len: usize,
            threads: c_int,
            err: *mut c_char,
            err_len: c_int,
        ) -> *mut MltSession;
        pub fn mlt_session_free(s: *mut MltSession);
        pub fn mlt_session_input_count(s: *mut MltSession) -> c_int;
        pub fn mlt_session_input_name(s: *mut MltSession, index: c_int) -> *mut c_char;
        pub fn mlt_session_output_count(s: *mut MltSession) -> c_int;
        pub fn mlt_session_output_name(s: *mut MltSession, index: c_int) -> *mut c_char;
        pub fn mlt_session_run(
            s: *mut MltSession,
            n_inputs: c_int,
            input_names: *const *const c_char,
            input_values: *const *mut MltValue,
            n_outputs: c_int,
            output_names: *const *const c_char,
            output_values: *mut *mut MltValue,
            err: *mut c_char,
            err_len: c_int,
        ) -> c_int;
        pub fn mlt_value_from_raw(
            dtype: c_int,
            data: *const c_void,
            data_len: usize,
            dims: *const i64,
            ndims: c_int,
            err: *mut c_char,
            err_len: c_int,
        ) -> *mut MltValue;
        pub fn mlt_value_free(v: *mut MltValue);
        pub fn mlt_value_data(v: *mut MltValue) -> *const c_void;
        pub fn mlt_value_info(
            v: *mut MltValue,
            dims_out: *mut i64,
            cap_dims: c_int,
            elem_type_out: *mut c_int,
            len_out: *mut usize,
        ) -> c_int;
    }
}

const ERR_BUF: usize = 512;

fn err_string(buf: &[c_char; ERR_BUF]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()).to_string_lossy().trim().to_string() }
}

fn take_ort_string(ptr: *mut c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let s = unsafe { CStr::from_ptr(ptr).to_string_lossy().to_string() };
    unsafe { ffi::mlt_ort_free(ptr as *mut c_void) };
    s
}

static ORT_VERSION: Mutex<Option<String>> = Mutex::new(None);

/// 运行时状态（`onnxruntime.dll` 是否可用、版本）。
#[derive(Debug, Clone, Serialize)]
pub struct RuntimeInfo {
    pub available: bool,
    pub version: String,
    pub path: String,
    pub error: Option<String>,
}

fn ensure_runtime(dll_path: &Path) -> Result<String, String> {
    let mut g = ORT_VERSION
        .lock()
        .map_err(|_| "运行时锁异常".to_string())?;
    if let Some(v) = g.as_ref() {
        return Ok(v.clone());
    }
    if !dll_path.is_file() {
        return Err(format!(
            "未找到 onnxruntime.dll（应位于 {}）。请使用完整安装包，或把 onnxruntime.dll 放到程序目录。",
            dll_path.display()
        ));
    }
    #[cfg(windows)]
    let wide: Vec<u16> = {
        use std::os::windows::ffi::OsStrExt;
        dll_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    #[cfg(not(windows))]
    let wide: Vec<u16> = Vec::new();

    let mut err = [0 as c_char; ERR_BUF];
    let rc = unsafe { ffi::mlt_ort_init(wide.as_ptr(), err.as_mut_ptr(), ERR_BUF as c_int) };
    if rc != 0 {
        let msg = err_string(&err);
        // 若 shim 已初始化但上次读取版本失败，这里直接报错
        return Err(format!(
            "加载 onnxruntime.dll 失败：{}",
            if msg.is_empty() { "未知错误".into() } else { msg }
        ));
    }
    let ver_ptr = unsafe { ffi::mlt_ort_version() };
    let ver = if ver_ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ver_ptr).to_string_lossy().to_string() }
    };
    *g = Some(ver.clone());
    Ok(ver)
}

/// 查询运行时可用性（会尝试加载 DLL；失败不缓存，便于用户补上 DLL 后重试）。
pub fn runtime_info(dll_path: &Path) -> RuntimeInfo {
    let path = dll_path.display().to_string();
    match ensure_runtime(dll_path) {
        Ok(v) => RuntimeInfo {
            available: true,
            version: v,
            path,
            error: None,
        },
        Err(e) => RuntimeInfo {
            available: false,
            version: String::new(),
            path,
            error: Some(e),
        },
    }
}

struct RawSession {
    ptr: *mut ffi::MltSession,
}
unsafe impl Send for RawSession {}

impl Drop for RawSession {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { ffi::mlt_session_free(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

impl RawSession {
    fn names(ptr: *mut ffi::MltSession) -> (Vec<String>, Vec<String>) {
        let mut ins = Vec::new();
        let mut outs = Vec::new();
        unsafe {
            let n = ffi::mlt_session_input_count(ptr);
            for i in 0..n.max(0) {
                ins.push(take_ort_string(ffi::mlt_session_input_name(ptr, i)));
            }
            let n = ffi::mlt_session_output_count(ptr);
            for i in 0..n.max(0) {
                outs.push(take_ort_string(ffi::mlt_session_output_name(ptr, i)));
            }
        }
        (ins, outs)
    }
}

struct RawValue {
    ptr: *mut ffi::MltValue,
    /// 输入张量引用这块内存（ONNX Runtime 不复制数据），必须保持存活到 value 释放。
    _backing: Option<Vec<u8>>,
}
unsafe impl Send for RawValue {}

impl Drop for RawValue {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { ffi::mlt_value_free(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

impl RawValue {
    fn ptr(&self) -> *mut ffi::MltValue {
        self.ptr
    }

    fn from_raw(dtype: c_int, mut backing: Vec<u8>, dims: &[i64]) -> Result<Self, String> {
        let mut err = [0 as c_char; ERR_BUF];
        let ptr = unsafe {
            ffi::mlt_value_from_raw(
                dtype,
                backing.as_ptr() as *const c_void,
                backing.len(),
                dims.as_ptr(),
                dims.len() as c_int,
                err.as_mut_ptr(),
                ERR_BUF as c_int,
            )
        };
        if ptr.is_null() {
            return Err(format!("创建张量失败：{}", err_string(&err)));
        }
        backing.shrink_to_fit();
        Ok(RawValue {
            ptr,
            _backing: Some(backing),
        })
    }

    fn from_i64(data: &[i64], dims: &[i64]) -> Result<Self, String> {
        let bytes = unsafe {
            std::slice::from_raw_parts(data.as_ptr() as *const u8, std::mem::size_of_val(data))
        };
        Self::from_raw(0, bytes.to_vec(), dims)
    }

    fn info(&self) -> Result<(Vec<i64>, usize), String> {
        let mut dims = [0i64; 16];
        let mut et = 0i32;
        let mut len = 0usize;
        let n = unsafe {
            ffi::mlt_value_info(
                self.ptr,
                dims.as_mut_ptr(),
                16,
                &mut et,
                &mut len,
            )
        };
        if n < 0 || n as usize > dims.len() {
            return Err("读取输出张量信息失败".into());
        }
        Ok((dims[..n as usize].to_vec(), len))
    }

    fn data(&self) -> *const c_void {
        unsafe { ffi::mlt_value_data(self.ptr) }
    }

    fn as_f32_slice(&self) -> Result<&[f32], String> {
        let (_, len) = self.info()?;
        let p = self.data() as *const f32;
        if p.is_null() {
            return Err("张量数据指针为空".into());
        }
        Ok(unsafe { std::slice::from_raw_parts(p, len) })
    }
}

/// 按给定输入名/输出名运行 session，返回与 `out_names` 顺序一致的输出值。
fn run_session(
    session: &RawSession,
    in_names: &[String],
    in_ptrs: &[*mut ffi::MltValue],
    out_names: &[String],
) -> Result<Vec<RawValue>, String> {
    debug_assert_eq!(in_names.len(), in_ptrs.len());
    let c_in_names: Vec<CString> = in_names
        .iter()
        .map(|n| CString::new(n.as_str()).map_err(|_| "输入名包含 NUL".to_string()))
        .collect::<Result<_, _>>()?;
    let c_out_names: Vec<CString> = out_names
        .iter()
        .map(|n| CString::new(n.as_str()).map_err(|_| "输出名包含 NUL".to_string()))
        .collect::<Result<_, _>>()?;
    let mut name_ptrs: Vec<*const c_char> = c_in_names.iter().map(|c| c.as_ptr()).collect();
    let mut out_name_ptrs: Vec<*const c_char> = c_out_names.iter().map(|c| c.as_ptr()).collect();
    let mut out_vals: Vec<*mut ffi::MltValue> = vec![std::ptr::null_mut(); out_names.len()];
    let mut ptrs: Vec<*mut ffi::MltValue> = in_ptrs.to_vec();
    let mut err = [0 as c_char; ERR_BUF];
    let rc = unsafe {
        ffi::mlt_session_run(
            session.ptr,
            ptrs.len() as c_int,
            name_ptrs.as_mut_ptr(),
            ptrs.as_mut_ptr(),
            out_names.len() as c_int,
            out_name_ptrs.as_mut_ptr(),
            out_vals.as_mut_ptr(),
            err.as_mut_ptr(),
            ERR_BUF as c_int,
        )
    };
    if rc != 0 {
        return Err(format!("模型推理失败：{}", err_string(&err)));
    }
    debug_assert_eq!(ptr0_len(&out_vals), out_names.len());
    Ok(out_vals
        .into_iter()
        .map(|ptr| RawValue {
            ptr,
            _backing: None,
        })
        .collect())
}

fn ptr0_len(v: &[*mut ffi::MltValue]) -> usize {
    v.len()
}

// ---------------------------------------------------------------------------
// 引擎
// ---------------------------------------------------------------------------

struct LoadedEngine {
    model_dir: PathBuf,
    tokenizer: Tokenizer,
    enc: RawSession,
    dec0: RawSession,
    dec_past: RawSession,
    enc_in_names: Vec<String>,
    enc_out_names: Vec<String>,
    dec0_in_names: Vec<String>,
    dec0_out_names: Vec<String>,
    dec_past_in_names: Vec<String>,
    dec_past_out_names: Vec<String>,
}

// RawSession 已声明 Send；引擎整体由全局 Mutex 串行访问。
unsafe impl Send for LoadedEngine {}

impl LoadedEngine {
    fn load(model_dir: &Path, dll_path: &Path) -> Result<Self, String> {
        if !model_installed(model_dir) {
            return Err("离线翻译模型尚未安装，请到 设置 → 翻译 下载或导入模型".into());
        }
        ensure_runtime(dll_path)?;
        let tok_path = model_dir.join(TOKENIZER_FILE);
        if !tokenizer_is_fixed(&tok_path) {
            let raw = fs::read(&tok_path).map_err(|e| format!("读取分词器失败: {e}"))?;
            let fixed = fix_tokenizer_json(&raw)?;
            fs::write(&tok_path, fixed).map_err(|e| format!("修正分词器失败: {e}"))?;
        }
        let tokenizer = Tokenizer::from_file(&tok_path).map_err(|e| {
            format!(
                "加载分词器失败（{}）：{e}",
                tok_path.display()
            )
        })?;

        let threads = std::thread::available_parallelism()
            .map(|n| n.get().min(4) as c_int)
            .unwrap_or(4)
            .max(1);

        let create = |file: &str| -> Result<RawSession, String> {
            let path = model_dir.join(file);
            let bytes = fs::read(&path)
                .map_err(|e| format!("读取模型文件 {} 失败: {e}", path.display()))?;
            let mut err = [0 as c_char; ERR_BUF];
            let ptr = unsafe {
                ffi::mlt_session_create(
                    bytes.as_ptr() as *const c_void,
                    bytes.len(),
                    threads,
                    err.as_mut_ptr(),
                    ERR_BUF as c_int,
                )
            };
            if ptr.is_null() {
                return Err(format!("加载模型 {} 失败：{}", file, err_string(&err)));
            }
            Ok(RawSession { ptr })
        };

        let enc = create(ENCODER_FILE)?;
        let dec0 = create(DECODER_FILE)?;
        let dec_past = create(DECODER_PAST_FILE)?;
        let (enc_in_names, enc_out_names) = RawSession::names(enc.ptr);
        let (dec0_in_names, dec0_out_names) = RawSession::names(dec0.ptr);
        let (dec_past_in_names, dec_past_out_names) = RawSession::names(dec_past.ptr);

        if !enc_out_names.iter().any(|n| n == "last_hidden_state") {
            return Err("encoder 模型输出缺少 last_hidden_state".into());
        }
        if !dec0_out_names.iter().any(|n| n == "logits") {
            return Err("decoder 模型输出缺少 logits".into());
        }
        if !dec_past_out_names.iter().any(|n| n == "logits") {
            return Err("decoder_with_past 模型输出缺少 logits".into());
        }

        Ok(LoadedEngine {
            model_dir: model_dir.to_path_buf(),
            tokenizer,
            enc,
            dec0,
            dec_past,
            enc_in_names,
            enc_out_names,
            dec0_in_names,
            dec0_out_names,
            dec_past_in_names,
            dec_past_out_names,
        })
    }

    /// 翻译单块文本（<= ~500 源 token）。
    fn translate_chunk(&self, text: &str) -> Result<String, String> {
        let encoding = self
            .tokenizer
            .encode(text, true)
            .map_err(|e| format!("分词失败：{e}"))?;
        let mut ids: Vec<u32> = encoding.get_ids().to_vec();
        if ids.is_empty() {
            return Ok(String::new());
        }
        // 模型最大位置 512：源 token 上限 500，并保留结尾 </s>
        const MAX_SRC_TOKENS: usize = 500;
        if ids.len() > MAX_SRC_TOKENS {
            ids.truncate(MAX_SRC_TOKENS - 1);
            ids.push(EOS_ID as u32);
        }
        let ids_i64: Vec<i64> = ids.iter().map(|&x| x as i64).collect();
        let src_len = ids_i64.len() as i64;
        let mask_vec: Vec<i64> = vec![1; ids_i64.len()];

        let input_ids = RawValue::from_i64(&ids_i64, &[1, src_len])?;
        let attention_mask = RawValue::from_i64(&mask_vec, &[1, src_len])?;

        // 1) encoder
        let mut enc_ptrs: Vec<*mut ffi::MltValue> = Vec::new();
        for name in &self.enc_in_names {
            match name.as_str() {
                "input_ids" => enc_ptrs.push(input_ids.ptr()),
                "attention_mask" => enc_ptrs.push(attention_mask.ptr()),
                other => return Err(format!("未预期的 encoder 输入：{other}")),
            }
        }
        let enc_outs = run_session(&self.enc, &self.enc_in_names, &enc_ptrs, &self.enc_out_names)?;
        let mut hidden_val: Option<RawValue> = None;
        for (name, val) in self.enc_out_names.iter().zip(enc_outs.into_iter()) {
            if name == "last_hidden_state" {
                hidden_val = Some(val);
            }
        }
        let hidden = hidden_val.ok_or_else(|| "encoder 缺少 last_hidden_state 输出".to_string())?;
        let (hdims, _hlen) = hidden.info()?;
        if hdims.len() != 3 || hdims[2] as usize != D_MODEL {
            return Err(format!("encoder 输出形状异常：{hdims:?}"));
        }
        let enc_seq = hdims[1];

        // 2) decoder 首步（decoder_start_token_id = pad = 65000）
        let start_val = RawValue::from_i64(&[PAD_ID], &[1, 1])?;
        let mut d0_ptrs: Vec<*mut ffi::MltValue> = Vec::new();
        for name in &self.dec0_in_names {
            match name.as_str() {
                "encoder_attention_mask" => d0_ptrs.push(attention_mask.ptr()),
                "input_ids" => d0_ptrs.push(start_val.ptr()),
                "encoder_hidden_states" => d0_ptrs.push(hidden.ptr()),
                other => return Err(format!("未预期的 decoder 输入：{other}")),
            }
        }
        let d0_outs = run_session(&self.dec0, &self.dec0_in_names, &d0_ptrs, &self.dec0_out_names)?;
        let mut d0_map: HashMap<String, RawValue> = self
            .dec0_out_names
            .iter()
            .cloned()
            .zip(d0_outs.into_iter())
            .collect();
        let logits0 = d0_map
            .remove("logits")
            .ok_or_else(|| "decoder 缺少 logits 输出".to_string())?;
        let mut next = argmax_last(&logits0)?;
        drop(logits0);

        let mut enc_kv: HashMap<String, RawValue> = HashMap::new();
        let mut dec_kv: HashMap<String, RawValue> = HashMap::new();
        for (name, val) in d0_map {
            let Some(suffix) = name.strip_prefix("present.") else {
                continue;
            };
            if suffix.contains(".encoder.") {
                enc_kv.insert(suffix.to_string(), val);
            } else if suffix.contains(".decoder.") {
                dec_kv.insert(suffix.to_string(), val);
            }
        }
        if enc_kv.len() != LAYERS * 2 || dec_kv.len() != LAYERS * 2 {
            return Err(format!(
                "decoder KV 输出数量不符合预期（encoder={}, decoder={}）",
                enc_kv.len(),
                dec_kv.len()
            ));
        }
        let _ = (HEADS, HEAD_DIM);

        let mut generated: Vec<u32> = Vec::new();
        if next != EOS_ID && next != PAD_ID {
            generated.push(next as u32);
        }
        let max_new = (((src_len as f32) * 1.8).ceil() as usize + 16).clamp(32, 400);

        // 3) 逐步贪心解码（decoder_with_past）
        for _ in 0..max_new {
            if next == EOS_ID || next == PAD_ID {
                break;
            }
            let token_val = RawValue::from_i64(&[next], &[1, 1])?;
            let mut in_ptrs: Vec<*mut ffi::MltValue> = Vec::with_capacity(self.dec_past_in_names.len());
            for name in &self.dec_past_in_names {
                let ptr = match name.as_str() {
                    "input_ids" => token_val.ptr(),
                    "encoder_attention_mask" => attention_mask.ptr(),
                    other => {
                        if let Some(suffix) = other.strip_prefix("past_key_values.") {
                            dec_kv
                                .get(suffix)
                                .or_else(|| enc_kv.get(suffix))
                                .ok_or_else(|| format!("缺少 KV 缓存：{suffix}"))?
                                .ptr()
                        } else {
                            return Err(format!("未预期的 decoder_with_past 输入：{other}"));
                        }
                    }
                };
                in_ptrs.push(ptr);
            }
            let outs = run_session(
                &self.dec_past,
                &self.dec_past_in_names,
                &in_ptrs,
                &self.dec_past_out_names,
            )?;
            let mut new_dec: HashMap<String, RawValue> = HashMap::new();
            let mut logits: Option<RawValue> = None;
            for (name, val) in self.dec_past_out_names.iter().zip(outs.into_iter()) {
                if name == "logits" {
                    logits = Some(val);
                } else if let Some(suffix) = name.strip_prefix("present.") {
                    if suffix.contains(".decoder.") {
                        new_dec.insert(suffix.to_string(), val);
                    }
                }
            }
            let logits = logits.ok_or_else(|| "decoder_with_past 缺少 logits 输出".to_string())?;
            let nxt = argmax_last(&logits)?;
            drop(logits);
            if new_dec.len() != LAYERS * 2 {
                return Err(format!("decoder_with_past KV 数量异常：{}", new_dec.len()));
            }
            dec_kv = new_dec;
            next = nxt;
            if next == EOS_ID || next == PAD_ID {
                break;
            }
            generated.push(next as u32);
            // 防止贪心解码陷入重复循环
            if generated.len() >= 24 {
                let n = generated.len();
                let a = &generated[n - 8..n - 4];
                let b = &generated[n - 4..n];
                if a == b {
                    // 再检查一次前一组
                    let c = &generated[n - 12..n - 8];
                    if c == a {
                        let remove = 4;
                        let keep = generated.len() - remove;
                        generated.truncate(keep);
                        break;
                    }
                }
            }
        }
        let _ = enc_seq;
        if generated.is_empty() {
            return Ok(String::new());
        }
        let out = self
            .tokenizer
            .decode(&generated, true)
            .map_err(|e| format!("反分词失败：{e}"))?;
        Ok(out.replace(' ', " ").trim().to_string())
    }

    /// 整段正文翻译：按段落处理，跳过已是中文或没有英文的段落；逐块翻译后拼接。
    fn translate_document(&self, text: &str) -> Result<String, String> {
        let cleaned = clean_source(text);
        let budget_chars = MAX_INPUT_CHARS;
        let mut used = 0usize;
        let mut out_paras: Vec<String> = Vec::new();
        let mut truncated = false;
        for para_chunks in paragraphs_and_chunks(&cleaned, 360) {
            if truncated {
                break;
            }
            if para_chunks.is_empty() {
                continue;
            }
            let orig = para_chunks.join(" ");
            if !needs_translation(&orig) {
                out_paras.push(orig);
                continue;
            }
            let mut translated_parts: Vec<String> = Vec::new();
            for chunk in &para_chunks {
                if used >= budget_chars {
                    truncated = true;
                    break;
                }
                let remain = budget_chars - used;
                let piece: String = chunk.chars().take(remain).collect();
                used += piece.chars().count();
                let t = self.translate_chunk(&piece)?;
                let t = t.trim();
                if !t.is_empty() {
                    translated_parts.push(t.to_string());
                }
            }
            if !translated_parts.is_empty() {
                out_paras.push(translated_parts.join(""));
            } else if !orig.is_empty() {
                out_paras.push(orig);
            }
        }
        let mut result = out_paras.join("\n\n");
        if truncated {
            if !result.is_empty() {
                result.push_str("\n\n");
            }
            result.push_str("……（内容过长，仅翻译前 12000 字符）");
        }
        Ok(result)
    }
}

fn argmax_last(val: &RawValue) -> Result<i64, String> {
    let (dims, len) = val.info()?;
    if dims.is_empty() || len == 0 {
        return Err("logits 为空".into());
    }
    let vocab = *dims.last().unwrap() as usize;
    if vocab == 0 || len < vocab {
        return Err(format!("logits 形状异常：{dims:?}"));
    }
    let data = val.as_f32_slice()?;
    let start = len - vocab;
    let mut best = 0usize;
    let mut best_v = f32::NEG_INFINITY;
    for (i, &v) in data[start..start + vocab].iter().enumerate() {
        if v.is_finite() && v > best_v {
            best_v = v;
            best = i;
        }
    }
    Ok(best as i64)
}

static ENGINE: Mutex<Option<LoadedEngine>> = Mutex::new(None);

/// 把英文文本翻译为简体中文（完全本地推理，不联网）。
///
/// - `model_dir`：`model_dir(data_root)`；
/// - `dll_path`：`default_dll_path(exe_dir)`；
/// - 已是中文或没有英文时返回原文（由调用方先用 `needs_translation` 判断）。
pub fn translate_en_zh(model_dir: &Path, dll_path: &Path, text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    let mut guard = ENGINE
        .lock()
        .map_err(|_| "翻译引擎锁异常".to_string())?;
    let need_reload = guard
        .as_ref()
        .map(|e| e.model_dir != model_dir)
        .unwrap_or(true);
    if need_reload {
        *guard = None;
        *guard = Some(LoadedEngine::load(model_dir, dll_path)?);
    }
    let engine = guard.as_ref().unwrap();
    engine.translate_document(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_chinese_and_english() {
        assert_eq!(detect_lang("你好，这是中文邮件。"), Lang::Zh);
        assert_eq!(
            detect_lang("Please review the attached contract before Friday."),
            Lang::En
        );
        assert_eq!(detect_lang("12345 !!!"), Lang::Other);
        assert!(needs_translation("Hello, how are you?"));
        assert!(!needs_translation("   "));
        assert!(!needs_translation("你好 hello"));
        assert!(!needs_translation("2026-12-25 10:30"));
    }

    #[test]
    fn splits_long_paragraphs_within_limit() {
        let long = "This is a sentence. ".repeat(50);
        let chunks = split_chunks(long.trim(), 120);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(c.chars().count() <= 120, "chunk too long: {}", c.chars().count());
            assert!(!c.is_empty());
        }
        let paras = paragraphs_and_chunks("Hello world.\n\nSecond paragraph.\r\nline break", 360);
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0], vec!["Hello world.".to_string()]);
        assert_eq!(paras[1], vec!["Second paragraph. line break".to_string()]);
    }

    #[test]
    fn cache_key_is_stable_and_sensitive() {
        let a = cache_key("Hello world.");
        let b = cache_key("Hello world.");
        let c = cache_key("Hello world!");
        assert_eq!(a.len(), 64);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn tokenizer_fix_clears_normalizer_and_model_presence() {
        let raw = br#"{"version":"1.0","normalizer":{"type":"Precompiled","precompiled_charsmap":null},"model":{"type":"Unigram","vocab":[]}}"#;
        let fixed = fix_tokenizer_json(raw).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&fixed).unwrap();
        assert!(v.get("normalizer").unwrap().is_null());
        assert_eq!(v["model"]["type"], "Unigram");
    }

    #[test]
    fn empty_model_dir_is_not_installed() {
        let dir = std::env::temp_dir().join(format!("mlt-tr-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(!model_installed(&dir));
        assert_eq!(model_size_bytes(&dir), 0);
        // 无清单也不应视为已安装
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(MANIFEST_FILE), b"{}").unwrap();
        assert!(!model_installed(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_info_reports_missing_dll() {
        let info = runtime_info(Path::new("Z:/definitely/missing/onnxruntime.dll"));
        assert!(!info.available);
        assert!(info.error.unwrap_or_default().contains("onnxruntime.dll"));
    }

    #[test]
    #[ignore = "需要本机已下载模型与 onnxruntime.dll（MAILTRANSLATE_TEST_MODEL_DIR / MAILTHREAD_ONNXRUNTIME_DLL）"]
    fn real_model_translates_english_to_chinese() {
        let dir = PathBuf::from(
            std::env::var("MAILTRANSLATE_TEST_MODEL_DIR")
                .expect("set MAILTRANSLATE_TEST_MODEL_DIR to installed model dir"),
        );
        let dll = default_dll_path(&std::env::current_exe().unwrap().parent().unwrap().to_path_buf());
        assert!(model_installed(&dir), "model not installed at {}", dir.display());
        let out = translate_en_zh(
            &dir,
            &dll,
            "Thank you for your email. Please find the invoice attached.",
        )
        .unwrap();
        assert!(out.contains("发票") || out.contains("附件"), "unexpected translation: {out}");
        eprintln!("translated: {out}");
    }
}
