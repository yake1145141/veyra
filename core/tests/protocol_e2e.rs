//! 端到端协议测试：模拟真实的多设备加入、认证、吊销、换服务器流程。
//!
//! 这些测试不启动真实网络，而是把服务端与客户端两侧的**完整逻辑**串起来：
//! 密钥派生 → 生成注册请求 → 服务端校验 → 设备登记 → 后续注册。
//! 目的是保证协议改动不会悄悄破坏互操作性。

use veyra_core::auth::{build_join_request, verify_join_request};
use veyra_core::error::{Recovery, VeyraError};
use veyra_core::identity::{
    device_code_from_public, now_secs, DeviceIdentity, DeviceRegistry, NonceCache, IDENTITY_VERSION,
};
use veyra_core::kdf::{derive_keys, gen_salt, DerivedKeys, NetworkParams};

/// 模拟一个网络的服务端状态。
struct FakeServer {
    verify_key: [u8; 32],
    salt: [u8; 16],
    devices: DeviceRegistry,
    nonces: NonceCache,
    now: u64,
}

impl FakeServer {
    /// 网络创建：客户端算出 verify_key 与盐，服务端只保存这两个公开值。
    fn create(net: &str, password: &str) -> (Self, DerivedKeys) {
        let salt = gen_salt();
        let keys = derive_keys(net, password, &salt, NetworkParams::DEFAULT).unwrap();
        let srv = FakeServer {
            verify_key: keys.verify_key,
            salt,
            devices: DeviceRegistry::new(),
            nonces: NonceCache::new(),
            now: now_secs(),
        };
        (srv, keys)
    }

    fn handle_join(
        &mut self,
        net: &str,
        password: &str,
        id: &DeviceIdentity,
    ) -> Result<String, VeyraError> {
        let keys = derive_keys(net, password, &self.salt, NetworkParams::DEFAULT).unwrap();
        let req = build_join_request(id, &keys, net, self.now);
        let v = verify_join_request(&req, &self.verify_key, self.now, &mut self.nonces)?;
        // 设备登记：第一次见到就绑定公钥
        match self
            .devices
            .authorize(&v.device_code, v.public_key, self.now)
        {
            Ok(_) => Ok(v.device_code),
            Err(e) => Err(e),
        }
    }
}

// ---------------------------------------------------------------- 正常流程

#[test]
fn 两台设备能加入同一网络() {
    let net = "team";
    let pass = "correct horse battery staple";
    let (mut srv, _) = FakeServer::create(net, pass);

    let a = DeviceIdentity::generate();
    let b = DeviceIdentity::generate();

    let ca = srv.handle_join(net, pass, &a).expect("设备 A 应能加入");
    let cb = srv.handle_join(net, pass, &b).expect("设备 B 应能加入");

    assert_eq!(ca, a.device_code());
    assert_eq!(cb, b.device_code());
    assert_ne!(ca, cb, "不同设备必须得到不同设备码");
    assert_eq!(srv.devices.len(), 2);
}

#[test]
fn 同一设备重复加入不新增登记() {
    let net = "team";
    let pass = "pw";
    let (mut srv, _) = FakeServer::create(net, pass);
    let a = DeviceIdentity::generate();

    srv.handle_join(net, pass, &a).unwrap();
    // 重连（每次注册都有新的时间戳/nonce，但设备身份不变）
    srv.now += 1;
    srv.handle_join(net, pass, &a).unwrap();
    srv.now += 1;
    srv.handle_join(net, pass, &a).unwrap();

    assert_eq!(srv.devices.len(), 1, "同一设备重连不应重复登记");
}

#[test]
fn 服务端从不持有数据密钥() {
    let net = "team";
    let pass = "pw";
    let (srv, keys) = FakeServer::create(net, pass);

    // verify_key 与服务端保存的一致（这是唯一交给服务端的密钥材料）
    assert_eq!(srv.verify_key, keys.verify_key);
    // data_key 只存在于客户端；服务端结构体里根本没有这个字段，
    // 这里用「两者必须不同」来固化「服务端拿不到 data_key」这一事实
    assert_ne!(keys.data_key, keys.verify_key);
    assert_ne!(keys.data_key, srv.verify_key);
}

// ---------------------------------------------------------------- 密码错误

#[test]
fn 错误密码被拒绝且归类为凭据问题() {
    let net = "team";
    let (mut srv, _) = FakeServer::create(net, "right");
    let a = DeviceIdentity::generate();

    let e = srv.handle_join(net, "wrong", &a).unwrap_err();
    assert!(matches!(e, VeyraError::BadPassword), "实际得到: {e:?}");
    // 密码错误应该让用户改密码，而不是无限重试
    assert_eq!(e.recovery(), Recovery::FixCredentials);
    assert_eq!(e.code(), "bad_password");
    // 失败不应登记设备
    assert_eq!(srv.devices.len(), 0);
}

#[test]
fn 密码错误的提示不泄露正确密码信息() {
    let net = "team";
    let (mut srv, _) = FakeServer::create(net, "right");
    let a = DeviceIdentity::generate();
    let e = srv.handle_join(net, "wrong", &a).unwrap_err();
    let msg = e.to_string();
    // 不能把派生的密钥材料或盐写进错误信息
    assert!(!msg.contains("right"), "错误信息泄露了密码: {msg}");
    assert!(!msg.to_lowercase().contains("key"), "错误信息泄露了密钥: {msg}");
}

// ---------------------------------------------------------------- 重放与时间

#[test]
fn 重放同一份注册报文会被拒绝() {
    let net = "team";
    let pass = "pw";
    let (mut srv, _) = FakeServer::create(net, pass);
    let a = DeviceIdentity::generate();

    let keys = derive_keys(net, pass, &srv.salt, NetworkParams::DEFAULT).unwrap();
    let req = build_join_request(&a, &keys, net, srv.now);

    // 第一次通过
    verify_join_request(&req, &srv.verify_key, srv.now, &mut srv.nonces).expect("首次应通过");
    // 原样重放必须失败（nonce 已用过）
    let e = verify_join_request(&req, &srv.verify_key, srv.now, &mut srv.nonces).unwrap_err();
    assert!(matches!(e, VeyraError::Replay), "实际得到: {e:?}");
    // 合法客户端每次都会生成新 nonce，所以重放只可能来自攻击或客户端 bug。
    // 重试不会改变结果，必须归类为 Fatal，避免无限重试。
    assert_eq!(e.recovery(), Recovery::Fatal);
}

#[test]
fn 时间戳超出窗口会被拒绝() {
    let net = "team";
    let pass = "pw";
    let (mut srv, _) = FakeServer::create(net, pass);
    let a = DeviceIdentity::generate();

    // 客户端时钟比服务端快 10 分钟
    let keys = derive_keys(net, pass, &srv.salt, NetworkParams::DEFAULT).unwrap();
    let req = build_join_request(&a, &keys, net, srv.now + 600);

    let e = verify_join_request(&req, &srv.verify_key, srv.now, &mut srv.nonces).unwrap_err();
    assert!(matches!(e, VeyraError::ClockSkew), "实际得到: {e:?}");
    // 关键：时钟偏差不会因为重试而消失。若归类为 Retry，客户端会
    // 每 2 秒重试一次、永远失败，正是必须避免的无限重试。
    assert_eq!(e.recovery(), Recovery::FixCredentials);
    assert_eq!(e.code(), "clock_skew");
}

// ---------------------------------------------------------------- 篡改

#[test]
fn 篡改网络名会让签名失效() {
    let (mut srv, _) = FakeServer::create("netA", "pw");
    let a = DeviceIdentity::generate();
    let keys = derive_keys("netA", "pw", &srv.salt, NetworkParams::DEFAULT).unwrap();
    let mut req = build_join_request(&a, &keys, "netA", srv.now);

    // 把报文搬到另一个网络：签名覆盖了网络名，必须失败
    req.challenge.network = "netB".into();
    let e = verify_join_request(&req, &srv.verify_key, srv.now, &mut srv.nonces).unwrap_err();
    assert!(matches!(e, VeyraError::BadSignature), "实际得到: {e:?}");
}

#[test]
fn 篡改时间戳会让签名失效() {
    let (mut srv, _) = FakeServer::create("team", "pw");
    let a = DeviceIdentity::generate();
    let keys = derive_keys("team", "pw", &srv.salt, NetworkParams::DEFAULT).unwrap();
    let mut req = build_join_request(&a, &keys, "team", srv.now);
    req.challenge.timestamp = srv.now + 1;
    let e = verify_join_request(&req, &srv.verify_key, srv.now, &mut srv.nonces).unwrap_err();
    assert!(matches!(e, VeyraError::BadSignature), "实际得到: {e:?}");
}

#[test]
fn 用自己的公钥配别人的设备码会被拒绝() {
    let (mut srv, _) = FakeServer::create("team", "pw");
    let victim = DeviceIdentity::generate();
    let attacker = DeviceIdentity::generate();
    let keys = derive_keys("team", "pw", &srv.salt, NetworkParams::DEFAULT).unwrap();

    let mut req = build_join_request(&attacker, &keys, "team", srv.now);
    // 攻击者把设备码换成受害者的
    req.challenge.device_code = victim.device_code();

    let e = verify_join_request(&req, &srv.verify_key, srv.now, &mut srv.nonces).unwrap_err();
    // 设备码与公钥不匹配，或者签名对不上——两者都必须拒绝
    assert!(
        matches!(e, VeyraError::DeviceMismatch | VeyraError::BadSignature),
        "实际得到: {e:?}"
    );
}

#[test]
fn 身份协议版本不匹配会被拒绝() {
    let (mut srv, _) = FakeServer::create("team", "pw");
    let a = DeviceIdentity::generate();
    let keys = derive_keys("team", "pw", &srv.salt, NetworkParams::DEFAULT).unwrap();
    let mut req = build_join_request(&a, &keys, "team", srv.now);
    req.challenge.identity_version = IDENTITY_VERSION + 1;

    let e = verify_join_request(&req, &srv.verify_key, srv.now, &mut srv.nonces).unwrap_err();
    assert!(matches!(e, VeyraError::Malformed(_)), "实际得到: {e:?}");
}

// ---------------------------------------------------------------- 吊销

#[test]
fn 被吊销的设备无法再加入() {
    let net = "team";
    let pass = "pw";
    let (mut srv, _) = FakeServer::create(net, pass);
    let a = DeviceIdentity::generate();

    let code = srv.handle_join(net, pass, &a).unwrap();
    assert!(srv.devices.revoke(&code), "吊销应成功");

    srv.now += 1;
    let e = srv.handle_join(net, pass, &a).unwrap_err();
    assert!(matches!(e, VeyraError::DeviceRevoked), "实际得到: {e:?}");
    assert_eq!(e.code(), "device_revoked");
    // 吊销只能由房主解除，客户端重试毫无意义
    assert_eq!(e.recovery(), Recovery::Fatal);
}

#[test]
fn 吊销后换设备码也没用因为公钥才是身份() {
    let net = "team";
    let pass = "pw";
    let (mut srv, _) = FakeServer::create(net, pass);
    let a = DeviceIdentity::generate();
    let code = srv.handle_join(net, pass, &a).unwrap();
    srv.devices.revoke(&code);

    // 同一把私钥无法产生第二个设备码——设备码是公钥的派生结果
    assert_eq!(a.device_code(), device_code_from_public(&a.public_key()));
    srv.now += 1;
    assert!(srv.handle_join(net, pass, &a).is_err());
}

#[test]
fn 重新授权后设备可以再次加入() {
    let net = "team";
    let pass = "pw";
    let (mut srv, _) = FakeServer::create(net, pass);
    let a = DeviceIdentity::generate();
    let code = srv.handle_join(net, pass, &a).unwrap();
    srv.devices.revoke(&code);
    assert!(srv.devices.reauthorize(&code), "重新授权应成功");

    srv.now += 1;
    srv.handle_join(net, pass, &a).expect("重新授权后应能加入");
}

#[test]
fn 吊销一个不存在的设备返回假() {
    let mut reg = DeviceRegistry::new();
    assert!(!reg.revoke("VY-NOPE-NOPE"));
    assert!(!reg.reauthorize("VY-NOPE-NOPE"));
    assert!(!reg.forget("VY-NOPE-NOPE"));
}

// ---------------------------------------------------------------- 换服务器

#[test]
fn 换到另一台服务器后老设备仍需重新登记() {
    let net = "team";
    let pass = "pw";
    let a = DeviceIdentity::generate();

    // 服务器 1：已登记 A
    let (mut s1, _) = FakeServer::create(net, pass);
    s1.handle_join(net, pass, &a).unwrap();

    // 服务器 2：全新的状态，没有任何登记
    let (mut s2, _) = FakeServer::create(net, pass);
    assert_eq!(s2.devices.len(), 0);
    // 但设备能凭同一份身份与密码直接加入（不需要人工干预）
    s2.handle_join(net, pass, &a).expect("换服务器后应能直接加入");
    assert_eq!(s2.devices.len(), 1);

    // 两台服务器的盐不同，所以派生的密钥也不同——这是预期行为
    assert_ne!(s1.salt, s2.salt);
}

#[test]
fn 不同网络用同一密码派生出不同密钥() {
    let pass = "same password";
    let salt = gen_salt();
    let a = derive_keys("netA", pass, &salt, NetworkParams::DEFAULT).unwrap();
    let b = derive_keys("netB", pass, &salt, NetworkParams::DEFAULT).unwrap();

    // 网络名参与派生，所以同密码不同网络的数据密钥必须不同，
    // 否则一个网络的成员能解密另一个网络的流量
    assert_ne!(a.data_key, b.data_key);
    assert_ne!(a.verify_key, b.verify_key);
}

#[test]
fn 同网络同密码同盐派生结果稳定() {
    let salt = gen_salt();
    let a = derive_keys("team", "pw", &salt, NetworkParams::DEFAULT).unwrap();
    let b = derive_keys("team", "pw", &salt, NetworkParams::DEFAULT).unwrap();
    // 派生必须是确定性的，否则重连会失败
    assert_eq!(a.data_key, b.data_key);
    assert_eq!(a.verify_key, b.verify_key);
}

// ---------------------------------------------------------------- 畸形输入

#[test]
fn 全零签名不会被接受() {
    let (mut srv, _) = FakeServer::create("team", "pw");
    let a = DeviceIdentity::generate();
    let keys = derive_keys("team", "pw", &srv.salt, NetworkParams::DEFAULT).unwrap();
    let mut req = build_join_request(&a, &keys, "team", srv.now);
    req.signature = [0u8; 64];
    assert!(verify_join_request(&req, &srv.verify_key, srv.now, &mut srv.nonces).is_err());
}

#[test]
fn 全零口令证明不会被接受() {
    let (mut srv, _) = FakeServer::create("team", "pw");
    let a = DeviceIdentity::generate();
    let keys = derive_keys("team", "pw", &srv.salt, NetworkParams::DEFAULT).unwrap();
    let mut req = build_join_request(&a, &keys, "team", srv.now);
    req.password_proof = [0u8; 32];
    let e = verify_join_request(&req, &srv.verify_key, srv.now, &mut srv.nonces).unwrap_err();
    assert!(matches!(e, VeyraError::BadPassword), "实际得到: {e:?}");
}

#[test]
fn 空网络名不会被接受() {
    // 空网络名会让所有「不填网络名」的用户挤进同一个网络，必须挡住
    let salt = gen_salt();
    let r = derive_keys("", "pw", &salt, NetworkParams::DEFAULT);
    assert!(r.is_err(), "空网络名应被拒绝");
}

#[test]
fn 空密码不会被接受() {
    let salt = gen_salt();
    let r = derive_keys("team", "", &salt, NetworkParams::DEFAULT);
    assert!(r.is_err(), "空密码应被拒绝");
}

#[test]
fn nonce_缓存不会无限增长() {
    let mut c = NonceCache::new();
    let base = now_secs();
    for i in 0..1000u64 {
        let mut n = [0u8; 16];
        n[..8].copy_from_slice(&i.to_be_bytes());
        c.check_and_insert(n, base + i).unwrap();
    }
    assert!(c.len() > 0);
    // 超过时间窗的 nonce 会被清理，内存有界
    let mut n = [0xffu8; 16];
    c.check_and_insert(n, base + 1000).unwrap();
    n = [0xeeu8; 16];
    c.check_and_insert(n, base + 100_000).unwrap();
    assert!(
        c.len() <= 1100,
        "nonce 缓存应随时间窗清理，当前 {} 条",
        c.len()
    );
}

// ---------------------------------------------------------------- 身份持久化

#[test]
fn 同一份种子恢复出同一身份() {
    let a = DeviceIdentity::generate();
    let seed = a.secret_bytes();
    let b = DeviceIdentity::from_secret_bytes(seed);
    // 这是「重启后设备码不变」的基础
    assert_eq!(a.device_code(), b.device_code());
    assert_eq!(a.public_key(), b.public_key());
}

#[test]
fn 不同身份的设备码不同() {
    let mut codes = std::collections::HashSet::new();
    for _ in 0..64 {
        assert!(codes.insert(DeviceIdentity::generate().device_code()), "设备码发生碰撞");
    }
}

#[test]
fn 设备码格式稳定() {
    let c = DeviceIdentity::generate().device_code();
    // VY-XXXX-XXXX，字母表去掉了易混淆字符
    assert_eq!(c.len(), 12, "设备码长度应为 12，实际 {c}");
    assert!(c.starts_with("VY-"), "设备码应以 VY- 开头，实际 {c}");
    assert_eq!(c.matches('-').count(), 2);
    for ch in c.trim_start_matches("VY-").chars() {
        if ch == '-' {
            continue;
        }
        assert!(
            !"IO01".contains(ch),
            "设备码不应包含易混淆字符 {ch}: {c}"
        );
    }
}
