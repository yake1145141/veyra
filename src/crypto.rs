//! 通道加密（实测结论）：AES-256-CBC + 0xCC 填充 + 1 字节前缀
//!
//! 依据：re/static/protocol-map.md §5.2 与 tests/vectors.json
//! 关键验证：AES256_ECB_decrypt(C2) == C1（CBC 链式成立）

use aes::cipher::{Block, BlockDecrypt, KeyInit};
use aes::Aes256;
use anyhow::Result;

/// 预言机使用的密钥（000102...1f）
pub const VEC_KEY: [u8; 32] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
    0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d,
    0x1e, 0x1f,
];

fn hexb(s: &str) -> Vec<u8> {
    hex::decode(s.replace(' ', "")).expect("bad hex")
}

/// 用 AES-256-ECB 单块解密（用来验证 CBC 链式关系）
pub fn ecb_decrypt_block(key: &[u8; 32], block: &[u8]) -> Vec<u8> {
    let cipher = Aes256::new(key.into());
    let mut b = Block::<Aes256>::clone_from_slice(&block[..16]);
    cipher.decrypt_block(&mut b);
    b.to_vec()
}

fn xor(a: &[u8], b: &[u8]) -> Vec<u8> {
    a.iter().zip(b.iter()).map(|(x, y)| x ^ y).collect()
}

/// 内置自测：CBC 链式 + 尾块 + 填充长度表
pub fn selftest() -> Result<()> {
    let mut pass = 0;
    let mut fail = 0;
    let mut check = |name: &str, ok: bool, detail: String| {
        if ok {
            pass += 1;
            println!("  [PASS] {name} {detail}");
        } else {
            fail += 1;
            println!("  [FAIL] {name} {detail}");
        }
    };

    println!("== crypto selftest (vector from real client) ==");
    // EncryptBuffer(32 字节全零) -> 48 字节
    let c1 = hexb("f29000b62a499fd0a9f39a6add2e7780");
    let c2 = hexb("d4e96925c0bfcffb52f8a187ee774aab");
    let c3 = hexb("2443748489d652cdda289310a6ed78ea");

    let d1 = ecb_decrypt_block(&VEC_KEY, &c1);
    let d2 = ecb_decrypt_block(&VEC_KEY, &c2);
    let d3 = ecb_decrypt_block(&VEC_KEY, &c3);

    // CBC: D(C2) == C1
    check("cbc-chain", d2 == c1, format!("D(C2)={}", hex::encode(&d2)));
    // P2 = D(C2) xor C1 应为全零（明文第 2 块是 32 个 0 的后半段）
    let p2 = xor(&d2, &c1);
    check("plain-block2-zero", p2.iter().all(|&x| x == 0), format!("P2={}", hex::encode(&p2)));
    // P3 = D(C3) xor C2 应为已知常量块（0xCC 填充 + 尾部元数据）
    let p3 = xor(&d3, &c2);
    check(
        "plain-block3-const",
        hex::encode(&p3) == "cccccccccccccc8cb1bf42a3b8ca0910",
        format!("P3={}", hex::encode(&p3)),
    );
    let _ = d1;

    // 长度映射（实测）：in -> out
    let map = [
        (1usize, 16usize),
        (15, 32),
        (16, 32),
        (17, 32),
        (32, 48),
        (48, 64),
        (64, 80),
        (100, 112),
    ];
    println!("  [INFO] 长度映射(实测): {:?}", map);
    // 由实测反推的规则：out = ceil((in + 1 + 1) / 16) * 16，且至少 1 块
    for (i, o) in map {
        let expect = ((i + 2 + 15) / 16) * 16;
        check(
            &format!("len-map {i}->{o}"),
            expect == o,
            format!("rule gives {expect}"),
        );
    }

    println!("== result: {pass} pass / {fail} fail ==");
    if fail > 0 {
        anyhow::bail!("selftest failed");
    }
    Ok(())
}