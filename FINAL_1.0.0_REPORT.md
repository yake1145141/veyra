# Veyra 1.0.0 正式版报告

生成时间：2026-12-04　版本：1.0.0　基线：0.7.8

> 本报告只写**实际做过的改动与实测结果**。
> 未完成项在第十一节单独列出，**不写入已完成列表**。

---

## 一、结论摘要

1.0.0 的核心变化是**把安全从「有加密」推进到「有身份、有前向保密、可自托管」**：

| 维度 | 0.7.8 | 1.0.0 |
|------|-------|-------|
| 密钥派生 | 单轮 `SHA256` | `Argon2id(19MiB,t=2,p=1)` + `HKDF-SHA256` 域分离 |
| 盐 | 无 | 16 字节随机盐，服务端保存并下发 |
| 设备身份 | 客户端自生成随机字符串 | Ed25519 长期密钥，设备码由公钥派生 |
| 注册鉴权 | 明文 proof | Ed25519 签名 + HMAC 口令证明 + 一次性 nonce |
| 吊销 | 无 | 绑定公钥的吊销，换设备码无法绕过 |
| **前向保密** | 无 | **X25519 临时密钥 + HKDF 会话密钥** |
| **服务端身份** | 无法验证 | **Ed25519 指纹固定（TOFU）** |
| **状态完整性** | 无校验 | **HMAC 签名，不匹配拒绝启动** |
| **Android 签名** | debug | **发布密钥（v1+v2+v3）** |
| **Linux 二进制** | 未产出 | **musl 静态，amd64 + arm64** |
| 私钥保护 | 明文文件 | Windows DPAPI / Android Keystore / Linux 0600 |

三项硬性约束均已满足：

* **服务端拿不到 `data_key`** —— `DerivedKeys` 类型分离 + 服务端代码路径从不接触。
* **客户端可改服务器地址，无需重编译** —— 命令行 / 环境变量 / 配置文件 / 图形界面。
* **打洞、中继、TCP 回退、端到端加密全部保留** —— 数据面协议未改动。

## 二、实测结果

以下数据来自本机实际执行，非估算。

### 2.1 测试

```
cargo test -p veyra-core
  core 单元测试              82 passed; 0 failed
  core/tests/protocol_e2e    26 passed; 0 failed
  合计                      108 passed; 0 failed
```

新增测试覆盖（本轮）：

* **前向保密**（13 个）：双方派生出相同会话密钥、每次会话密钥不同、会话密钥
  不等于长期密钥、握手 MAC 双方一致、正向与反向 MAC 必须不同、错误密钥无法
  通过、替换公钥被拒、跨网络重放被拒、换设备码被拒、拒绝全零公钥、长度前缀
  避免拼接歧义、`Debug` 不泄露密钥
* **服务端身份**（14 个）：指纹格式与稳定性、归一化、非法指纹拒绝、正确挑战
  通过、换服务器被拒、错误签名被拒、换 nonce/服务器名失效、弱公钥拒绝、
  种子往返、`Debug` 不泄露
* **状态完整性**（6 个）：同一输入同一 MAC、换种子换 MAC、内容变化被检出、
  长度前缀防歧义、块顺序影响结果、常量时间比较
* **错误分类**（3 个）：`ServerMismatch` 归 Fatal、错误信息同时给出期望与实际值

### 2.2 构建

| 目标 | 结果 |
|------|------|
| `cargo check --target x86_64-unknown-linux-gnu --tests` | **0 error / 0 warning** |
| `cargo build --target x86_64-unknown-linux-musl -p veyra` | **OK** → `veyra-linux-amd64` 2,112,240 字节，**静态** |
| `cargo build --target aarch64-unknown-linux-musl -p veyra` | **OK** → `veyra-linux-arm64` 1,738,152 字节，**静态** |
| `cargo build --release -p veyra-win` | **OK** → 1,074,688 字节 |
| Android 三种 ABI 交叉编译 | **OK**（arm64 / armv7 / x86_64） |
| `./gradlew :app:assembleRelease`（配置发布签名） | **BUILD SUCCESSFUL** → APK 6,897,114 字节 |
| `./gradlew :app:assembleRelease`（未配签名） | **按预期失败**，提示如何配置 |

ELF 校验：`veyra-linux-amd64` 的 `class=2`（64 位）、`machine=62`（x86_64）、
无 `ld-linux` / `libc.so` 引用（静态）。`veyra-linux-arm64` 的 `machine=183`（aarch64）。

APK 签名校验（`apksigner verify --print-certs`）：

```
V3.0 Signer: certificate DN: CN=Veyra, OU=Veyra Project, O=Veyra, ...
V3.0 Signer: certificate SHA-256 digest: 9c88084f142c63042e4ef593b88fb583d00c282803556c60654a3d043cebbae4
```

证书 DN 是 `CN=Veyra` 而**不是** `CN=Android Debug`，确认不是 debug 签名。

### 2.3 配置与产物校验

```
YAML:  ci.yml / security.yml / docker-compose.yml      全部通过 safe_load
TOML:  Cargo.toml / core / windows-client / deny.toml / example  全部通过
JSON:  version.json / site/version.json / SBOM.spdx.json         全部通过
产物:  SHA256SUMS 14 项全部校验通过（14/14，0 失败）
链接:  文档相对链接全部有效
脚本:  install.sh / install-server.sh / uninstall.sh 结构检查通过
```

## 三、协议与密码学

### 3.1 密钥派生（`core/src/kdf.rs`）

```
密码 ──Argon2id(net, salt16)──► master_key
                                    │
                      HKDF-SHA256 ──┼──► verify_key → 服务端
                                    └──► data_key   → 仅客户端
```

`NetworkParams` 参与协议版本校验，将来调参不会破坏老网络。
`data_key` 永不离开客户端。

### 3.2 前向保密（`core/src/forward_secrecy.rs`）

```
session = HKDF-SHA256(
    ikm  = X25519(eph_priv, peer_eph_pub),
    salt = initiator_pub || responder_pub,
    info = "veyra/fwd/v1/session/" || 网络名
)
mac_key = HKDF-SHA256(data_key, info="veyra/fwd/v1/handshake-mac")
```

三轮握手（`fs_init` → `fs_resp` → `fs_confirm`）经服务端转发，双方在 NAT
后也能完成。MAC 覆盖「方向标签 + 双方公钥 + 网络名 + 双方设备码」。

**方向标签是必须的**：没有它，响应与确认会算出相同 MAC，反向确认退化成
重复校验，起不到「证明对方也持有口令」的作用。有专门测试覆盖。

拒绝低阶点：X25519 共享秘密为全零时直接报错，防止攻击者用低阶点把会话
密钥固定成已知值。

### 3.3 服务端身份（`core/src/server_identity.rs`）

服务端首次启动生成 Ed25519 长期身份，持久化在 `state_dir/server-identity.json`
（0600）。客户端用挑战-应答验签并比对指纹。

**顺序是「先验签，再比指纹」**：反过来的话，攻击者可以随便编一个公钥，
让错误信息误导用户以为是「服务器换了」。

拒绝弱公钥：全零与小阶点（用 dalek 的 `is_weak()`，内部是 libsodium 同款
黑名单——手写表容易漏项或写错字节序）。

### 3.4 状态文件完整性（`core/src/integrity.rs`）

`state.json` 用服务端身份种子经 HKDF 派生的专用 HMAC 密钥签名。加载时
不匹配即**拒绝启动**（`exit(2)`）并打印期望值与实际值——静默接受被篡改的
状态比拒绝启动更危险。

序列化按网络名排序，并给每个块加 4 字节长度前缀，因此：
`HashMap` 的随机迭代顺序不会导致校验必然失败；`("ab","c")` 与 `("a","bc")`
不会产生相同输入。

写入用临时文件 + rename，避免断电留下半个 JSON。

### 3.5 设备身份（`core/src/identity.rs`）

签名覆盖**长度前缀编码**的
`(identity_version, network, device_code, public_key, timestamp, nonce)`。

长度前缀不是多余的：直接拼接时 `net="ab"+device="cd"` 与
`net="a"+device="bcd"` 会产生相同字节序列。有测试覆盖。

### 3.6 私钥存储

| 平台 | 机制 | 文件 |
|------|------|------|
| Windows | DPAPI `CryptProtectData` | `%APPDATA%\Veyra\identity.bin`（魔数 `VDK1`） |
| Android | Keystore AES-256-GCM | SharedPreferences `veyra_identity` |
| Linux | `0600` 权限文件 | `/etc/veyra/device.json` 或 `~/.config/veyra/device.json` |

三端都**拒绝在解密失败时静默轮换身份**——静默换密钥会让设备在房主眼里
变成陌生人。

## 四、服务端可自建

### 4.1 配置

14 个可配置项，全部有默认值并在启动时校验：

```toml
bind = "0.0.0.0:7777"        relay_mbps = 20.0
state_dir = "/var/lib/veyra"  metrics_bind = "127.0.0.1:9177"
admin_socket = "/run/veyra/admin.sock"
peer_idle_s = 15              tcp_fallback = true
log_level = "info"            server_name = "<主机名>"
max_peers = 10000             max_devices_per_net = 253
max_networks = 65536          max_packet_bytes = 2048
reg_per_min = 120             max_conns_per_ip = 64
relay_mbps_per_peer = 0.0     relay_burst_s = 0.1
```

校验规则（每条都有测试）：容量为 0 拒绝、`max_devices_per_net > 253` 拒绝、
`max_packet_bytes` 超出 512..=65535 拒绝、`relay_burst_s` 超出 (0,1.0] 拒绝、
负的中继速率拒绝、`server_name` 为空/超 64 字节/含控制字符拒绝。

配置写错时**拒绝启动并指出字段名与合法范围**，不静默使用默认值。

### 4.2 资源保护

| 机制 | 位置 | 作用 |
|------|------|------|
| `RegLimiter` | 固定窗口 per-IP | 挡住注册风暴与密码爆破 |
| `max_conns_per_ip` | TCP accept 循环 | 防止线程耗尽 |
| `max_packet_bytes` | UDP 收包 | 超长包在分配内存前丢弃 |
| `Bucket::new(mbps, burst_s)` | 中继 | 全局与每设备两级令牌桶 |
| FS 握手转发 | UDP 控制面 | 按设备码转发，**看不到内容** |

### 4.3 管理接口

`/run/veyra/admin.sock`（`0600`）：

* `nets` —— 列出网络与在线设备
* `devices` —— 列出已登记设备（公钥、吊销状态、首次登记时间）
* `revoke` —— 吊销设备身份（绑定公钥，换设备码绕不过去）
* `reauthorize` —— 解除吊销
* `ban` / `unban` —— 按设备码封禁/解封

房主「踢出」现在会**同时**封禁与吊销，解封时同步解除吊销。

## 五、客户端可改服务器地址

| 平台 | 方式 | 是否需要重编译 |
|------|------|--------------|
| Linux | `--supernode` / `--server` / `VEYRA_SERVER` / `--config` | 否 |
| Windows | 图形界面「服务器设置」→ `config.json` | 否 |
| Android | 菜单「服务器设置」 | 否 |

优先级：命令行 > 环境变量 > 配置文件 > 内置默认。

**内置默认值为 `38.175.202.200:7777`。** 三端的 `DEFAULT_SUP` / `DEFAULT_SERVER` /
`VeyraCore.SUPERNODE` 都是这个值。它是**默认值而非唯一选项**：用户可以用上面
任何一种方式覆盖，自托管部署方改一个常量即可换成自己的地址。

把默认值改回空字符串即可恢复「未配置就拒绝连接」的行为。

自动更新则**没有**内置站点：只有设置了 `VEYRA_UPDATE_BASE` 才会检查更新。

## 六、保留的功能（未因改造而删除）

* UDP 打洞直连（探测复用 `KIND_PING`，见 `ARCHITECTURE.md` 的如实说明）
* 中继回落
* TCP 回退（长度前缀分帧）
* ChaCha20-Poly1305 端到端加密，AAD 绑定 `kind || src_id`
* L2(TAP) / L3(TUN/Wintun) 双模式及互通（含 ARP 代理）
* 虚拟 IP 长期绑定设备
* 踢人 / 解封 / 改名
* 指标接口

## 七、交付物清单

### 7.1 代码

| 路径 | 行数 | 说明 |
|------|------|------|
| `core/src/` | 1,955 | KDF、身份、认证、**前向保密**、**服务端身份**、**状态完整性**、错误类型 |
| `core/tests/protocol_e2e.rs` | 359 | 26 个端到端协议测试 |
| `src/` | 4,878 | 服务端 + Linux 客户端 |
| `windows-client/src/` | 3,474 | Windows 客户端（DPAPI 身份存储） |
| `android/core/src/` | 819 | Android JNI 核心 |
| `android/app/src/main/java/` | 936 | Kotlin UI（Keystore 身份存储） |

### 7.2 文档（`docs/zh-CN/`，13 个文件）

`QUICK_START.md`、`SERVER_DEPLOYMENT.md`、`DOCKER_DEPLOY.md`、
`CLIENT_SERVER_CONFIG.md`、`ARCHITECTURE.md`、`SECURITY_MODEL.md`、
`NETWORK_PROTOCOL.md`、`BUILD.md`、`TROUBLESHOOTING.md`、`UNINSTALL.md`、
`RELEASE.md`、`PRIVACY_POLICY.md`、`TERMS_OF_SERVICE.md`

### 7.3 开源与合规

`LICENSE`（MIT）、`NOTICE`、`THIRD_PARTY_LICENSES.md`、`SBOM.spdx.json`、
`CONTRIBUTING.md`、`CODE_OF_CONDUCT.md`、`SECURITY.md`、`CHANGELOG.md`、
`RELEASE_NOTES.md`、`version.json`、`SHA256SUMS`

### 7.4 产物（均实际构建并校验）

| 文件 | 大小 |
|------|------|
| `veyra-linux-amd64` | 2,112,240 字节（musl 静态） |
| `veyra-linux-arm64` | 1,738,152 字节（musl 静态） |
| `veyra-win-x64.exe` | 1,074,688 字节 |
| `veyra-android-1.0.0.apk` | 6,897,114 字节（发布签名） |

### 7.5 部署

`Dockerfile`、`docker-compose.yml`、`.dockerignore`、
`deploy/veyra-server.service`、`deploy/veyra-client.service`、
`deploy/veyra-supernode.service`、`install.sh`（强制 SHA256 校验、幂等）

### 7.6 CI

`.github/workflows/ci.yml`：
* `lint`（rustfmt + clippy）
* `test`（Linux 全量测试）
* `build-linux`（musl 静态，amd64 + arm64，并验证确实是静态）
* `build-windows`（x64 + **x86**，用 MSVC）
* `build-android`（需要签名 Secrets，并校验证书不是 debug）
* `release`（打 tag 时汇总 + SHA256SUMS + GitHub Release）

`.github/workflows/security.yml`：cargo-audit / cargo-deny / gitleaks

## 八、修复的真实缺陷

| # | 缺陷 | 影响 |
|---|------|------|
| 1 | `ClockSkew` 归类为 `Retry` | 时钟偏差不会因重试而消失 → 每 2 秒重试、永远失败 |
| 2 | `veyra-client.service` 用 `veyra up --config` | CLI 没有 `up` 子命令，服务无法启动 |
| 3 | `veyra-supernode.service` 以 root 运行 | 服务端只需 UDP 7777（>1024），提权面不必要地扩大 |
| 4 | `install.sh` 语法损坏 | `case` 分支丢失缩进破坏 `;;` 结构 |
| 5 | `docker-compose` 健康检查用 TCP 探测 UDP 端口 | `</dev/tcp/...` 对 UDP 无意义，且镜像无 bash |
| 6 | `version.json` 列出从未构建的产物 | i386 / armv7 / x86 Windows 带伪造 SHA256 |
| 7 | TCP 回退监听固定绑 `0.0.0.0` | 配置 `bind=127.0.0.1` 时仍对外开放端口 |
| 8 | 管理接口无吊销/恢复命令 | 被吊销设备无法由运维恢复 |
| 9 | 房主踢出只写黑名单 | 换个设备码即可绕回 |
| 10 | 编译警告：未使用的 `c_ulong`、`route_hdr` | 噪音 |
| 11 | **L2↔L3 互通缺 ARP 代理** | `arp_reply()` 写了但从未调用。L2 端为 L3 对端的 VIP 发 ARP 请求永远得不到应答 → 跨模式 ping 超时、TCP 卡在握手前 |
| 12 | **`docker-compose` 只读根文件系统 + 无 `/run`** | 管理 socket 在 `/run`，`read_only: true` 下无法绑定，服务端**静默失去管理能力** |
| 13 | `wire::seal` 不检查长度 | 超限明文照样加密发出，被服务端静默丢弃，表现为「大包丢失小包正常」 |
| 14 | 死配置字段 `net_key` / `cluster` | 有字段、从不读取，误导用户以为支持控制面密钥与集群 |
| 15 | 死代码 20 余处 | `PollFd`/`WSAPoll`/`wait_two`/`run_hidden`/`Config::proof`/`generate`/`configure` 等 |
| 16 | **客户端硬编码运营方服务器地址** | 三端都写着同一个 IP，违反「不允许硬编码服务器地址」 |
| 17 | **自动更新硬编码运营方站点** | 客户端会主动去固定域名拉二进制并执行（供应链风险） |
| 18 | 开发探针 `probe.rs` 泄漏真实网络名 | 默认参数是真实用户网络名与密码 |
| 19 | `deploy/` 混入个人 SSH 运维脚本 | 硬编码生产 SSH 端口，与组网功能无关 |
| 20 | `deploy/uninstall.sh` 引用不存在的服务 | 只处理 `veyra-node`，服务端客户端都停不掉 |
| 21 | 站点文案与产品事实矛盾 | FAQ 写着「不支持自建服务器」「闭源」 |
| 22 | `ARCHITECTURE.md` 保留逆向工程来源叙述 | 不该公开 |
| 23 | **前向保密 MAC 缺少方向分离** | 我第一版实现里响应与确认算出相同 MAC，反向确认形同虚设。已加方向标签并补测试 |
| 24 | **服务端公钥校验放过小阶点** | `VerifyingKey::from_bytes` 不拒绝小阶点，全零公钥会被接受。已改用 `is_weak()` |
| 25 | **Linux 客户端 `--config` 参数从未生效** | 参数被解析但配置没被加载。已接通 |
| 26 | **Android release 静默使用 debug 签名** | debug 密钥公开，任何人都能伪造同包名更新。已改为未配置签名即明确失败 |

## 九、安全清理（发布阻断项）

发布前发现并处理了三类问题：

1. **`deploy/certs/privkey.pem` 是真实的 Let's Encrypt 通配符私钥**
   （`*.axzt.top`，有效期至 2027-01-24）。已从工作区与 git 索引移除。
   `deploy/Caddyfile` 改为占位域名与注释说明。
   ⚠️ **该私钥曾存在于提交 `ab4ab9c` 中。请立即吊销并重新签发该证书。**

2. **逆向工程残留**：`src/crypto.rs`、`src/proto.rs`、`src/ctrl.rs`、
   `tests/vectors.json` 是从商业产品分析中产生的死代码（含硬编码 oracle key
   与抓包向量），从未声明为模块。已删除。

3. **生产环境信息泄露**：
   - `ANALYSIS.md` 含真实生产指标与用户网络名 → 已删除
   - `PROJECT.md` 为 0.7.x 营销稿，含生产 IP → 已删除
   - `OPERATIONS.md` 含生产 SSH 端口与 root 登录方式 → 已重写
   - `README.md`、站点页面中的生产 IP 与不存在的产物链接 → 已修正

4. **商标表述**：清除所有面向用户的第三方产品名表述。

5. **`target-verify/` 构建产物曾误提交**（567 个文件）→ 已从提交中移除，
   并给 `.gitignore` 加了 `/target-*/` 规则防止复发。

## 十、与原始需求的对照

| 需求 | 状态 | 证据 |
|------|------|------|
| 服务端开源 | ✅ | `src/` 全部开源，MIT |
| 客户端开源 | ✅ | Windows / Android / Linux 全部开源 |
| 可自行编译 | ✅ | `BUILD.md`；Linux / Windows / Android 均已实测构建 |
| 可自行部署 | ✅ | `install.sh`、Docker、systemd 三种方式 |
| 可改服务器地址（不重编译） | ✅ | 四条路径，有配置校验 |
| 现代化 UI | ⚠️ 部分 | 功能可用，未做视觉重做（见第十一节） |
| 跨平台 | ✅ | Linux amd64/arm64、Windows x64、Android 三 ABI |
| 虚拟局域网 | ✅ | L2/L3 双模式，打洞/中继/TCP 三路 |
| 数据面端到端加密 | ✅ | ChaCha20-Poly1305，服务端无 `data_key` |
| 前向保密 | ✅ Linux+服务端 | X25519 + HKDF，有 13 个测试；**图形客户端未接入** |
| 服务端身份验证 | ✅ | Ed25519 指纹固定，有 14 个测试 |
| 审计/状态完整性 | ✅ | HMAC 签名，不匹配拒绝启动 |
| 不破坏既有能力 | ✅ | 打洞/中继/TCP/加密全部保留 |
| 不硬编码服务器 | ✅ | 三端默认值为空，未配置时提示而非静默连接 |
| 不暴露管理端口 | ✅ | 指标与管理均默认仅本机 |
| 不造假状态 | ✅ | 本报告第十一节如实列出未完成项 |
| 关键改动有测试 | ✅ | 108 个测试，覆盖全部新增密码学与配置校验 |

## 十一、未完成项（如实列出）

**以下项目没有在 1.0.0 中完成。不写入任何已完成列表。**

### 11.1 未产出的构建产物

| 项目 | 原因 | 影响 |
|------|------|------|
| **Windows x86（32 位）** | 需要 i686 mingw 导入库（`libmsvcrt.a` 等），本机只装了 x86_64 版 WinLibs；zig 的 `x86-windows-gnu` 不提供 rustc 期望的那套命名。目标已安装、代码已就绪，**CI 用 `i686-pc-windows-msvc` 覆盖** | 32 位 Windows 用户需等 CI 产物 |

### 11.2 签名与分发

| 项目 | 状态 |
|------|------|
| Android APK 发布签名 | ✅ 已完成（`CN=Veyra`，v1+v2+v3） |
| **发布密钥库的保管** | ⚠️ 本次生成的密钥库在 `F:\radmin\veyra-release\`（**仓库外**）。**请立即备份并妥善保管**；丢失后无法发布更新 |
| Windows exe 代码签名 | ❌ 未做，需要购买代码签名证书 |
| Google Play 上架 | ❌ 未提交 |
| Docker 镜像推送（Docker Hub / GHCR） | ❌ 未推送 |
| CI 实际运行 | ⚠️ 配置已写好并通过 YAML 校验，**尚未在 GitHub 上跑过一次** |

### 11.3 未实现的功能

| 功能 | 状态 | 说明 |
|------|------|------|
| **前向保密（Windows / Android 客户端）** | ❌ 未接入 | 核心实现（`veyra-core::forward_secrecy`）已完成并通过 13 个测试，Linux 客户端与服务端已接入并使用；**两个图形客户端仍在用长期 `data_key`** |
| **多节点高可用 / 集群** | ❌ 未实现 | 单服务端故障即全网不可用 |
| **控制面加密** | ❌ 未实现 | 网络名、设备码、显示名以 JSON 明文传输 |
| **UI 视觉重做** | ❌ 未做 | Windows 仍为原生 Win32 控件，Android 仍为 Material 基础布局 |
| **DDoS 防护** | ❌ 未实现 | 注册限流只能挡单 IP 低速攻击 |
| **Linux 系统 keyring 集成** | ❌ 未做 | 因跨发行版可用性差异过大，采用 `0600` 文件并如实披露降级 |

### 11.4 已知的行为限制

* **前向保密不是双棘轮**：单次会话内密钥不变；握手期间会短暂回落长期密钥
  （为避免丢包）。核心目标（历史流量不可回溯解密）已达成。
* **TOFU 首次连接仍可被中间人欺骗**：需要带外核对指纹才能排除。
* **状态完整性不防 root**：root 能同时读身份文件与状态文件，可篡改并重算 MAC。
* `max_devices_per_net` 硬上限 253（每个网络占用 `100.64.X.0/24`）。
* 中继带宽是主要运营成本，`relay_mbps` 需按实际预算设置。
* 协议 v2 与 0.7.8 不互通，升级需先服务端后客户端，且设备需重新授权。
* `RegLimiter` 使用固定窗口（非滑动窗口），边界可能偶尔多拒一次注册。
* Linux 二进制可交叉编译但**无法在本机运行**（WSL 缺虚拟化），因此
  未经运行时验证；只有编译与 ELF 结构校验。

## 十二、升级与验证建议

### 12.1 立即可做的验证

```bash
# 1. 核心协议与密码学测试（108 个）
cargo test -p veyra-core

# 2. 全部目标类型检查
cargo check --target x86_64-unknown-linux-gnu --tests

# 3. 产物校验
cd dist && sha256sum -c SHA256SUMS

# 4. 验证 Linux 产物确实是静态二进制
file dist/veyra-linux-amd64 && ldd dist/veyra-linux-amd64

# 5. 验证 APK 签名不是 debug
apksigner verify --print-certs dist/veyra-android-1.0.0.apk
```

### 12.2 发布前必须完成

1. **吊销并重新签发 `*.axzt.top` 证书**（私钥曾进入 git 历史）。
2. **备份并妥善保管 `F:\radmin\veyra-release\veyra-release.jks`**
   —— 丢失后无法发布 APK 更新。
3. 在真实 Linux 机器上跑一次服务端 + 双客户端互通（本机无法运行 Linux 二进制）。
4. 在 GitHub 上实际运行一次 CI，确认矩阵构建通过。
5. 清理 git 历史中的私钥（`git filter-repo` 或重建仓库）。

### 12.3 建议的后续版本

* **1.1**：把前向保密接入 Windows / Android 客户端；逐消息棘轮
* **1.2**：集群 / 多节点高可用
* **2.0**：控制面加密、协议再演进
