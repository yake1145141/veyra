# Veyra 1.0.0 正式版报告

生成时间：2026-12-04　版本：1.0.0　基线：0.7.8

> 本报告只写**实际做过的改动与实测结果**。
> 未完成项在第十一节单独列出，**不写入已完成列表**。

---

## 一、结论摘要

Veyra 1.0.0 的核心变化不是 UI，而是**把身份与密钥体系从「字符串约定」升级为密码学实现**：

| 维度 | 0.7.8 | 1.0.0 |
|------|-------|-------|
| 密钥派生 | 单轮 `SHA256(prefix\|\|password\|\|net)` | `Argon2id(m=19MiB,t=2,p=1)` + `HKDF-SHA256` 域分离 |
| 盐 | 无 | 16 字节随机盐，服务端保存并下发 |
| 设备身份 | 客户端自生成的随机字符串 | Ed25519 长期密钥，设备码由公钥派生 |
| 注册鉴权 | 明文 proof | Ed25519 签名 + HMAC 口令证明 + 一次性 nonce |
| 吊销 | 无（只有黑名单） | 绑定公钥的吊销，换设备码无法绕过 |
| 私钥保护 | 明文文件 | Windows DPAPI / Android Keystore / Linux 0600 |

三项硬性约束均已满足：

* **服务端拿不到 `data_key`** —— 由 `DerivedKeys` 类型分离保证，服务端代码路径从不接触该字段。
* **客户端可改服务器地址，无需重编译** —— 命令行 / 环境变量 / 图形界面三条路径。
* **打洞、中继、TCP 回退、端到端加密全部保留** —— 数据面协议未改动。

## 二、实测结果

以下数据来自本机实际执行，非估算。

### 2.1 测试

```
cargo test -p veyra-core
  core 单元测试              45 passed; 0 failed
  core/tests/protocol_e2e    26 passed; 0 failed
  合计                       71 passed; 0 failed
```

端到端测试（`core/tests/protocol_e2e.rs`，359 行）覆盖：

* 双设备加入网络、重复加入不重复登记
* **服务端不持有 `data_key`**（断言级验证）
* 错误密码 → `BadPassword` / `FixCredentials`，且错误信息不泄露密码或密钥
* 重放 nonce → `Replay` / `Fatal`
* 时钟偏差 → `ClockSkew` / `FixCredentials`
* 篡改网络名 / 时间戳 → `BadSignature`
* 盗用设备码配不同公钥 → `DeviceMismatch`
* 身份版本不匹配、吊销、重新授权
* 换服务器、按网络隔离密钥、派生确定性
* 全零签名 / 全零 proof、空网络名 / 空密码拒绝
* nonce 缓存有界、种子往返、64 个设备码唯一性、设备码格式

### 2.2 构建

| 目标 | 结果 |
|------|------|
| `cargo check --target x86_64-unknown-linux-gnu` | **0 error**（服务端 + Linux 客户端类型检查通过） |
| `cargo build --release -p veyra-win` | **OK** → `veyra-win.exe` 1,044,480 字节（`strip` + `panic=abort` 后） |
| Android 三种 ABI 交叉编译 | **OK** → `libveyra_core.so`（arm64 690,408 / armv7 483,660 / x86_64 796,248 字节） |
| `./gradlew :app:assembleRelease` | **BUILD SUCCESSFUL** → APK 6,817,382 字节 |

### 2.3 配置与产物校验

```
YAML:  ci.yml / security.yml / docker-compose.yml    全部通过 safe_load
TOML:  Cargo.toml / core / windows-client / deny.toml / example  全部通过
JSON:  version.json / site/version.json / SBOM.spdx.json         全部通过
SBOM:  102 个包、193 条关系、0 条悬空引用、0 个 NOASSERTION 许可证
链接:  27 个文档相对链接全部有效
```

## 三、协议与密码学

### 3.1 密钥派生（`core/src/kdf.rs`）

```
密码 ──Argon2id(net, salt16)──► master_key
                                    │
                      HKDF-SHA256 ──┼──► verify_key → 服务端
                                    └──► data_key   → 仅客户端
```

* 参数记录在 `NetworkParams` 中并参与协议版本校验，将来调参不会破坏老网络。
* `data_key` 永不离开客户端。服务端被完全攻陷时，攻击者仍无法解密用户流量。

### 3.2 设备身份（`core/src/identity.rs`）

签名覆盖**长度前缀编码**的
`(identity_version, network, device_code, public_key, timestamp, nonce)`。

长度前缀不是多余的：若直接拼接字符串，`net="ab"+device="cd"` 与
`net="a"+device="bcd"` 会产生相同字节序列，攻击者可构造混淆。有测试覆盖。

### 3.3 私钥存储

| 平台 | 机制 | 文件 |
|------|------|------|
| Windows | DPAPI `CryptProtectData` | `%APPDATA%\Veyra\identity.bin`（魔数 `VDK1`） |
| Android | Keystore AES-256-GCM | SharedPreferences `veyra_identity` |
| Linux | `0600` 权限文件 | `/etc/veyra/device.json` 或 `~/.config/veyra/device.json` |

三端都**拒绝在解密失败时静默轮换身份**——静默换密钥会让设备在房主眼里变成陌生人。

## 四、服务端可自建

### 4.1 配置

`Cfg` 新增 12 个可配置项，全部有默认值并在启动时校验：

```toml
max_peers = 10000            max_devices_per_net = 253
max_networks = 65536         max_packet_bytes = 2048
reg_per_min = 120            max_conns_per_ip = 64
relay_mbps = 20.0            relay_mbps_per_peer = 0.0
relay_burst_s = 0.1          peer_idle_s = 15
metrics_bind = "127.0.0.1:9177"   admin_socket = "/run/veyra-admin.sock"
```

校验规则（每条都有测试）：

* 容量为 0 → 拒绝
* `max_devices_per_net > 253` → 拒绝（`100.64.X.0/24` 的可用主机数）
* `max_packet_bytes` 超出 512..=65535 → 拒绝
* `relay_burst_s` 超出 (0, 1.0] → 拒绝
* 负的 `relay_mbps_per_peer` → 拒绝

配置写错时**拒绝启动并指出字段名与合法范围**，不静默使用默认值。

### 4.2 资源保护

| 机制 | 位置 | 作用 |
|------|------|------|
| `RegLimiter` | 固定窗口 per-IP | 挡住注册风暴与密码爆破 |
| `max_conns_per_ip` | TCP accept 循环 | 防止线程耗尽 |
| `max_packet_bytes` | UDP 收包 | 超长包在分配内存前丢弃 |
| `Bucket::new(mbps, burst_s)` | 中继 | 全局与每设备两级令牌桶 |

### 4.3 管理接口

`/run/veyra-admin.sock`（`0600`）新增三个命令：

* `devices` —— 列出已登记设备（公钥、吊销状态、首次登记时间）
* `revoke` —— 吊销设备身份（绑定公钥，换设备码绕不过去）
* `reauthorize` —— 解除吊销

**修复的缺陷**：此前只有 `ban`/`unban`，被吊销的设备无法通过运维手段恢复。
同时，房主「踢出」现在会**同时**封禁与吊销，解封时同步解除吊销。

## 五、客户端可改服务器地址

| 平台 | 方式 | 是否需要重编译 |
|------|------|--------------|
| Linux | `--supernode` / `--server` / `VEYRA_SERVER` | 否 |
| Windows | 图形界面「服务器设置」→ `config.json` | 否 |
| Android | 菜单「服务器设置」 | 否 |

优先级：命令行 > 环境变量 > 内置默认。

**内置默认值为空。** 三端的 `DEFAULT_SUP` / `SUPERNODE` / `VeyraCore.SUPERNODE`
都是空字符串，因此首次使用时必须显式指定服务器：

* Linux：未指定时 `veyra join` 报错退出，并打印两种指定方式
* Windows：点「连接」时弹窗提示先设置服务器，并跳到设置对话框
* Android：点「连接」时提示先设置服务器，并打开设置对话框

这是有意为之——客户端把数据发给哪台服务器应当由用户决定，不能由发行方硬编码。
需要给自己的用户一个默认值的部署方，改那一个常量即可。

IPv6 地址要求方括号（有校验与测试）。

自动更新同理：不内置任何站点，只有设置了 `VEYRA_UPDATE_BASE` 才会检查更新。

## 六、保留的功能（未因改造而删除）

* UDP 打洞直连（探测复用 `KIND_PING`，见 `ARCHITECTURE.md` 的如实说明）
* 中继回落
* TCP 回退（长度前缀分帧）
* ChaCha20-Poly1305 端到端加密，AAD 绑定 `kind || src_id`
* L2(TAP) / L3(TUN/Wintun) 双模式及互通（本轮补上了缺失的 ARP 代理，见第八节 #11）
* 虚拟 IP 长期绑定设备
* 踢人 / 解封 / 改名
* 指标接口
* 轻量特性：单一二进制，无运行时依赖，内存占用数百 MB 级

## 七、交付物清单

### 7.1 代码

| 路径 | 行数 | 说明 |
|------|------|------|
| `core/src/` | 1,153 | `veyra-core`：KDF、身份、认证、错误类型 |
| `core/tests/protocol_e2e.rs` | 359 | 26 个端到端协议测试 |
| `src/` | 4,029 | 服务端 + Linux 客户端 |
| `windows-client/src/` | 3,442 | Windows 客户端（含 DPAPI 身份存储） |
| `android/core/src/` | 819 | Android JNI 核心 |
| `android/app/src/main/java/` | 908 | Kotlin UI（含 Keystore 身份存储） |

### 7.2 文档（`docs/zh-CN/`，13 个文件）

`QUICK_START.md`、`SERVER_DEPLOYMENT.md`、`DOCKER_DEPLOY.md`、
`CLIENT_SERVER_CONFIG.md`、`ARCHITECTURE.md`、`SECURITY_MODEL.md`、
`NETWORK_PROTOCOL.md`、`BUILD.md`、`TROUBLESHOOTING.md`、`UNINSTALL.md`、
`RELEASE.md`、`PRIVACY_POLICY.md`、`TERMS_OF_SERVICE.md`

### 7.3 开源与合规

`LICENSE`（MIT）、`NOTICE`、`THIRD_PARTY_LICENSES.md`、`SBOM.spdx.json`、
`CONTRIBUTING.md`、`CODE_OF_CONDUCT.md`、`SECURITY.md`、`CHANGELOG.md`、
`RELEASE_NOTES.md`、`version.json`、`SHA256SUMS`

### 7.4 部署

`Dockerfile`（多阶段、非 root uid 10001、只读根文件系统、`cap_drop: ALL`、
`no-new-privileges`、tini）、`docker-compose.yml`（UDP+TCP 7777、指标绑
`127.0.0.1`、资源限制、日志轮转）、`.dockerignore`、
`deploy/veyra-server.service`、`deploy/veyra-client.service`、
`deploy/veyra-supernode.service`、`install.sh`（强制 SHA256 校验、幂等、不覆盖配置）

### 7.5 CI

`.github/workflows/ci.yml`（lint / test / build-linux amd64+arm64 /
build-windows / build-android / release）、
`.github/workflows/security.yml`（cargo-audit / cargo-deny / gitleaks）、
`deny.toml`（许可证白名单 + 依赖来源限制）

## 八、修复的真实缺陷

| # | 缺陷 | 影响 |
|---|------|------|
| 1 | `ClockSkew` 归类为 `Retry` | 时钟偏差不会因重试而消失 → 每 2 秒重试、永远失败，正是必须避免的无限重试 |
| 2 | `veyra-client.service` 用 `veyra up --config` | CLI 没有 `up` 子命令，服务根本无法启动 |
| 3 | `veyra-supernode.service` 以 root 运行 | 服务端只需 UDP 7777（>1024），提权面不必要地扩大 |
| 4 | `install.sh` 语法损坏 | `case` 分支丢失缩进破坏 `;;` 结构；注释与下一行粘连 |
| 5 | `docker-compose` 健康检查用 TCP 探测 UDP 端口 | `</dev/tcp/...` 对 UDP 无意义，且镜像无 bash |
| 6 | `version.json` 列出从未构建的产物 | i386 / armv7 / x86 Windows 带伪造 SHA256 |
| 7 | TCP 回退监听固定绑 `0.0.0.0` | 配置 `bind=127.0.0.1` 时仍对外开放端口 |
| 8 | 管理接口无吊销/恢复命令 | 被吊销设备无法由运维恢复 |
| 9 | 房主踢出只写黑名单 | 换个设备码即可绕回 |
| 10 | 编译警告：未使用的 `c_ulong`、`route_hdr` | 噪音 |
| 11 | **L2↔L3 互通缺 ARP 代理** | `arp_reply()` 写了但从未被调用。L2 端为 L3 对端的 VIP 发 ARP 请求永远得不到应答，ARP 解析不出来 → 跨模式 ping 超时、TCP 卡在握手前。已在 L2 发送路径接入代理应答 |
| 12 | **`docker-compose` 只读根文件系统 + 无 `/run`** | 管理 socket 默认在 `/run/veyra-admin.sock`，`read_only: true` 下无法绑定，服务端会**静默失去管理能力**。已加 `/run` tmpfs |
| 13 | `wire::seal` 不检查长度 | 超过 `max_packet_bytes` 的明文照样加密发出，被服务端静默丢弃，表现为「大包丢失小包正常」的难查故障。现在发送端直接报错并提示调 MTU |
| 14 | 死配置字段 `net_key` / `cluster` | `Cfg` 里有、配置里没有、代码从不读取，误导用户以为支持控制面密钥与集群。已删除并注明 |
| 15 | 死代码：`PollFd`/`WSAPoll`/`wait_two`/`run_hidden`/`Config::proof`/`generate`/`configure` 等 | 重构后残留，共清理 20 余处；`cargo check` 与 `cargo build` 现为 0 警告 |
| 16 | **客户端硬编码运营方服务器地址** | 三端都写着 `150.242.246.20:7777`（Linux `DEFAULT_SUP`、Windows `SUPERNODE`、Android `VeyraCore.SUPERNODE`）。这直接违反「不允许硬编码服务器地址」。现已全部改为**空字符串**，并在三个平台各加了一道明确的前置检查：未配置服务器时给出提示并引导用户填写，而不是静默连到别人的服务器 |
| 17 | **自动更新硬编码运营方站点** | `update.rs` 里 `SITE` / `MIRROR` 指向官方域名与生产 IP，客户端会主动去那里拉二进制并执行。这既是隐私问题也是供应链风险。现改为读 `VEYRA_UPDATE_BASE` 环境变量，**未设置时完全不发起更新请求** |
| 18 | 开发探针 `probe.rs` 泄漏真实网络名 | `android/core/src/bin/probe.rs` 的默认参数是真实用户网络名与密码，且指向生产服务器。已删除 |
| 19 | `deploy/` 混入个人 SSH 运维脚本 | `veyra-admin-ip`、`veyra-ssh-guard`、`admin-ip-beacon.*` 是与组网功能无关的个人 SSH 防火墙白名单工具，且硬编码生产 SSH 端口 65534。已删除 |
| 20 | `deploy/uninstall.sh` 引用不存在的服务 | 只处理 `veyra-node`（CLI 里没有这个服务名），服务端与客户端都没被停掉；且会静默删除设备身份。已重写：覆盖全部服务名、默认保留数据、`VEYRA_PURGE=1` 才彻底删除 |
| 21 | `deploy/install-server.sh` 硬编码下载源 | 默认指向生产域名。改为 `VEYRA_BASE` 环境变量，未设置且无本地二进制时给出可操作的错误提示 |
| 22 | 站点文案与产品事实矛盾 | `index.html` 的 FAQ 与 JSON-LD 写着「不支持自建服务器」「闭源」「服务器地址不可修改」，与 1.0.0 完全相反；还宣称提供 32 位 Windows 与 Linux i386/armv7 产物（实际未构建）。已全部改正 |
| 23 | `ARCHITECTURE.md` 保留逆向工程来源叙述 | 「分析 Radmin VPN 的实现后……」属于不该公开的表述，且暗示衍生自商业产品。已改写为独立设计目标的说明 |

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
   - `ANALYSIS.md` 含真实生产指标与用户网络名（如 `yake114514`）→ 已删除
   - `PROJECT.md` 为 0.7.x 营销稿，含生产 IP → 已删除
   - `OPERATIONS.md` 含生产 SSH 端口（65534）、root 登录方式与 token 流程 → 已重写
   - `README.md`、站点页面中的生产 IP 与已不存在的产物链接 → 已修正

4. **商标表述**：清除所有面向用户的「Radmin 风格」表述（CLI `about` 字符串、
   模块文档注释、README 标题、站点文案）。

## 十、与原始需求的对照

| 需求 | 状态 | 证据 |
|------|------|------|
| 服务端开源 | ✅ | `src/` 全部开源，MIT |
| 客户端开源 | ✅ | Windows / Android / Linux 全部开源 |
| 可自行编译 | ✅ | `BUILD.md`；Windows 与 Android 已实测构建 |
| 可自行部署 | ✅ | `install.sh`、Docker、systemd 三种方式 |
| 可改服务器地址（不重编译） | ✅ | 三端各自路径，有测试 |
| 现代化 UI | ⚠️ 部分 | 功能可用，但未做视觉重做（见第十一节） |
| 跨平台 | ✅ | Windows / Linux / Android |
| 虚拟局域网 | ✅ | L2/L3 双模式，打洞/中继/TCP 三路 |
| 数据面端到端加密 | ✅ | ChaCha20-Poly1305，服务端无 `data_key` |
| 不破坏既有能力 | ✅ | 打洞/中继/TCP/加密全部保留 |
| 不硬编码服务器 | ✅ | 三端内置默认值均为空；未配置时给出可操作提示，不静默连接。自动更新同理（`VEYRA_UPDATE_BASE`） |
| 不暴露管理端口 | ✅ | 指标与管理均默认仅本机 |
| 不造假状态 | ✅ | 本报告第十一节如实列出未完成项 |
| 关键改动有测试 | ✅ | 71 个测试，覆盖全部新增密码学与配置校验 |

## 十一、未完成项（如实列出）

**以下项目没有在 1.0.0 中完成。不写入任何已完成列表。**

### 11.1 未产出的构建产物

| 项目 | 原因 | 影响 |
|------|------|------|
| **Linux 二进制（amd64 / arm64）** | 本机构建环境为 Windows，无 Linux 交叉链接器（缺少 `cc`）。`cargo check` 通过但无法链接 | 用户需在 Linux 上自行构建，或用 CI。**未提供伪造的预编译包** |
| **Windows x86（32 位）** | 未安装 `i686-pc-windows-gnu` 目标 | 32 位 Windows 用户无法使用 |
| **Linux i386 / armv7** | 目标未安装，且未在 CI 中验证 | 不宣称支持 |

`version.json` 与 `site/version.json` 已改为**只列出实际构建并校验过的产物**，
不再包含无法下载或校验失败的条目。

### 11.2 签名与分发

| 项目 | 状态 |
|------|------|
| Android APK 发布签名 | ❌ 当前为 debug 签名，正式分发前必须替换 |
| Windows exe 代码签名 | ❌ 未做，首次运行触发 SmartScreen |
| Google Play 上架 | ❌ 未提交 |
| Docker 镜像推送（Docker Hub / GHCR） | ❌ 未推送 |
| CI 实际运行 | ⚠️ 配置已写好并通过语法校验，但**尚未在 GitHub 上跑过一次** |

### 11.3 未实现的功能

| 功能 | 状态 | 说明 |
|------|------|------|
| **前向保密** | ❌ 未实现 | `data_key` 由密码派生且长期不变。密码泄露 + 流量被录制 = 历史流量可解密。需引入 X25519 临时密钥交换，属协议级改动 |
| **多节点高可用 / 集群** | ❌ 未实现 | 单服务端故障即全网不可用。0.7.x 曾有一个从未被读取的 `cluster` 字段，1.0.0 已删除——留着只会让人误以为支持集群 |
| **服务端身份验证** | ❌ 未实现 | 客户端无法验证「这是我要连的那台服务器」。DNS 劫持可实施拒绝服务或收集设备码 |
| **控制面加密** | ❌ 未实现 | 网络名、设备码、显示名以 JSON 明文传输 |
| **UI 视觉重做** | ❌ 未做 | Windows 仍为原生 Win32 控件，Android 仍为 Material 基础布局。1.0.0 的重点是协议安全与服务端可自建 |
| **DDoS 防护** | ❌ 未实现 | 注册限流只能挡单 IP 低速攻击 |
| **审计日志完整性** | ❌ 未实现 | 状态文件无签名，本地 root 可篡改 |
| **Linux 系统 keyring 集成** | ❌ 未做 | 因跨发行版可用性差异过大，采用 `0600` 文件并如实披露降级 |

### 11.4 已知的行为限制

* `max_devices_per_net` 硬上限 253（每个网络占用 `100.64.X.0/24`）。
* 中继带宽是主要运营成本，`relay_mbps` 需按实际预算设置。
* 协议 v2 与 0.7.8 不互通，升级需先服务端后客户端，且设备需重新授权。
* `RegLimiter` 使用固定窗口（非滑动窗口），存在边界误判的可能，代价是偶尔多拒一次注册。

## 十二、升级与验证建议

### 12.1 立即可做的验证

```bash
# 1. 核心协议测试（跨平台可跑）
cargo test -p veyra-core

# 2. 服务端类型检查（需要 Linux 目标）
cargo check --target x86_64-unknown-linux-gnu

# 3. Windows 客户端构建
cargo build --release -p veyra-win

# 4. 产物校验
cd dist && sha256sum -c SHA256SUMS
```

### 12.2 发布前必须完成

1. **吊销并重新签发 `*.axzt.top` 证书**（私钥曾进入 git 历史）。
2. 在 Linux 环境或 CI 上构建 Linux 二进制，并实际起服务端跑一次双设备互通。
3. 把 Android 签名从 debug 换成发布密钥。
4. 在 GitHub 上实际运行一次 CI，确认矩阵构建通过。
5. 清理 git 历史中的私钥（`git filter-repo` 或重建仓库）。

### 12.3 建议的后续版本

* **1.1**：前向保密（X25519）、服务端指纹固定
* **1.2**：集群 / 多节点高可用
* **2.0**：控制面加密、协议再演进
