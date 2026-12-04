//! 网络与设备身份：密码派生、设备码

use sha2::{Digest, Sha256};

/// 数据面 PSK：sha256("veyra-data" || 密码 || 网络名) 取 32 字节
pub fn data_key(net: &str, password: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"veyra-data");
    h.update(password.as_bytes());
    h.update(net.as_bytes());
    let d = h.finalize();
    let mut k = [0u8; 32];
    k.copy_from_slice(&d);
    k
}

/// 控制面鉴权证明：sha256("veyra-auth" || 密码 || 网络名) 的 hex
pub fn auth_proof(net: &str, password: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"veyra-auth");
    h.update(password.as_bytes());
    h.update(net.as_bytes());
    hex::encode(h.finalize())
}

/// 生成人类可读设备码：VY-XXXX-XXXX
pub fn gen_device_code() -> String {
    use rand::Rng;
    const ALPH: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut r = rand::thread_rng();
    let mut s = String::from("VY-");
    for i in 0..8 {
        if i == 4 {
            s.push('-');
        }
        s.push(ALPH[r.gen_range(0..ALPH.len())] as char);
    }
    s
}