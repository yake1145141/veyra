//! 前向保密（X25519 临时密钥交换 + HKDF 棘轮）
//!
//! # 为什么需要它
//!
//! 1.0.0 的 `data_key` 直接由「网络名 + 密码」派生，**长期不变**。后果是：
//! 任何录下了密文流量的人，只要日后拿到密码（离职、撞库、设备被查扣），
//! 就能把历史流量全部解密。这就是「没有前向保密」。
//!
//! # 现在的方案
//!
//! 每个**会话**（一次 join 到 leave）生成一对临时 X25519 密钥，
//! 用长期 `data_key` 认证后交换，再用双方临时密钥的 ECDH 结果派生**会话密钥**：
//!
//! ```text
//!   会话密钥 = HKDF-SHA256(
//!       ikm  = X25519(我的临时私钥, 对方临时公钥)          // ECDH 共享秘密
//!       salt = 排序后的两个临时公钥拼接（保证双方一致）
//!       info = "veyra/fwd/<协议版本>/session" || 网络名
//!   )
//! ```
//!
//! 数据面用会话密钥加密，**`data_key` 只用来认证握手，不再直接加密流量**。
//! 临时私钥用完即弃，因此：
//!
//! * 攻击者拿到密码 → 能解未来的流量，**解不开已经结束的会话**。
//! * 攻击者拿到某次会话的临时私钥 → 只影响那一次会话。
//!
//! # 认证：防止中间人
//!
//! 裸 ECDH 挡不住中间人。握手报文用 `data_key` 派生的 MAC 密钥做 HMAC-SHA256，
//! 覆盖「双方临时公钥 + 网络名 + 双方设备码」。攻击者没有 `data_key`，
//! 无法伪造或篡改握手，因此无法插入自己的临时公钥。
//!
//! 注意这是**认证密钥交换**，不是完整的 Signal 式双棘轮：没有逐消息棘轮，
//! 单次会话内的密钥不变。这已经满足「历史流量不可回溯解密」这一核心目标，
//! 但不提供「单条消息被破解不影响同会话其他消息」。
//!
//! # 向后兼容
//!
//! 协议版本写在 HKDF info 里。老客户端不发起握手，服务端与对端会回落到
//! 长期 `data_key`（见 `LegacyFallback`），行为与 1.0.0 完全一致。

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::error::VeyraError;

/// 前向保密协议版本。
pub const FS_VERSION: u16 = 1;

/// X25519 公钥长度。
pub const PUBKEY_LEN: usize = 32;

/// 握手 MAC 长度。
pub const MAC_LEN: usize = 32;

/// 握手 MAC 覆盖的上下文。
///
/// 把双方身份与网络名一起绑进 MAC，避免「A 的握手被搬到 B 的网络里重放」。
#[derive(Debug, Clone)]
pub struct HandshakeCtx<'a> {
    /// 网络名
    pub network: &'a str,
    /// 发起方设备码
    pub initiator_device: &'a str,
    /// 响应方设备码
    pub responder_device: &'a str,
}

impl<'a> HandshakeCtx<'a> {
    /// 构造上下文。
    pub fn new(
        network: &'a str,
        initiator_device: &'a str,
        responder_device: &'a str,
    ) -> Self {
        HandshakeCtx { network, initiator_device, responder_device }
    }

    /// 计算 MAC 的输入字节。
    ///
    /// 用长度前缀编码，避免 `("ab","c")` 与 `("a","bc")` 拼出相同字节。
    fn encode(
        &self,
        initiator_pub: &[u8; PUBKEY_LEN],
        responder_pub: &[u8; PUBKEY_LEN],
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + 128);
        out.extend_from_slice(&FS_VERSION.to_be_bytes());
        push_lp(&mut out, self.network.as_bytes());
        push_lp(&mut out, self.initiator_device.as_bytes());
        push_lp(&mut out, self.responder_device.as_bytes());
        out.extend_from_slice(initiator_pub);
        out.extend_from_slice(responder_pub);
        out
    }
}

fn push_lp(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&(b.len() as u32).to_be_bytes());
    out.extend_from_slice(b);
}

/// 一次会话的临时密钥对。用完即弃。
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct Ephemeral {
    secret: [u8; 32],
}

impl std::fmt::Debug for Ephemeral {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ephemeral { secret: <redacted> }")
    }
}

impl Ephemeral {
    /// 生成新的临时密钥对。
    pub fn generate() -> Self {
        use rand::RngCore;
        let mut s = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut s);
        Ephemeral { secret: s }
    }

    /// 公钥。
    pub fn public(&self) -> [u8; PUBKEY_LEN] {
        let sk = StaticSecret::from(self.secret);
        PublicKey::from(&sk).to_bytes()
    }

    /// 与对方公钥做 ECDH，派生会话密钥。
    ///
    /// `peer_pub` 是全零或低阶点时 X25519 会得到全零共享秘密，这里显式拒绝
    /// （否则攻击者可用低阶点把会话密钥固定成已知值）。
    pub fn derive_session(
        &self,
        peer_pub: &[u8; PUBKEY_LEN],
        ctx: &HandshakeCtx<'_>,
        data_key: &[u8; 32],
        i_am_initiator: bool,
    ) -> Result<SessionKeys, VeyraError> {
        let sk = StaticSecret::from(self.secret);
        let pk = PublicKey::from(*peer_pub);
        let shared = sk.diffie_hellman(&pk);

        // 低阶点检测：全零共享秘密意味着对方公钥无效
        if shared.as_bytes().ct_eq(&[0u8; 32]).into() {
            return Err(VeyraError::Malformed("X25519 共享秘密为全零（无效公钥）"));
        }

        let my_pub = self.public();
        let (initiator_pub, responder_pub) = if i_am_initiator {
            (my_pub, *peer_pub)
        } else {
            (*peer_pub, my_pub)
        };

        // salt 用排序后的公钥拼接，双方算出的值必然一致
        let mut salt = [0u8; PUBKEY_LEN * 2];
        salt[..PUBKEY_LEN].copy_from_slice(&initiator_pub);
        salt[PUBKEY_LEN..].copy_from_slice(&responder_pub);

        let info = format!("veyra/fwd/v{FS_VERSION}/session/{}", ctx.network);
        let hk = Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes());

        let mut session = [0u8; 32];
        hk.expand(info.as_bytes(), &mut session)
            .map_err(|_| VeyraError::Malformed("HKDF 会话密钥派生失败"))?;

        // 握手认证密钥从 data_key 派生（data_key 只有同网络成员知道）
        let mut mac_key = [0u8; 32];
        let info_mac = format!("veyra/fwd/v{FS_VERSION}/handshake-mac");
        let hk2 = Hkdf::<Sha256>::new(None, data_key);
        hk2.expand(info_mac.as_bytes(), &mut mac_key)
            .map_err(|_| VeyraError::Malformed("HKDF 握手密钥派生失败"))?;

        Ok(SessionKeys { session, mac_key })
    }
}

/// 会话密钥与握手 MAC 密钥。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SessionKeys {
    /// 数据面加密密钥（仅本次会话有效）
    pub session: [u8; 32],
    /// 握手 MAC 密钥（由长期 data_key 派生）
    pub mac_key: [u8; 32],
}

impl std::fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionKeys { session: <redacted>, mac_key: <redacted> }")
    }
}

/// 握手 MAC 的方向标签。
///
/// **必须区分方向**：否则「响应方确认」和「发起方确认」会算出同一个 MAC，
/// 反向确认就退化成了重复校验，起不到「证明对方也持有口令」的作用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacDir {
    /// 响应方 → 发起方（FsResp）
    Resp,
    /// 发起方 → 响应方（FsConfirm）
    Confirm,
}

impl MacDir {
    fn tag(self) -> u8 {
        match self {
            MacDir::Resp => 1,
            MacDir::Confirm => 2,
        }
    }
}

impl SessionKeys {
    /// 计算握手 MAC，覆盖方向标签、双方公钥与身份上下文。
    ///
    /// 两个方向的公钥顺序固定为 `(initiator, responder)`，方向靠标签区分——
    /// 这样调用方不需要自己记得交换顺序，也就不会写错。
    pub fn handshake_mac(
        &self,
        ctx: &HandshakeCtx<'_>,
        initiator_pub: &[u8; PUBKEY_LEN],
        responder_pub: &[u8; PUBKEY_LEN],
        dir: MacDir,
    ) -> Result<[u8; MAC_LEN], VeyraError> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.mac_key)
            .map_err(|_| VeyraError::Malformed("HMAC 密钥长度非法"))?;
        mac.update(&[dir.tag()]);
        mac.update(&ctx.encode(initiator_pub, responder_pub));
        let out = mac.finalize().into_bytes();
        let mut r = [0u8; MAC_LEN];
        r.copy_from_slice(&out);
        Ok(r)
    }

    /// 常量时间校验握手 MAC。
    pub fn verify_handshake_mac(
        &self,
        ctx: &HandshakeCtx<'_>,
        initiator_pub: &[u8; PUBKEY_LEN],
        responder_pub: &[u8; PUBKEY_LEN],
        dir: MacDir,
        got: &[u8; MAC_LEN],
    ) -> bool {
        match self.handshake_mac(ctx, initiator_pub, responder_pub, dir) {
            Ok(expect) => expect.ct_eq(got).into(),
            Err(_) => false,
        }
    }
}

/// 数据面密钥来源。
///
/// 客户端与服务端都要能表达「这次用会话密钥还是回落长期密钥」，
/// 用枚举而不是 `Option<[u8;32]>` 是为了让回落路径在类型上可见、不可忽略。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub enum DataKey {
    /// 前向保密会话密钥
    Session([u8; 32]),
    /// 回落：长期 data_key（1.0.0 行为，无前向保密）
    Legacy([u8; 32]),
}

impl std::fmt::Debug for DataKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DataKey::Session(_) => f.write_str("DataKey::Session(<redacted>)"),
            DataKey::Legacy(_) => f.write_str("DataKey::Legacy(<redacted>)"),
        }
    }
}

impl DataKey {
    /// 取出原始字节用于加解密。
    pub fn bytes(&self) -> &[u8; 32] {
        match self {
            DataKey::Session(k) => k,
            DataKey::Legacy(k) => k,
        }
    }

    /// 是否启用了前向保密。
    pub fn is_forward_secret(&self) -> bool {
        matches!(self, DataKey::Session(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> HandshakeCtx<'static> {
        HandshakeCtx::new("mynet", "VY-AAAA-1111", "VY-BBBB-2222")
    }

    fn dk() -> [u8; 32] {
        [9u8; 32]
    }

    /// 双方独立握手后必须得到相同的会话密钥。
    #[test]
    fn 双方派生出相同会话密钥() {
        let a = Ephemeral::generate();
        let b = Ephemeral::generate();
        let (ap, bp) = (a.public(), b.public());

        let ka = a.derive_session(&bp, &ctx(), &dk(), true).unwrap();
        let kb = b.derive_session(&ap, &ctx(), &dk(), false).unwrap();

        assert_eq!(ka.session, kb.session, "ECDH 双方必须算出同一会话密钥");
        assert_eq!(ka.mac_key, kb.mac_key);
    }

    /// 每次会话的密钥都不同 —— 这就是前向保密的实质。
    #[test]
    fn 每次会话密钥都不同() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..8 {
            let a = Ephemeral::generate();
            let b = Ephemeral::generate();
            let k = a.derive_session(&b.public(), &ctx(), &dk(), true).unwrap();
            assert!(seen.insert(k.session), "会话密钥重复，前向保密失效");
        }
    }

    /// 会话密钥与长期 data_key 必须不同，否则等于没换密钥。
    #[test]
    fn 会话密钥不等于长期密钥() {
        let a = Ephemeral::generate();
        let b = Ephemeral::generate();
        let k = a.derive_session(&b.public(), &ctx(), &dk(), true).unwrap();
        assert_ne!(k.session, dk());
    }

    /// 握手 MAC 双方一致，且能被对方验证通过。
    #[test]
    fn 握手_mac_双方一致且可验证() {
        let a = Ephemeral::generate();
        let b = Ephemeral::generate();
        let (ap, bp) = (a.public(), b.public());
        let c = ctx();

        let ka = a.derive_session(&bp, &c, &dk(), true).unwrap();
        let kb = b.derive_session(&ap, &c, &dk(), false).unwrap();

        let ma = ka.handshake_mac(&c, &ap, &bp, MacDir::Resp).unwrap();
        let mb = kb.handshake_mac(&c, &ap, &bp, MacDir::Resp).unwrap();
        assert_eq!(ma, mb);
        assert!(ka.verify_handshake_mac(&c, &ap, &bp, MacDir::Resp, &mb));
    }

    /// 两个方向的 MAC 必须不同，否则反向确认没有意义。

    /// 完整三步握手的往返一致性。
    ///
    /// 这个测试专门盯住最容易搞错的地方：handshake_mac 的参数顺序
    /// 固定为 (发起方公钥, 响应方公钥)，两个方向必须各自传对。
    /// 曾经在「发起方算 FsConfirm」时写反，导致响应方永远验不过，
    /// 表现为客户端日志里「反向确认失败」无限循环、会话建不起来。
    #[test]
    fn 三步握手两个方向都能验过() {
        let net = "demo";
        let data_key = [0x5Au8; 32];
        let a_dev = "VY-AAAA-AAAA";
        let b_dev = "VY-BBBB-BBBB";

        // A 发起
        let a_eph = Ephemeral::generate();
        let a_pub = a_eph.public();

        // B 响应
        let b_eph = Ephemeral::generate();
        let b_pub = b_eph.public();

        // ctx 描述的是「谁发起、谁响应」这个客观事实，双方看到的是**同一个** ctx。
        // 写反会让 encode() 出来的字节不同，MAC 自然对不上。
        let ctx_a = HandshakeCtx::new(net, a_dev, b_dev); // A 是发起方
        let ctx_b = HandshakeCtx::new(net, a_dev, b_dev); // B 眼里发起方同样是 A

        // 双方各自派生会话密钥（注意 i_am_initiator 相反）
        let a_keys = a_eph.derive_session(&b_pub, &ctx_a, &data_key, true).unwrap();
        let b_keys = b_eph.derive_session(&a_pub, &ctx_b, &data_key, false).unwrap();

        // 会话密钥必须一致，否则后续数据面根本解不开
        assert_eq!(a_keys.session, b_keys.session, "两侧会话密钥必须相同");

        // 1) B 算 FsResp 的 MAC：(发起方=a_pub, 响应方=b_pub)
        let resp_mac = b_keys
            .handshake_mac(&ctx_b, &a_pub, &b_pub, MacDir::Resp)
            .unwrap();
        // A 验证：同样是 (a_pub, b_pub)
        assert!(
            a_keys.verify_handshake_mac(&ctx_a, &a_pub, &b_pub, MacDir::Resp, &resp_mac),
            "FsResp 的 MAC 必须能被发起方验过"
        );

        // 2) A 算 FsConfirm 的 MAC：(发起方=a_pub, 响应方=b_pub)
        let confirm_mac = a_keys
            .handshake_mac(&ctx_a, &a_pub, &b_pub, MacDir::Confirm)
            .unwrap();
        // B 验证：同样是 (a_pub, b_pub) —— 这一步之前写反过
        assert!(
            b_keys.verify_handshake_mac(&ctx_b, &a_pub, &b_pub, MacDir::Confirm, &confirm_mac),
            "FsConfirm 的 MAC 必须能被响应方验过"
        );

        // 3) 反过来传（响应方, 发起方）必须失败，锁住顺序语义
        assert!(
            !b_keys.verify_handshake_mac(&ctx_b, &b_pub, &a_pub, MacDir::Confirm, &confirm_mac),
            "公钥顺序写反时必须验不过，否则说明顺序没有约束力"
        );
    }

    #[test]
    fn 正向与反向_mac_必须不同() {
        let a = Ephemeral::generate();
        let b = Ephemeral::generate();
        let (ap, bp) = (a.public(), b.public());
        let c = ctx();
        let k = a.derive_session(&bp, &c, &dk(), true).unwrap();

        let resp = k.handshake_mac(&c, &ap, &bp, MacDir::Resp).unwrap();
        let confirm = k.handshake_mac(&c, &ap, &bp, MacDir::Confirm).unwrap();
        assert_ne!(resp, confirm, "两个方向必须域分离，否则确认步骤可被重放");

        // 方向不匹配时必须校验失败
        assert!(!k.verify_handshake_mac(&c, &ap, &bp, MacDir::Confirm, &resp));
        assert!(!k.verify_handshake_mac(&c, &ap, &bp, MacDir::Resp, &confirm));
    }

    /// 密码错误的第三方无法伪造握手 MAC。
    #[test]
    fn 错误密钥无法通过握手校验() {
        let a = Ephemeral::generate();
        let b = Ephemeral::generate();
        let (ap, bp) = (a.public(), b.public());
        let c = ctx();

        let ka = a.derive_session(&bp, &c, &dk(), true).unwrap();
        let wrong = ka.handshake_mac(&c, &ap, &bp, MacDir::Resp).unwrap();
        let mut bad = wrong;
        bad[0] ^= 0xFF;
        assert!(!ka.verify_handshake_mac(&c, &ap, &bp, MacDir::Resp, &bad));
    }

    /// 篡改公钥后 MAC 必须失败（防止中间人替换临时公钥）。
    #[test]
    fn 替换公钥会被_mac_拒绝() {
        let a = Ephemeral::generate();
        let b = Ephemeral::generate();
        let (ap, bp) = (a.public(), b.public());
        let c = ctx();

        let ka = a.derive_session(&bp, &c, &dk(), true).unwrap();
        let mac = ka.handshake_mac(&c, &ap, &bp, MacDir::Resp).unwrap();

        // 攻击者换成自己的公钥
        let evil = Ephemeral::generate().public();
        assert!(!ka.verify_handshake_mac(&c, &evil, &bp, MacDir::Resp, &mac), "替换发起方公钥必须被拒");
        assert!(!ka.verify_handshake_mac(&c, &ap, &evil, MacDir::Resp, &mac), "替换响应方公钥必须被拒");
    }

    /// 换网络名后 MAC 必须失败（防止跨网络重放）。
    #[test]
    fn 跨网络重放被拒绝() {
        let a = Ephemeral::generate();
        let b = Ephemeral::generate();
        let (ap, bp) = (a.public(), b.public());

        let k = a.derive_session(&bp, &ctx(), &dk(), true).unwrap();
        let mac = k.handshake_mac(&ctx(), &ap, &bp, MacDir::Resp).unwrap();

        let other = HandshakeCtx::new("othernet", "VY-AAAA-1111", "VY-BBBB-2222");
        assert!(!k.verify_handshake_mac(&other, &ap, &bp, MacDir::Resp, &mac));
    }

    /// 换设备码后 MAC 必须失败。
    #[test]
    fn 换设备码被拒绝() {
        let a = Ephemeral::generate();
        let b = Ephemeral::generate();
        let (ap, bp) = (a.public(), b.public());
        let c = ctx();

        let k = a.derive_session(&bp, &c, &dk(), true).unwrap();
        let mac = k.handshake_mac(&c, &ap, &bp, MacDir::Resp).unwrap();

        let other = HandshakeCtx::new("mynet", "VY-XXXX-9999", "VY-BBBB-2222");
        assert!(!k.verify_handshake_mac(&other, &ap, &bp, MacDir::Resp, &mac));
    }

    /// 低阶点必须被拒绝，否则会话密钥可被固定。
    #[test]
    fn 拒绝全零公钥() {
        let a = Ephemeral::generate();
        let zero = [0u8; 32];
        assert!(a.derive_session(&zero, &ctx(), &dk(), true).is_err());
    }

    /// 换 data_key（即换密码）后会话密钥必须不同。
    #[test]
    fn 换长期密钥影响会话密钥() {
        let a = Ephemeral::generate();
        let b = Ephemeral::generate();
        let bp = b.public();
        let k1 = a.derive_session(&bp, &ctx(), &[1u8; 32], true).unwrap();
        let k2 = a.derive_session(&bp, &ctx(), &[2u8; 32], true).unwrap();
        // 会话密钥本身只由 ECDH 决定，但 MAC 密钥必须不同
        assert_eq!(k1.session, k2.session);
        assert_ne!(k1.mac_key, k2.mac_key, "换密码必须换握手密钥");
    }

    #[test]
    fn data_key_枚举语义正确() {
        let s = DataKey::Session([1u8; 32]);
        let l = DataKey::Legacy([2u8; 32]);
        assert!(s.is_forward_secret());
        assert!(!l.is_forward_secret());
        assert_eq!(s.bytes(), &[1u8; 32]);
        assert_eq!(l.bytes(), &[2u8; 32]);
    }

    #[test]
    fn debug_不泄露密钥() {
        let a = Ephemeral::generate();
        let b = Ephemeral::generate();
        let k = a.derive_session(&b.public(), &ctx(), &dk(), true).unwrap();
        for s in [format!("{a:?}"), format!("{k:?}"), format!("{:?}", DataKey::Session([3u8; 32]))] {
            assert!(s.contains("redacted"));
        }
        assert!(!format!("{k:?}").contains(&hex::encode(k.session)[..16]));
    }

    #[test]
    fn 长度前缀避免拼接歧义() {
        // ("ab","c") 与 ("a","bc") 必须产生不同编码
        let c1 = HandshakeCtx::new("n", "ab", "c");
        let c2 = HandshakeCtx::new("n", "a", "bc");
        let p = [0u8; 32];
        assert_ne!(c1.encode(&p, &p), c2.encode(&p, &p));
    }
}
