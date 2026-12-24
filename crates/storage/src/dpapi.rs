//! Windows DPAPI 加解密（CryptProtectData / CryptUnprotectData）。
//!
//! 账号凭据（密码 / OAuth2 token）写入 SQLite 前用 DPAPI 加密：
//! 密文绑定当前 Windows 用户，其它用户或拷走的数据库文件无法解密。
//! 非 Windows 平台仅作占位（本项目只发布 Windows 桌面端）。

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    /// 不弹任何 UI 提示（后台解密用）。
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    /// 附加熵：应用固定的上下文，避免同用户其它程序用「无熵」调用直接解开。
    const ENTROPY: &[u8] = b"mail-desktop::credentials::v1";

    fn blob(data: &[u8]) -> DataBlob {
        DataBlob {
            cb_data: data.len() as u32,
            pb_data: data.as_ptr() as *mut u8,
        }
    }

    fn last_err(what: &str) -> String {
        let code = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(0);
        format!("DPAPI {what}失败（错误码 {code}）")
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let in_blob = blob(plain);
        let ent = blob(ENTROPY);
        let mut out = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                std::ptr::null(),
                &ent,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(last_err("加密"));
        }
        let res = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize).to_vec() };
        unsafe {
            LocalFree(out.pb_data as *mut c_void);
        }
        Ok(res)
    }

    pub fn unprotect(blob_in: &[u8]) -> Result<Vec<u8>, String> {
        let in_blob = blob(blob_in);
        let ent = blob(ENTROPY);
        let mut out = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                std::ptr::null_mut(),
                &ent,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(last_err("解密"));
        }
        let res = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize).to_vec() };
        unsafe {
            LocalFree(out.pb_data as *mut c_void);
        }
        Ok(res)
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        Ok(plain.to_vec())
    }
    pub fn unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
        Ok(blob.to_vec())
    }
}

pub use imp::{protect, unprotect};
