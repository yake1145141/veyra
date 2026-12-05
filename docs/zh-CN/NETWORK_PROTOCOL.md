# Veyra 协议说明

本文描述 Veyra 1.0.0 的线协议，供想实现兼容客户端或审计的人参考。

## 1. 分层

```
┌─────────────────────────────────────────┐
│ 控制面（JSON）                            │
│   注册 / 对端列表 / 踢人 / 改名 / 查盐      │
├─────────────────────────────────────────┤
│ 数据面（二进制 RV 帧）                     │
│   ChaCha20-Poly1305 加密的 IP 包          │
├─────────────────────────────────────────┤
│ 传输层                                    │
│   UDP 7777（主）/ TCP 7777（回退）         │
└─────────────────────────────────────────┘
```

控制面与数据面走同一个 UDP 端口。区分方式：报文第一个字节是 `{`（0x7B）
则为控制面 JSON，是 `R`（0x52）则为数据面帧。

## 2. 控制面消息

所有消息是 UTF-8 JSON，用 `t` 字段区分类型。

### 2.1 查询网络参数（客户端 → 服务端）

```json
{"t": "netinfo", "net": "my-team"}
```

### 2.2 网络参数回复（服务端 → 客户端）

```json
{"t": "netinfo_ok", "net": "my-team", "exists": true,
 "salt": "a1b2c3...", "proto": 2}
```

* `exists`：网络是否已存在。`false` 表示这是首次创建。
* `salt`：16 字节盐的 hex（32 字符）。客户端用它做 Argon2id 派生。
* `proto`：服务端支持的协议版本。

**为什么需要这一步**：Argon2id 需要一个盐，而盐必须由服务端保存才能让
不同客户端派生出相同的密钥。盐是公开值，不构成秘密。

### 2.3 注册（客户端 → 服务端）

```json
{
  "t": "reg",
  "proto": 2,
  "device": "VY-ABCD-EFGH",
  "name": "我的笔记本",
  "net": "my-team",
  "auth": {
    "pubkey": "3f2a...（64 hex = 32 字节）",
    "ts": 1735000000,
    "nonce": "9c8b...（32 hex = 16 字节）",
    "proof": "7d1e...（64 hex = 32 字节）",
    "sig": "a4f0...（128 hex = 64 字节）"
  },
  "mode": "l3",
  "tcp_port": 7779,
  "create": true,
  "locals": ["192.168.1.5:7778"],
  "verify_key": "（仅创建网络时提交，64 hex）",
  "salt": "（仅创建网络时提交，32 hex）"
}
```

字段说明：

| 字段 | 说明 |
|------|------|
| `proto` | 客户端协议版本，服务端据此判断是否需要升级 |
| `device` | 设备码，必须等于 `device_code_from_public(pubkey)` |
| `auth.pubkey` | Ed25519 公钥 |
| `auth.ts` | Unix 时间戳（秒），服务端校验 ±120 秒 |
| `auth.nonce` | 一次性随机数，服务端缓存并拒绝重复 |
| `auth.proof` | 口令证明（HMAC-SHA256） |
| `auth.sig` | 对挑战消息的 Ed25519 签名 |
| `create` | 网络不存在时是否创建 |
| `locals` | 本机其他网卡地址，用于同 NAT 直连 |
| `verify_key` | **仅在创建网络时**提交；之后服务端已有 |

### 2.4 签名内容

签名覆盖一条**长度前缀编码**的消息，防止字段拼接歧义：

```
message = u16(IDENTITY_VERSION)
        || lp(network)
        || lp(device_code)
        || bytes32(public_key)
        || u64(timestamp)
        || bytes16(nonce)
```

`lp(x)` 表示 `u16(长度) || bytes`；`bytes32(x)` / `bytes16(x)` 表示定长原始字节。

**长度前缀很关键**：如果直接拼接字符串，`net="ab"` + `device="cd"` 与
`net="a"` + `device="bcd"` 会产生相同的字节序列，攻击者可以构造混淆。
长度前缀消除了这种歧义。

实现：`core/src/identity.rs` 的 `JoinChallenge::signing_message()`。

### 2.5 口令证明

```
proof = HMAC-SHA256(verify_key,
                    "veyra/v1/password-proof"
                    || lp(network) || lp(device_code)
                    || u64(timestamp) || bytes16(nonce))
```

用 `verify_key` 而不是密码本身，所以**服务端不需要知道密码**就能验证
客户端确实知道密码。

实现：`core/src/auth.rs` 的 `password_proof_with_key()`。

### 2.6 注册回复（服务端 → 客户端）

```json
{
  "t": "peers",
  "peers": [
    {"id": 1, "device": "VY-ABCD-EFGH", "name": "笔记本",
     "vip": "100.64.0.2", "addr": "1.2.3.4:7778",
     "tcp": "", "mode": "l3", "owner": true, "locals": []}
  ],
  "your_id": 1,
  "your_vip": "100.64.0.2",
  "owner": true,
  "net": "my-team",
  "err": null,
  "err_code": null,
  "banned": [],
  "salt": "a1b2c3..."
}
```

失败时：

```json
{"t": "peers", "peers": [], "err": "网络密码错误", "err_code": "bad_password"}
```

`err_code` 是稳定标识，客户端不应依赖 `err` 的中文文案。

### 2.7 错误码

| `err_code` | 含义 | 客户端应如何处理 |
|-----------|------|----------------|
| `bad_password` | 密码错误 | `FixCredentials`：提示用户改密码 |
| `device_mismatch` | 设备码与公钥不匹配 | `Fatal`：身份异常，需排查 |
| `device_revoked` | 设备被吊销 | `Fatal`：需房主重新授权 |
| `device_banned` | 设备被拉黑 | `Fatal`：需房主解封 |
| `network_not_found` | 网络不存在 | `Fatal`：检查网络名 |
| `capacity` | 服务端容量满 | `Retry`：退避重试 |
| `rate_limited` | 注册过于频繁 | `Retry`：退避重试 |
| `clock_skew` | 时间戳超窗 | `FixCredentials`：**校对系统时钟** |
| `replay` | 重放的 nonce | `Fatal`：不应发生，说明有 bug 或攻击 |
| `bad_signature` | 签名校验失败 | `Fatal` |
| `malformed` | 报文格式错误 | `Fatal` |
| `upgrade_required` | 客户端版本过旧 | `Fatal`：提示升级 |
| `server_outdated` | 服务端版本过旧 | `Fatal`：提示联系管理员 |

**`clock_skew` 为什么不是 `Retry`**：时钟偏差不会因为重试而消失。如果归类
为可重试，客户端会每 2 秒重试一次、永远失败，表现为「一直在连接中」。

### 2.8 其他控制消息

```json
{"t": "kick",   "device": "VY-XXXX-XXXX"}   // 房主踢人（同时吊销）
{"t": "unban",  "device": "VY-XXXX-XXXX"}   // 房主解封（同时解除吊销）
{"t": "rename", "name": "新名字"}            // 改自己的显示名
{"t": "repl",   "peers": [...]}             // 对端信息增量更新
```

### 2.9 服务端身份挑战（防中间人）

未注册状态也可发送——客户端需要先确认「对面是不是我要连的那台服务器」，
再决定是否把网络名与设备码交出去。

```json
// 客户端 → 服务端
{"t": "srv_chal", "nonce": "<32 字节 hex>"}

// 服务端 → 客户端
{
  "t": "srv_chal_ok",
  "public":    "<Ed25519 公钥 hex, 32 字节>",
  "signature": "<hex, 64 字节>",
  "name":      "服务端名称",
  "fs_version": 1
}
```

签名内容：`version(2) || len(name)(4) || name || nonce(32)`。

客户端处理顺序**必须**是「先验签，再比指纹」：

1. 公钥必须是合法且非弱的曲线点（拒绝小阶点/全零）。
2. 用公钥验证签名。
3. 比对 `SHA256(公钥)` 前 16 字节的指纹是否与本地固定的一致。

顺序反了的话，攻击者可以随便编一个公钥，让错误信息误导用户以为是
「服务器换了」。指纹不一致返回 `server_mismatch`，归类为 **Fatal**（不重试）。

首次连接（TOFU）接受并保存指纹；之后每次连接都比对。

### 2.10 前向保密握手（服务端只转发，看不到内容）

```
A ──fs_init{eph_a}──────────────────────────► 服务端 ──► B
A ◄───────────fs_resp{eph_b, mac_resp}────── 服务端 ◄── B
A ──fs_confirm{mac_confirm}─────────────────► 服务端 ──► B
```

```json
{"t":"fs_init",    "from":"", "to":"VY-BBBB-2222", "eph":"<32 字节 hex>"}
{"t":"fs_resp",    "from":"", "to":"VY-AAAA-1111", "eph":"<32 字节 hex>", "mac":"<32 字节 hex>"}
{"t":"fs_confirm", "from":"", "to":"VY-BBBB-2222", "mac":"<32 字节 hex>"}
```

`from` 由服务端改写为**服务端认定的发送者设备码**（防止伪造来源），
客户端填什么都无效。

密钥派生：

```
session = HKDF-SHA256(
    ikm  = X25519(eph_priv, peer_eph_pub),
    salt = initiator_pub || responder_pub,
    info = "veyra/fwd/v1/session/" || 网络名
)
mac_key = HKDF-SHA256(data_key, info="veyra/fwd/v1/handshake-mac")
```

MAC 计算（`ctx` = `version || len(net) || net || len(dev_a) || dev_a || len(dev_b) || dev_b`）：

```
mac_resp    = HMAC(mac_key, 0x01 || ctx || initiator_pub || responder_pub)
mac_confirm = HMAC(mac_key, 0x02 || ctx || initiator_pub || responder_pub)
```

**方向标签 (0x01/0x02) 是必须的**：否则两个方向算出的 MAC 相同，
反向确认就退化成了重复校验，起不到「证明对方也持有口令」的作用。

双方公钥顺序固定为 `(initiator, responder)`，由方向标签区分，因此调用方
不需要自己记得交换顺序。

安全性质：

* 服务端没有 `data_key`，**无法伪造或篡改**握手（MAC 校验会失败）。
* X25519 共享秘密为全零时（低阶点攻击）直接拒绝。
* 每次会话的 `eph` 都是新的随机密钥，因此会话密钥每次都不同。
* 握手报文经服务端转发，因此双方在 NAT 后也能完成。

## 3. 数据面帧

### 3.1 帧格式

```
偏移  长度  内容
 0     2   魔数 "RV" (0x52 0x56)
 2     1   版本 (当前 1)
 3     1   类型 KIND_*
 4     4   源 peer id（大端）
 8     12  随机 nonce
20     n   密文（明文长度 = n - 16）
n-16  16   Poly1305 认证标签
```

头部共 20 字节，标签 16 字节。明文最大 `MAX_FRAME - 36`。

### 3.2 类型

| 值 | 名称 | 说明 |
|----|------|------|
| 1 | `KIND_DATA` | L2 以太网帧 |
| 2 | `KIND_HELLO` | 保留（当前未使用） |
| 3 | `KIND_PUNCH` | 打洞探测（保留常量，当前由 `KIND_PING` 承担探测） |
| 4 | `KIND_ECHO` | 回显（保留，当前未使用） |
| 5 | `KIND_DATA_L3` | L3 IP 包 |
| 6 | `KIND_PING` | 延迟测量 / 直连探测 |
| 7 | `KIND_PONG` | 延迟测量回复 |

### 3.3 加密

```
nonce   = 帧里的 12 字节随机值
AAD     = kind || src_id(4 字节大端)
key     = data_key（由 Argon2id + HKDF 派生，服务端没有）
密文     = ChaCha20-Poly1305(key, nonce, plaintext, AAD)
```

**AAD 绑定 `kind` 与 `src_id`**，防止攻击者把帧类型改掉（例如把 `PUNCH`
改成 `DATA`）或伪造来源。

### 3.4 中继帧

经服务端转发时，密文前加 6 字节路由头：

```
偏移  长度  内容
 0     2   魔数 "RR"
 2     4   目标 peer id（大端）
 6     ... 原样转发后面的 RV 帧
```

服务端只读路由头（前 6 字节），后面全是密文。**服务端无法解密。**

## 4. TCP 回退

UDP 被完全封锁时使用。分帧方式：

```
偏移  长度  内容
 0     4   负载长度（大端 u32）
 4     n   负载（控制面 JSON 或 RV 帧）
```

服务端限制 `n <= 65536`，超过则断开连接。

## 5. 协议版本

| 版本 | 变化 |
|------|------|
| 1 | 0.7.x：无盐、单轮 SHA256、设备码为随机字符串、无签名 |
| 2 | 1.0.0：Argon2id + 盐、Ed25519 设备身份、签名注册、一次性 nonce |

版本不匹配的处理见 2.7 的 `upgrade_required` / `server_outdated`。

## 6. 实现参考

| 内容 | 文件 |
|------|------|
| 密钥派生 | `core/src/kdf.rs` |
| 设备身份与签名 | `core/src/identity.rs` |
| 注册请求构造/校验 | `core/src/auth.rs` |
| 错误类型与恢复策略 | `core/src/error.rs` |
| 帧编解码 | `src/wire.rs` |
| 控制面消息定义 | `src/msgs.rs` |
| 端到端测试 | `core/tests/protocol_e2e.rs` |

想实现兼容客户端时，建议直接依赖 `veyra-core` crate，而不是重新实现
密码学部分——重新实现是引入互操作性 bug 和漏洞的最快途径。
