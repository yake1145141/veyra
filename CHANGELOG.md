# 更新日志

本文件记录每个版本的实际改动。遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 格式，
版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

## 1.2.0

### 大局域网：一台设备只用一张网卡

以前是「一个网络一张网卡」，加入几个网络就有几张网卡，IP 还会随网络变化。
现在一台设备只创建**一张**虚拟网卡，加入的所有网络共用它。

- 一台设备在所有网络里使用**同一个**虚拟 IP（`100.64.0.0/10` 内）
- 加入新网络不再改变自己的 IP，也不再新增网卡
- 网络之间的隔离不变：仍靠「网络名 + 密码」区分，不同网络的设备互相不可见

### 三端一致

| 平台 | 实现方式 |
|---|---|
| Windows | 进程内通道（网卡与引擎同进程） |
| Linux | 汇聚进程 + 本地套接字 |
| Android | 进程内 Hub + 内存通道 |

### 性能

跨主机实测（Windows 与 Linux 分别加入同一网络）：

- 往返延迟 **55~59ms**，抖动 45~75ms
- **0% 丢包**

### 修复

- 汇聚进程多个并发缺陷（双读同一数据流、TCP 半包、读写锁互斥导致 VIP 上报饿死）
- `dst_ipv4` 不识别裸 IP 包，导致按地址路由失效、帧被广播给所有网络，破坏网络隔离
- Android 启动即崩溃（`prefs` 未初始化就使用）
- 共享网卡掩码未使用 `/10`，导致跨网段不可达

## 1.0.0（2026-12-04）正式版

首个可自建、可自行编译的开源正式版本。

### 破坏性变更

- **Windows 客户端界面完全重写**：从 Win32 原生控件改为 **Tauri 2 + Vue 3**。
  外观、交互、布局全部变化，不再有任何 Win32 控件绘制主界面。
  旧的 `veyra-win.exe` 由新的 `veyra-desktop.exe` 取代；配置文件
  `%APPDATA%\Veyra\config.json` **可以直接复用**（新字段都有默认值）。
  Rust 网络引擎、Wintun 数据面、协议、身份存储均未改动。
  安装包改用 NSIS（旧的是 Inno Setup），**建议先卸载旧版再安装**。
- **协议版本从 1 升到 2**（`PROTO_VERSION = 2`）。0.7.8 客户端连接 1.0.0 服务端时会收到
  `err_code = "upgrade_required"` 并**停止重试**（归类为 `Fatal`），不再陷入无限重连。
  1.0.0 客户端连旧服务端会主动报 `server_outdated`。**升级时请先升级服务端，再升级客户端。**
- **密钥派生算法变更**：从单轮 `SHA256(prefix || password || net)` 改为
  `Argon2id(m=19MiB, t=2, p=1)` + `HKDF-SHA256` 域分离。相同网络名与密码在新旧版本下
  派生出**不同的**密钥，因此新旧版本无法互通。
- **设备身份变更**：设备码不再由客户端随机生成，而是由 Ed25519 公钥派生。旧设备码
  在新版本中不再有效，所有设备需重新加入网络并由房主授权。
- 新增 `proto` 字段参与签名，防止降级攻击。

### 安全

- **前向保密（X25519 + HKDF）**：每次会话生成临时密钥对，通过服务端转发
  交换后派生会话密钥；长期 `data_key` 只用于认证握手，不再直接加密流量。
  握手 MAC 覆盖双方临时公钥、网络名与双方设备码，并**区分方向标签**
  （响应 0x01 / 确认 0x02），防止中间人替换临时公钥或重放确认步骤。
  拒绝低阶点（X25519 共享秘密全零）。Linux 客户端与服务端已接入。
- **服务端身份验证（Ed25519 指纹固定）**：服务端首次启动生成长期身份，
  客户端用挑战-应答验签并比对指纹，不一致返回 `server_mismatch`（Fatal，
  不重试）。管理员用 `veyra supernode --fingerprint` 取指纹分发给用户。
  拒绝弱公钥（小阶点/全零），且**先验签再比指纹**，避免错误信息误导用户。
- **状态文件完整性**：`state.json` 现在用服务端身份种子派生的 HMAC 签名，
  加载时不匹配即**拒绝启动**（不静默使用被篡改的状态）。序列化按网络名
  排序以保证跨进程确定性。原子写入（临时文件 + rename）避免断电损坏。
- **Android 发布签名**：release 构建必须配置发布密钥，否则**明确失败**，
  不再静默使用 debug 签名（debug 密钥公开 = 没有签名保护）。
  CI 会校验产物证书不是 `CN=Android Debug`。
- **新增盐机制**：网络创建时生成 16 字节随机盐，由服务端保存并通过 `netinfo`
  下发。消除了「相同网络名+密码在任何部署中派生出相同密钥」的问题。
- **Argon2id 密钥派生**：内存硬化（19 MiB/次），把 GPU 离线爆破的性价比压到极低。
  参数记录在 `NetworkParams` 并参与协议版本校验，将来调参不会破坏老网络。
- **HKDF 域分离**：`verify_key`（交给服务端）与 `data_key`（永不离开客户端）由
  HKDF-SHA256 派生，是密码学独立的两把密钥，而不是「同一哈希加不同前缀」。
- **Ed25519 设备身份**：注册时对
  `(identity_version, network, device_code, public_key, timestamp, nonce)`
  做长度前缀编码后签名。签名覆盖网络名，攻击者无法把报文搬到其他网络。
- **防重放**：nonce 一次性 + ±120 秒时间窗。服务端维护带过期的 nonce 缓存。
- **设备登记与吊销**：服务端为每个网络保存「设备码 → 公钥」绑定。首次登记后公钥
  不可替换。吊销绑定公钥，换设备码无法绕过。
- **私钥存储**：
  - Windows：DPAPI（`CryptProtectData`），绑定当前用户账户，拷到其他机器无法解密
  - Android：Android Keystore 生成的不可导出 AES-256-GCM 密钥包裹种子
  - Linux：`0600` 权限文件（**已知降级，不防 root**，见 `SECURITY.md`）
- **指标接口默认只绑本机**：`0.0.0.0:9177` → `127.0.0.1:9177`，不再默认暴露公网。
- **移除逆向工程残留**：删除了 `src/crypto.rs`、`src/proto.rs`、`src/ctrl.rs`、
  `tests/vectors.json`。这些是从商业产品分析中产生的死代码（从未声明为模块），
  保留会造成法律与伦理风险。

### 新增

- **Windows 客户端全新 UI**（Tauri 2 + Vue 3 + TypeScript）：
  - 自绘标题栏、左侧导航、六个页面（总览/网络/设备/日志/设置/关于）
  - 深浅色双主题，128 个设计令牌集中在 `tokens.css`，组件内无硬编码色值
  - 页面切换、弹窗、菜单、列表、连接状态均有动效，130–300ms，
    并跟随系统「减少动态效果」自动关闭
  - 25 个 Tauri 命令 + 4 类事件；快照只在内容变化时才推送
  - 引擎新增数据面字节计数器，上下行速度为真实测量值（非估算、非假数据）
  - NSIS 安装包 2.03 MiB，含 `wintun.dll`，装完即用
- **`veyra-core` 新增三个模块**：
  - `forward_secrecy` —— X25519 临时密钥交换、方向分离的握手 MAC、`DataKey` 枚举
  - `server_identity` —— 服务端 Ed25519 身份、指纹计算/归一化/校验、TOFU
  - `integrity` —— 状态文件 HMAC（长度前缀编码，防拼接歧义）
- **Linux 二进制实际产出**：用 zig 作为交叉链接器，产出 **musl 静态**的
  `veyra-linux-amd64`（2,112,240 字节）与 `veyra-linux-arm64`（1,738,152 字节），
  `ldd` 显示不是动态可执行文件，不依赖目标机 glibc 版本。
- **Android APK 实际发布签名**：使用 4096 位 RSA 发布密钥，v1+v2+v3 全开，
  `apksigner` 校验证书 DN 为 `CN=Veyra`（非 debug）。
- **`veyra supernode --fingerprint`**：打印服务端公钥指纹，供管理员分发。
- **客户端 `--config`**：Linux 客户端现在真正支持配置文件（此前参数被解析
  但未使用），可持久化已固定的服务端指纹。
- **`server_name` 配置项**：参与身份挑战签名，防止应答被搬到别的服务器。
- **`veyra-core` 共享 crate**：密钥派生、设备身份、认证、错误类型在三端共用一份实现，
  避免行为漂移。含 71 个测试。
- **端到端协议测试**（`core/tests/protocol_e2e.rs`，26 个测试）：覆盖双设备加入、
  错误密码、重放、时间窗、篡改网络名/时间戳、公钥冒用、吊销与重新授权、
  换服务器、畸形输入、身份持久化。
- **服务端容量与限流**（全部可配置并校验）：
  - `max_peers` / `max_devices_per_net` / `max_networks`：容量上限
  - `max_packet_bytes`：超长 UDP 包在分配内存前丢弃
  - `reg_per_min`：每来源 IP 每分钟注册上限，挡住注册风暴与密码爆破
  - `max_conns_per_ip`：每 IP 的 TCP 回退连接上限，防止线程耗尽
  - `relay_mbps_per_peer` / `relay_burst_s`：每设备独立令牌桶
- **管理接口新增能力**：`revoke`（吊销）、`reauthorize`（解除吊销）、`devices`
  （列出已登记设备及公钥与吊销状态）。此前只有 `ban`/`unban`，被吊销的设备
  无法通过运维手段恢复。
- **房主「踢出」同时吊销身份**：避免「换个设备码再来」的绕过路径。解封时同步解除吊销，
  避免「已解封但仍连不上」的困惑。
- **CI**：`.github/workflows/ci.yml` 构建 Linux（amd64/arm64）、Windows、Android，
  运行 lint/clippy/test，打 tag 时自动发布产物并生成 `SHA256SUMS`。
- **安全流水线**：`.github/workflows/security.yml` 运行 `cargo-audit`、
  `cargo-deny`（许可证白名单 + 依赖来源限制）、`gitleaks`。
- **部署交付物**：`Dockerfile`（多阶段、非 root、只读根文件系统、丢弃全部 capability、
  tini 作为 PID 1）、`docker-compose.yml`（资源限制 + 日志轮转）、
  systemd 单元（`veyra-server` / `veyra-client` / `veyra-supernode`）、
  `install.sh`（强制 SHA256 校验、幂等、不覆盖已有配置）。
- **SBOM**：`SBOM.spdx.json`（SPDX 2.3，102 个包、193 条关系，由 `cargo metadata` 生成）。
- **文档**：`docs/zh-CN/` 新增 `ARCHITECTURE.md`、`SECURITY_MODEL.md`、`BUILD.md`、
  `NETWORK_PROTOCOL.md`、`DOCKER_DEPLOY.md`、`RELEASE.md`、`TROUBLESHOOTING.md`、
  `UNINSTALL.md`。

### 修复

- **`ClockSkew` 不再归类为可重试**。时钟偏差不会因为重试而消失；若归类为 `Retry`，
  客户端会每 2 秒重试一次、永远失败，正是必须避免的无限重试。
- **`veyra-client.service` 引用了不存在的子命令**：原来写的是 `veyra up --config ...`，
  而 CLI 没有 `up` 子命令，服务根本无法启动。改为 `veyra join` 并参数化。
- **`veyra-supernode.service` 不必要地以 root 运行**：服务端只需 UDP 7777（>1024），
  改为 `User=veyra` 并加上完整的沙箱选项。
- **`install.sh` 有语法损坏**：`case` 分支丢失缩进导致 `;;` 结构破坏，注释与下一行
  粘连。已重写。
- **`docker-compose.yml` 健康检查用 TCP 探测 UDP 端口**：`bash -c '</dev/tcp/...'`
  对 UDP 端口无意义，且镜像里没有 bash。改为检查二进制可执行。
- **`version.json` 列出了从未构建的产物**（i386、armv7、x86 Windows）并带有伪造的
  SHA256。已改为只列出实际构建并校验过的产物。
- 清除编译警告：未使用的 `c_ulong` 导入、未使用的 `route_hdr` 变量。
- **TCP 回退监听跟随 `bind` 的主机地址**：此前固定绑定 `0.0.0.0`，
  配置成 `127.0.0.1` 时仍会在所有接口上开放端口。
- **`veyra-server supernode ...` 启动失败**（部署时发现）：二进制按 argv[0]
  为 `veyra-server` 时会自动注入 `supernode` 子命令，而 systemd 单元与 Dockerfile
  又显式传了一次，变成 `veyra-server supernode supernode ...`，被 clap 判为多余参数
  直接退出。注入逻辑改为**幂等**：调用方已写 `supernode` 就不再重复插入。
- **管理接口 socket 绑定失败（Permission denied）**：代码里硬编码
  `/run/veyra-admin.sock`，但 `/run` 是 `root:root 755`，服务用户无权在其中建
  socket（systemd 的 `ReadWritePaths` 只改挂载属性，不改 Unix 权限）。
  改为读配置项 `admin_socket`，默认路径改到 `/run/veyra/admin.sock`，
  并在单元里加 `RuntimeDirectory=veyra` 让目录归属服务用户。
- **`StartLimitIntervalSec` 放错 section**：写在 `[Service]` 里会被 systemd 忽略
  并告警，已移到 `[Unit]`。
- **`veyra-desktop` 安装包的 publisher 被推导成标识符片段**（如 `axzt`）：
  在 `tauri.conf.json` 里显式声明 `bundle.publisher` 与 `copyright`。
- **Windows 客户端一启动就报「后端服务不可用」**：`.manage(state)` 注册的是
  `Arc<AppState>`，而 18 个命令声明的是 `State<'_, AppState>`，类型不匹配导致
  Tauri 运行时找不到状态（`state not managed for field 'state'`）。统一改为
  `State<'_, Arc<AppState>>`。
- **Windows 客户端窗口拖不动、标题栏按钮无反应**：缺少 `capabilities` 目录。
  Tauri 2 对 `core:` 插件命令有权限校验，`start_dragging` / `minimize` /
  `toggle_maximize` 未授权时被**静默拒绝**（不报错）。新增
  `src-tauri/capabilities/default.json` 显式授权。

- **客户端不再内置任何服务器地址**（三端）。此前 `DEFAULT_SUP` / `SUPERNODE` /
  `VeyraCore.SUPERNODE` 都硬编码了运营方地址，用户无法决定数据发往何处。
  现在默认为空，未配置时给出可操作提示并引导填写，**不会静默连接**。
  需要默认值的部署方改一个常量即可。
- **自动更新不再内置更新站点**。原 `update.rs` 会主动访问固定域名拉取二进制并执行，
  属隐私与供应链风险。现改为读 `VEYRA_UPDATE_BASE`，未设置时完全不发请求。
- **`deploy/` 移除个人 SSH 运维脚本**（`veyra-admin-ip`、`veyra-ssh-guard`、
  `admin-ip-beacon.*`）：与组网功能无关，且硬编码生产 SSH 端口。
- **`deploy/uninstall.sh` 重写**：原来只处理不存在的 `veyra-node` 服务，服务端与
  客户端都不会被停掉，还会静默删除设备身份。现在覆盖全部服务名、默认保留数据、
  `VEYRA_PURGE=1` 才彻底删除。
- **`deploy/install-server.sh` 不再硬编码下载源**：改为 `VEYRA_BASE` 环境变量，
  未设置且无本地二进制时给出可操作的错误提示。
- **站点文案纠正**：FAQ 与 JSON-LD 曾写着「不支持自建服务器」「闭源」「地址不可修改」，
  与 1.0.0 事实相反；还宣称提供 32 位 Windows 与 Linux i386/armv7 产物（实际未构建）。
- **`ARCHITECTURE.md` 移除逆向工程来源叙述**，改写为独立设计目标的说明。

### 修复（联调中发现）

以下问题都是在**真实双机联调**里才暴露的，静态检查与单元测试都发现不了：

- **状态文件 MAC 不确定，导致服务端第二次启动即拒绝启动**：Persist.nets、
  Network.vip_of、Network.devices、Network.banned 原本是
  HashMap/HashSet，序列化顺序每个进程都不同，于是每次启动算出的 MAC
  都不一样，加载时必然判定「状态文件被篡改」。服务端只要重启一次就再也起不来。
  已全部改为 BTreeMap/BTreeSet，并补了三个回归测试钉住「MAC 必须与插入顺序无关」。
- **前向保密握手会陷入死循环**：双方同时主动发起，互相覆盖临时密钥，
  表现为「会话已建立」与「反向确认失败」无限交替。已加两层修复：
  按设备码做 tie-breaker（只由较小的一方发起）、收到 FsInit 时无条件让位为响应方。
- **FsConfirm 的 MAC 公钥顺序写反**：handshake_mac 要求
  (发起方, 响应方)，原代码传的是 (响应方, 发起方)，导致响应方永远验不过。
  已修正，并新增「三步握手两个方向都能验过」测试（含反向断言，防止再写反）。
- **FsResp 不幂等**：对方重发同一个 FsInit（如 FsResp 丢包）时会重新生成
  临时密钥，使随后到达的 FsConfirm 对不上。已改为复用已有临时密钥重算。
- **服务端身份挑战只发一次**：UDP 实测存在首次丢包，导致「有时连得上、有时报
  服务端未响应身份挑战」。已改为每 800ms 重发同一个 nonce，直到超时。
- **数据面从未真正使用会话密钥**：握手产出了 SessionKeys，但所有
  seal/open 仍在用长期 psk，「前向保密」实际上没有保护任何数据。
  已改为：与该对端完成握手后用会话密钥封包，解包时「会话优先、失败回落 psk」。
  回退是必要的——握手有先后，只认一种会丢包。旧客户端不发起握手，因此始终走 psk，
  互通性不受影响。

### 未完成

明确**没有**在 1.0.0 中完成的项目（不在此列出为已完成）：

- **Windows x86（32 位）未在本机构建**：需要 i686 mingw 导入库，本机只装了
  x86_64 版。CI 已加 `i686-pc-windows-msvc` job 覆盖这个目标。
- **Windows exe 未做代码签名**：首次运行会触发 SmartScreen 警告。
  （这需要购买代码签名证书，不是代码问题。）
- **多节点高可用未实现**：单服务端故障即全网不可用。0.7.x 曾有一个从未被读取的
  `cluster` 配置字段，1.0.0 已删除——留着只会让人误以为支持集群。若将来实现，
  应连同测试一起加入。
- **前向保密未覆盖 Android 客户端**：Windows 与 Linux 客户端均已接入
  （握手完成后数据面改用会话密钥），Android 仍在用长期 `data_key`。
- **控制面明文传输**：网络名、设备码、显示名以 JSON 明文发送。这些本就是给同网络
  成员看的，但**不要在其中放敏感信息**。
- **状态完整性不防 root**：状态文件已 HMAC 签名，但 root 能同时读身份文件
  与状态文件，仍可篡改并重算 MAC。同一权限域内无法用密码学自证。
- **TOFU 首次连接可被中间人欺骗**：需要带外核对指纹才能排除。
- **未上架应用商店**：Android 未发布到 Google Play，Docker 镜像未推送到 Docker Hub/GHCR。
- **Android UI 未重做**：Windows 已完成 Tauri 重写，Android 仍为 Material 基础布局。
- **Windows UI 未做交互级人工验收**：代码、构建、安装/卸载自动化测试通过，
  但按钮级视觉与交互、四档分辨率、系统缩放比例仍需人工确认。
- **无窗口贴边布局与圆角**：用了 `decorations: false` 但未实现 Win11 Snap Layouts。
- **无界面缩放**：需求里列为「技术上可行时提供」，本次未做。
- **CI 尚未在 GitHub 上实际运行过一次**：配置已写好并通过 YAML 校验。

## 0.7.8 及更早

早期版本未建立正式的更新日志。主要功能为：UDP 打洞、中继回落、TCP 回退、
ChaCha20-Poly1305 数据面加密、虚拟 IP 分配、踢人/改名、Windows/Android/Linux 三端。
