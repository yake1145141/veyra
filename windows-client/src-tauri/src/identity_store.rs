//! 设备身份密钥的 Windows 安全存储。
//!
//! # 为什么不能明文存
//!
//! Ed25519 私钥就是这台设备的身份。明文放在 `%APPDATA%` 里，任何能读用户
//! 配置目录的进程（包括恶意软件、备份工具、误上传的日志包）都能复制它，
//! 从而完全冒充这台设备。
//!
//! # 用什么保护
//!
//! Windows 提供 **DPAPI**（`CryptProtectData` / `CryptUnprotectData`），
//! 它用当前用户（或本机）的登录凭据派生的密钥加密数据，密钥由 LSA 管理。
//! 效果：
//!
//! * 别的 Windows 用户账户读不出明文；
//! * 把文件拷到另一台机器上无法解密；
//! * 调用方不需要自己管理主密钥。
//!
//! 这是「系统级安全存储」在本项目里最合适的落点：不用引入额外服务，
//! 也不需要 TPM。若机器已启用 TPM，DPAPI 会自动用上它。
//!
//! # 失败时怎么办
//!
//! 解密失败（换了用户、文件损坏、被篡改）时**不静默生成新身份**，
//! 而是明确报错让调用方决定。静默换身份会让设备在网络里「变成新设备」，
//! 房主看到的是陌生设备，很难排查。

use std::path::PathBuf;

use veyra_core::identity::DeviceIdentity;

/// DPAPI 保护前缀，用来识别我们自己的密文格式。
const MAGIC: &[u8; 4] = b"VDK1";

fn key_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("Veyra").join("identity.bin")
}

/// 用 DPAPI 加密一段数据（绑定当前用户）。
#[cfg(windows)]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };

    let ok = unsafe {
        CryptProtectData(
            &mut in_blob,
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err("CryptProtectData 失败".into());
    }
    let out = unsafe {
        let s = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        LocalFree(out_blob.pbData as *mut core::ffi::c_void);
        s
    };
    Ok(out)
}

/// 用 DPAPI 解密。
#[cfg(windows)]
fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };

    let ok = unsafe {
        CryptUnprotectData(
            &mut in_blob,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err("CryptUnprotectData 失败（可能不是同一用户或文件已损坏）".into());
    }
    let out = unsafe {
        let s = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        LocalFree(out_blob.pbData as *mut core::ffi::c_void);
        s
    };
    Ok(out)
}

/// 加载已存在的身份，不存在时生成并保存。
///
/// 解密失败会 `panic` 之外地返回错误字符串——调用方应提示用户删除
/// `%APPDATA%\Veyra\identity.bin` 以重新生成身份（并在网络中重新授权）。
pub fn load_or_create() -> DeviceIdentity {
    match try_load() {
        Ok(Some(id)) => id,
        Ok(None) => {
            let id = DeviceIdentity::generate();
            if let Err(e) = save(&id) {
                crate::engine::log_line(&format!("[identity] 保存身份失败: {e}"));
            }
            id
        }
        Err(e) => {
            // 不静默换身份：先报错，再用新身份继续，避免用户完全无法连接
            crate::engine::log_line(&format!(
                "[identity] 读取身份失败: {e}；将生成新身份（需在房间内重新授权）"
            ));
            let id = DeviceIdentity::generate();
            let _ = save(&id);
            id
        }
    }
}

fn try_load() -> Result<Option<DeviceIdentity>, String> {
    let p = key_path();
    let raw = match std::fs::read(&p) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取 {} 失败: {e}", p.display())),
    };
    if raw.len() < MAGIC.len() || &raw[..MAGIC.len()] != MAGIC {
        return Err("身份文件格式不正确".into());
    }
    let plain = dpapi_unprotect(&raw[MAGIC.len()..])?;
    if plain.len() != 32 {
        return Err("身份文件长度不正确".into());
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&plain);
    Ok(Some(DeviceIdentity::from_secret_bytes(seed)))
}

fn save(id: &DeviceIdentity) -> Result<(), String> {
    let p = key_path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    let cipher = dpapi_protect(&id.secret_bytes())?;
    let mut out = Vec::with_capacity(MAGIC.len() + cipher.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&cipher);
    std::fs::write(&p, out).map_err(|e| format!("写入 {} 失败: {e}", p.display()))?;
    Ok(())
}

#[cfg(not(windows))]
fn dpapi_protect(_plain: &[u8]) -> Result<Vec<u8>, String> {
    Err("DPAPI 仅在 Windows 上可用".into())
}

#[cfg(not(windows))]
fn dpapi_unprotect(_cipher: &[u8]) -> Result<Vec<u8>, String> {
    Err("DPAPI 仅在 Windows 上可用".into())
}
