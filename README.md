# Veyra

**开源自托管的虚拟局域网工具** —— 输入一个网络名和密码，把不同地方的设备组进同一个局域网。

支持 P2P 打洞直连、服务端中继回落、端到端加密、前向保密、多网络并存。
Windows / Linux / Android 三端互通。

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20Android-lightgrey)
![Release](https://img.shields.io/badge/release-v1.0.0-brightgreen)

**官网**：<https://veyra.axzt.top>
**下载**：[GitHub Releases](https://github.com/yake1145141/veyra/releases/latest) · [官网下载页](https://veyra.axzt.top/download.html)
**安装包**：[Windows](https://github.com/yake1145141/veyra/releases/latest/download/Veyra_1.0.0_x64-setup.exe) · [Android](https://github.com/yake1145141/veyra/releases/latest/download/veyra-android-1.0.0.apk) · [Linux](https://github.com/yake1145141/veyra/releases/latest/download/veyra-linux-amd64)

---

## 目录

- [它解决什么问题](#它解决什么问题)
- [特性](#特性)
- [快速开始](#快速开始)
  - [方式一：用官方服务器（最省事）](#方式一用官方服务器最省事)
  - [方式二：自己搭服务器](#方式二自己搭服务器)
- [客户端使用](#客户端使用)
- [从源码构建](#从源码构建)
- [工作原理](#工作原理)
- [安全模型](#安全模型)
- [常见问题](#常见问题)
- [免责声明](#免责声明)
- [许可证](#许可证)

---

## 它解决什么问题

你家里有台 NAS，公司有台开发机，出差时想访问它们；或者和朋友联机打游戏，想组个局域网。
传统做法是端口映射、frp、或者用商业虚拟局域网工具。

Veyra 的做法是：**你只需要一个网络名和一个密码**。

```
家里电脑：  veyra join 我的网络 --password 你的密码 --server 你的服务器:7777
公司电脑：  veyra join 我的网络 --password 你的密码 --server 你的服务器:7777
```

两台机器就进了同一个虚拟局域网，各自分到一个 `100.64.x.x` 的虚拟 IP，可以像在同一台交换机下一样互相访问。

**关键区别：服务端代码完全开源，你可以自己部署，数据不经过任何第三方。**
服务端只知道「谁在哪个网络里」，看不到也解不开任何流量。

---

## 特性

### 网络

- **P2P 打洞直连**：能直连就不走服务器，延迟最低
- **中继回落**：打洞失败时经服务端转发，保证一定能通
- **TCP 回退**：UDP 被封时用 TCP 兜底
- **多网络并存**：同时加入「家里」「公司」「游戏开黑」，各自独立网段
- **自动重连**：断线后自动恢复，不用手动干预
- **局域网自动发现**：同一局域网内直接互通，不走公网

### 安全

- **端到端加密**：数据面 ChaCha20-Poly1305，中继节点只见密文
- **前向保密**：X25519 临时密钥交换 + HKDF，会话密钥每次连接都不同
  —— 密码事后泄露也解不开已录制的历史流量
- **服务端身份验证**：Ed25519 挑战应答 + 指纹固定（TOFU），指纹变化即拒绝连接
- **设备身份**：Ed25519 签名，抓包无法重放（nonce 一次性 + ±120 秒时间窗）
- **强口令派生**：Argon2id(19MiB, t=2, p=1) + HKDF-SHA256
- **状态完整性**：服务端状态文件 HMAC 签名，被篡改则拒绝启动
- **私钥保护**：Windows 用 DPAPI，Android 用 Keystore

### 客户端

- **现代化界面**：自绘标题栏、深浅色主题、流畅动画（Windows）
- **系统托盘**：最小化到托盘、开机自启、静默启动
- **实时状态**：连接状态、虚拟 IP、延迟、上下行速度、设备列表
- **诊断工具**：一键生成报告，便于排查问题
- **命令行**：Linux 端功能完整，可脚本化

---

## 快速开始

### 方式一：用官方服务器（最省事）

客户端内置了默认服务器，装好直接用。

**Windows**

1. 下载 [Veyra_1.0.0_x64-setup.exe](https://veyra.axzt.top/download/Veyra_1.0.0_x64-setup.exe)
2. 运行安装包（需要管理员权限，因为要创建虚拟网卡）
3. 打开 Veyra → 「网络」→「创建 / 加入网络」
4. 填网络名、密码，点连接

> 需要 Windows 10 及以上。Win11 自带 WebView2，Win10 多数已随 Edge 安装。

**Linux**

```bash
curl -fsSL https://veyra.axzt.top/install.sh | sudo bash -- --client
veyra join 你的网络名 --password 你的密码
```

**Android**

下载 [APK](https://veyra.axzt.top/download/veyra-android-1.0.0.apk) 安装，首次连接时授权 VPN。

### 方式二：自己搭服务器

**要求**：一台有公网 IP 的 Linux 服务器（1 核 1G 就够），开放 **UDP 7777**。

**一键安装**

```bash
curl -fsSL https://veyra.axzt.top/install.sh | sudo bash
```

脚本会：下载并校验二进制 → 创建 `veyra` 系统用户 → 写入 systemd 单元 → 启动服务。

**手动安装**

```bash
# 1. 下载
curl -fsSLO https://veyra.axzt.top/download/veyra-linux-amd64
chmod +x veyra-linux-amd64
sudo install -m 0755 veyra-linux-amd64 /usr/local/bin/veyra

# 2. 配置
sudo mkdir -p /etc/veyra /var/lib/veyra
sudo tee /etc/veyra/server.toml > /dev/null <<'EOF'
bind = "0.0.0.0:7777"
relay_mbps = 20.0
state_dir = "/var/lib/veyra"
admin_socket = "/run/veyra/admin.sock"
server_name = "veyra-你的域名"
tcp_fallback = true
EOF

# 3. 用户与目录
sudo useradd --system --no-create-home --shell /usr/sbin/nologin veyra
sudo chown -R veyra:veyra /var/lib/veyra

# 4. systemd
sudo curl -fsSL https://veyra.axzt.top/download/veyra-server.service \
  -o /etc/systemd/system/veyra-server.service
sudo systemctl daemon-reload
sudo systemctl enable --now veyra-server

# 5. 确认
systemctl is-active veyra-server
ss -lunp | grep 7777
```

**查看服务端指纹**（用于客户端固定，防中间人）

```bash
sudo -u veyra veyra supernode --config /etc/veyra/server.toml --fingerprint
```

**放行端口**

```bash
# ufw
sudo ufw allow 7777/udp

# 或 firewalld
sudo firewall-cmd --add-port=7777/udp --permanent && sudo firewall-cmd --reload
```

> ⚠️ **7777 必须是 UDP**。Caddy / Nginx / CDN 都只能代理 HTTP，不能代理组网端口。

**客户端连你的服务器**

安装后在「设置 → 服务器」里填 `你的域名或IP:7777`，或命令行加 `--server`。

---

## 客户端使用

### Windows

| 页面 | 功能 |
|---|---|
| 总览 | 连接状态、虚拟 IP、延迟、上下行速度、服务器信息 |
| 网络 | 创建/加入网络、连接/断开、移除网络 |
| 设备 | 同网络设备列表、延迟、复制 IP、改名、踢人、解封 |
| 日志 | 实时日志、按级别筛选、搜索、导出 |
| 设置 | 服务器、备用服务器、开机自启、关闭行为、主题、安全 |
| 关于 | 版本、协议、许可证、安全边界说明 |

**托盘**：右键托盘图标可显示窗口、生成诊断报告、退出。

**关闭行为**：默认最小化到托盘（网络保持连接），可在设置里改成直接退出。

### Linux 命令行

```bash
# 加入网络（后台运行，日志在 /var/log/veyra-<slot>.log）
sudo veyra join 网络名 --password 密码 --server 服务器:7777

# 查看状态
veyra status

# 退出网络
sudo veyra leave 网络名

# 服务端管理（本机）
sudo veyra admin nets                    # 列出网络
sudo veyra admin devices 网络名           # 列出设备
sudo veyra admin revoke 网络名 设备码      # 吊销设备
sudo veyra admin unban 网络名 设备码       # 解除封禁
```

### Android

安装后打开 → 填网络名、密码、服务器 → 点连接 → 系统会请求 VPN 授权 → 允许即可。

---

## 从源码构建

### 环境要求

- **Rust** 1.75+
- **Node.js** 18+（仅 Windows 客户端需要）
- **Git**

### 服务端 + Linux 客户端

两者是同一个二进制，用子命令区分。

```bash
git clone https://github.com/你的用户名/veyra.git
cd veyra
cargo build --release -p veyra
```

产物：`target/release/veyra`

```bash
./target/release/veyra --version
./target/release/veyra --help
```

**静态编译**（不依赖目标机 glibc，推荐分发用）

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl -p veyra
```

### Windows 客户端

```powershell
cd windows-client
npm install
npx tauri dev          # 开发模式（热重载）
```

**打包安装包**

```powershell
npx tauri build --target x86_64-pc-windows-gnu --bundles nsis
```

产物：

| 文件 | 说明 |
|---|---|
| `src-tauri/target/<target>/release/veyra-desktop.exe` | 主程序 |
| `.../release/wintun.dll` | Wintun 驱动（必需） |
| `.../release/WebView2Loader.dll` | WebView2 加载器（必需） |
| `.../release/bundle/nsis/Veyra_1.0.0_x64-setup.exe` | 安装包 |

> ⚠️ **必须用 `npx tauri build`，不要用 `cargo build --release`。**
> 后者不会启用 `tauri/custom-protocol` 特性，Tauri 会当作开发模式去连
> `localhost:5173`，运行起来是一张白屏。

### Android

```bash
cd android
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
./gradlew :app:assembleRelease
```

需要 JDK 17、Android SDK（compileSdk 34）、NDK r26+。

### 跑测试

```bash
cargo test -p veyra-core                    # 核心加密与协议（109 个）
cd windows-client/src-tauri
cargo test --target x86_64-pc-windows-gnu   # Windows 后端（22 个）
```

---

## 工作原理

```
┌─────────┐                    ┌──────────────┐                    ┌─────────┐
│ 设备 A  │◄──── 直连/中继 ────►│  服务端       │◄─── 直连/中继 ───►│ 设备 B  │
│         │                    │  (supernode)  │                    │         │
│ 100.64.0.2                   │              │                    │ 100.64.0.3│
└─────────┘                    └──────────────┘                    └─────────┘
```

**服务端只做三件事**：会合（告诉彼此对方地址）、中继（打洞失败时转发）、注册（记录谁在哪个网络）。

**它看不到流量内容**——数据面是端到端加密的，服务端只有 `verify_key`（用于验证口令正确），没有数据密钥。

### 连接建立流程

1. **取盐**：客户端向服务端查网络的 Argon2id 盐
2. **派生密钥**：`Argon2id(网络名 + 密码 + 盐)` → `verify_key`（交给服务端）+ `data_key`（只留本地）
3. **验证服务端身份**：Ed25519 挑战应答，首次记录指纹，之后比对
4. **注册**：用 `verify_key` 证明知道口令，拿到虚拟 IP
5. **打洞**：交换候选地址，尝试直连
6. **前向保密握手**：X25519 交换临时密钥，派生会话密钥
7. **数据传输**：直连优先，失败则中继；有会话密钥就用会话密钥加密

### 目录结构

```
core/              共享核心：KDF、身份、认证、前向保密、服务端身份、完整性
src/main.rs        CLI 入口：join / status / supernode / admin
src/server.rs      服务端：会合、中继、注册、限流、管理接口
src/client.rs      Linux 客户端：poll 循环、L2/L3、三路链路
src/wire.rs        帧编解码 + AEAD
src/tap.rs         TAP(L2) / TUN(L3)
windows-client/    Windows 客户端（Tauri 2 + Vue 3）
  src-tauri/       Rust 后端：引擎、Wintun、命令层、事件桥
  src/             Vue 3 前端：设计令牌、组件、六个页面
android/           Android 客户端（Kotlin + JNI + VpnService）
deploy/            systemd 单元、nginx 配置、运维脚本
docs/              中文文档
site/              官网静态页面
```

---

## 安全模型

### 保护了什么

| 威胁 | 防护 |
|---|---|
| 服务端被攻陷 | 只有 `verify_key`，解不开流量 |
| 中间人 | 服务端 Ed25519 指纹固定 + 前向保密握手 MAC |
| 流量被录制后密码泄露 | 前向保密：会话密钥仅本次有效 |
| 重放攻击 | 一次性 nonce + ±120 秒时间窗 |
| 冒充他人设备 | Ed25519 设备签名，公钥与设备码绑定 |
| 状态文件被篡改 | HMAC 签名，加载时不匹配即拒绝启动 |
| 本机私钥被其他用户读取 | DPAPI / Keystore 绑定用户 |

### 没保护什么（如实说明）

- **TOFU 首次连接仍可能被中间人欺骗**：首次连接时客户端只能"信任并记录"服务端指纹。
  如需绝对安全，用带外方式核对指纹并在配置里固定。
- **前向保密只对已完成握手的对端生效**：与旧客户端通信时自动回落到长期密钥。
  总览页会显示当前有几个对端真正在用会话密钥。
- **Android 客户端尚未接入前向保密**：仍在用长期密钥。
- **控制面明文传输**：网络名、设备码、显示名以 JSON 明文发送。这些本就是给同网络成员看的，
  但**不要在其中放敏感信息**。
- **状态完整性不防 root**：root 能同时读身份文件与状态文件，可篡改并重算 MAC。
  同一权限域内无法用密码学自证。
- **单服务端无高可用**：服务端故障即全网不可用。

---

## 常见问题

**Q：连不上服务器？**

1. 确认服务端在跑：`systemctl is-active veyra-server`
2. 确认 UDP 7777 放行：`ss -lunp | grep 7777`
3. 确认客户端填的地址对（`域名:7777`，不要加 `udp://`）
4. 看服务端日志：`journalctl -u veyra-server -n 50`

**Q：延迟很高（几百毫秒）？**

界面显示「中继」说明打洞失败，流量在绕服务器。直连成功会显示「直连」。

打洞受双方 NAT 类型影响。可以：
- 检查路由器是否开启了「全锥形 NAT」或 UPnP
- 同一局域网内的设备会自动直连，不需要打洞

**Q：提示「网络密码错误」但密码没打错？**

同一网络的所有成员必须用**完全相同**的密码（区分大小写）。
如果服务端重建过状态，旧的 `verify_key` 会失效，需要所有成员重新输入密码。

**Q：Windows 提示「找不到 WebView2Loader.dll」？**

用安装包安装（已内置该 DLL）。如果用的是绿色版 exe，必须把
`wintun.dll` 和 `WebView2Loader.dll` 放在同一目录。

**Q：能改服务器地址吗？**

可以。设置 → 服务器，或用 `--server` 参数。内置的只是默认值。

**Q：多个网络会冲突吗？**

不会。每个网络独立分配 `100.64.X.0/24` 网段和独立的虚拟网卡。

**Q：支持 IPv6 吗？**

服务端和客户端目前走 IPv4。虚拟 IP 固定为 `100.64.0.0/10`（CGNAT 段）。

---

## 免责声明

**请在使用前仔细阅读以下内容。使用本项目即表示你已知悉并同意。**

1. **软件按"现状"提供**，不附带任何明示或暗示的担保，包括但不限于适销性、
   特定用途适用性和不侵权的担保。作者不对使用本软件造成的任何直接或间接损失负责。

2. **合法使用**。本软件是通用的网络组网工具。你应当确保使用行为符合所在国家/地区的
   法律法规以及你所在组织的规定。**不得用于**：
   - 未经授权访问他人计算机系统或网络
   - 绕过网络管控、审查或其他安全措施
   - 传播违法信息、实施网络攻击
   - 任何其他违法用途

3. **自担风险**。组网涉及修改本机路由表、创建虚拟网卡、可能影响现有网络连接。
   在重要环境中使用前请先测试。因配置不当导致的网络中断、数据丢失由使用者自行承担。

4. **服务端运营责任**。如果你部署服务端供他人使用，你是该服务的运营者，
   需自行承担相应的法律责任与合规义务（包括但不限于用户告知、日志留存、
   内容治理等要求）。本项目作者不参与、也不对你的运营行为负责。

5. **无官方服务承诺**。仓库中出现的服务器地址仅作为默认值示例，
   不构成任何服务承诺或 SLA。该地址可能随时变更或停止服务，
   请勿将其用于生产或关键业务。**生产环境请自行部署。**

6. **安全边界**。本项目已尽力实现加密与身份验证，但**没有任何软件是绝对安全的**。
   请阅读上文「安全模型」章节，了解本软件保护了什么、没保护什么。
   高敏感场景请自行做额外的安全评估。

7. **无担保的兼容性**。协议可能随版本演进。跨版本兼容性不作保证，
   升级前请先阅读 CHANGELOG 的「破坏性变更」章节。

8. **贡献与许可**。本项目以 MIT 许可证开源。你可以自由使用、修改、分发，
   但需保留原始版权声明。你对本项目的修改由你自行负责。

---

## 许可证

[MIT License](LICENSE) © 2026 Veyra contributors

第三方组件许可见 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)。

---

## 相关文档

| 文档 | 内容 |
|---|---|
| [docs/zh-CN/QUICK_START.md](docs/zh-CN/QUICK_START.md) | 五分钟上手 |
| [docs/zh-CN/SERVER_DEPLOYMENT.md](docs/zh-CN/SERVER_DEPLOYMENT.md) | 服务端部署详解 |
| [docs/zh-CN/CLIENT_SERVER_CONFIG.md](docs/zh-CN/CLIENT_SERVER_CONFIG.md) | 客户端修改服务器地址 |
| [docs/zh-CN/BUILD.md](docs/zh-CN/BUILD.md) | 从源码构建 |
| [docs/zh-CN/TROUBLESHOOTING.md](docs/zh-CN/TROUBLESHOOTING.md) | 故障排查 |
| [ARCHITECTURE.md](ARCHITECTURE.md) | 架构设计 |
| [CHANGELOG.md](CHANGELOG.md) | 版本变更 |
