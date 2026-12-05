# Veyra

> 输入**网络名 + 密码**就能把多台电脑组成一个虚拟局域网。服务端完全开源、可自托管，
> 客户端可随时改服务器地址，**不需要重新编译**。不依赖任何第三方服务器。
>
> 数据面端到端加密（ChaCha20-Poly1305）：中继节点只转发密文，**无法解密你的流量**。

```
  ┌────────────┐   UDP 打洞直连 / TCP 回退 / 服务端中继   ┌────────────┐
  │ Linux 节点 │ ◀────────────────────────────────────▶ │  Windows   │
  │100.64.0.2  │                                        │100.64.0.3  │
  └─────┬──────┘                                        └─────┬──────┘
        │        注册/心跳(JSON) + 中继(RV 密文帧)              │
        └──────────────────▶ ┌─────────────┐ ◀────────────────┘
                             │   服务端     │  udp+tcp:7777
                             │ (可自托管)   │
                             └─────────────┘
```

## 特性

* **两种模式**：`l2`（TAP，以太网帧）/ `l3`（TUN / Wintun，IP 包），可互相通信
* **三档链路**：UDP 打洞直连 → TCP 回退 → 服务端中继，自动选路与回落
* **加密**：ChaCha20-Poly1305，密钥由 `Argon2id` + `HKDF-SHA256` 派生
* **零配置**：虚拟 IP 自动分配，长期绑定设备
* **设备身份**：Ed25519 签名注册，设备码由公钥派生，无法冒用
* **服务端零知识**：只保存 `verify_key`，**永远拿不到 `data_key`**
* **跨平台**：服务端 + Linux 客户端（TAP/TUN）+ Windows 客户端（Wintun）+ Android

## 快速开始

### 1. 部署服务端

```bash
# 一键安装（会校验 SHA256）
curl -fsSL https://你的域名/install.sh | sudo bash
sudo systemctl enable --now veyra-server

# 或者 Docker
docker compose up -d
```

⚠️ **必须放通 7777/udp**。只放 TCP 会导致客户端能注册但打洞全部失败。

详见 [docs/zh-CN/SERVER_DEPLOYMENT.md](docs/zh-CN/SERVER_DEPLOYMENT.md)。

### 2. 客户端加入网络

**Linux：**

```bash
veyra join 我的网络 --password '强密码' --supernode 你的服务器:7777
```

**Windows / Android：** 在「服务器设置」里填 `host:port`，然后输入网络名与密码。
改地址不需要重新编译。

### 3. 查看状态

```bash
veyra status          # 状态与对端
veyra peers           # 只列对端
veyra ping 100.64.0.3 # 测延迟
```

## 常用命令

| 命令 | 说明 |
|------|------|
| `veyra join <网络名> --password <密码>` | 创建或加入网络 |
| `veyra leave [网络名]` | 退出网络（不填则退出全部） |
| `veyra status` | 查看状态与对端 |
| `veyra peers` | 只列对端 |
| `veyra ping <虚拟IP>` | 测延迟 |
| `veyra kick <设备码>` | 房主踢人（同时吊销身份） |
| `veyra unban <设备码>` | 房主解封 |
| `veyra rename <名字>` | 改自己的显示名 |
| `veyra device` | 查看本机设备码 |
| `veyra cleanup` | 清理残留网卡与 socket |
| `veyra selftest` | 协议自检 |
| `veyra upgrade [--check]` | 检查/安装更新 |
| `veyra supernode --config <文件>` | 启动服务端 |
| `veyra admin <nets\|devices\|revoke\|...>` | 服务端本机管理（需 root） |

服务器地址优先级：`--supernode` > `--server` > 环境变量 `VEYRA_SERVER` > 配置文件 > 内置默认。

**内置默认是 `38.175.202.200:7777`。** 这是**默认值而不是唯一选项**：

* 用户可以用上面任何一种方式覆盖它，不需要重新编译；
* 自托管部署方改 `src/main.rs` 的 `DEFAULT_SUP`（以及 Windows 端的
  `DEFAULT_SERVER`、Android 端的 `SUPERNODE`）一处即可换成自己的地址；
* 客户端不会把地址写死到无法修改。

自动更新则**没有**内置站点：设置 `VEYRA_UPDATE_BASE` 才会检查更新。

## 安全模型

**保护了什么：**

* 数据面端到端加密，中继节点只见密文
* **前向保密**：X25519 临时密钥交换 + HKDF，会话密钥每次不同，
  密码事后泄露也解不开已结束的会话。Windows 与 Linux 客户端均已接入，
  握手完成后数据面即改用会话密钥（界面会显示是否真的在用）
* **服务端身份验证**：Ed25519 公钥指纹固定（TOFU），指纹变化即拒绝连接。
  两个客户端都已接入
* 设备身份用 Ed25519 签名，抓包无法重放（nonce 一次性 + ±120 秒时间窗）
* 服务端只有 `verify_key`，被攻陷也解不开流量
* **状态文件完整性**：HMAC 签名，加载时不匹配即拒绝启动
* Windows 用 DPAPI、Android 用 Keystore 保护私钥

**没保护什么（如实说明）：**

* **前向保密尚未覆盖 Android 客户端**：Android 仍用长期密钥
* **前向保密只对「已完成握手的对端」生效**：与旧客户端通信时自动回落到
  长期密钥，否则会直接断连。总览页会显示当前有几个对端真正在用会话密钥
* **TOFU 的首次连接**仍可能被中间人欺骗，需带外核对指纹
* **控制面明文**：网络名、设备码、显示名明文传输，不要放敏感信息
* **Linux 私钥仅 0600 文件权限**，不防 root
* **状态完整性不防 root**（同一权限域内无法自证）
* **无多节点高可用**：单服务端故障即全网不可用

完整说明见 [docs/zh-CN/SECURITY_MODEL.md](docs/zh-CN/SECURITY_MODEL.md)。

## 从源码构建

```bash
# 服务端 + Linux 客户端（同一二进制）
cargo build --release -p veyra

# Windows 客户端（Tauri 2 + Vue 3，需要 Node.js）
cd windows-client && npm install && npx tauri build --bundles nsis

# 核心测试（108 个）
cargo test -p veyra-core
```

详见 [docs/zh-CN/BUILD.md](docs/zh-CN/BUILD.md)。

## 目录结构

```
core/              共享核心（veyra-core）：KDF、身份、认证、前向保密、服务端身份
src/main.rs        CLI 入口：join / status / supernode / admin ...
src/server.rs      服务端：会合、中继、注册、限流、管理接口
src/client.rs      Linux 客户端：poll 循环、L2/L3、三路链路
src/wire.rs        帧编解码 + AEAD
src/tap.rs         TAP(L2) / TUN(L3)
src/server_cfg.rs  服务端配置加载与校验
windows-client/    Windows 客户端（Tauri 2 + Vue 3）
  src-tauri/       Rust 后端：引擎、Wintun、命令层、事件桥
  src/             Vue 3 前端：设计令牌、组件、六个页面
android/           Android 客户端（Kotlin UI + JNI 核心 + VpnService）
deploy/            systemd 单元、Caddyfile、运维脚本
docs/zh-CN/        中文文档
```

## 文档

| 文档 | 内容 |
|------|------|
| [QUICK_START.md](docs/zh-CN/QUICK_START.md) | 五分钟上手 |
| [SERVER_DEPLOYMENT.md](docs/zh-CN/SERVER_DEPLOYMENT.md) | 服务端部署与运维 |
| [DOCKER_DEPLOY.md](docs/zh-CN/DOCKER_DEPLOY.md) | Docker 部署 |
| [CLIENT_SERVER_CONFIG.md](docs/zh-CN/CLIENT_SERVER_CONFIG.md) | 客户端服务器地址配置 |
| [ARCHITECTURE.md](docs/zh-CN/ARCHITECTURE.md) | 架构与设计取舍 |
| [SECURITY_MODEL.md](docs/zh-CN/SECURITY_MODEL.md) | 安全模型与已知限制 |
| [NETWORK_PROTOCOL.md](docs/zh-CN/NETWORK_PROTOCOL.md) | 线协议说明 |
| [BUILD.md](docs/zh-CN/BUILD.md) | 从源码构建 |
| [TROUBLESHOOTING.md](docs/zh-CN/TROUBLESHOOTING.md) | 故障排查 |
| [UNINSTALL.md](docs/zh-CN/UNINSTALL.md) | 卸载 |
| [RELEASE.md](docs/zh-CN/RELEASE.md) | 发布流程（维护者） |

## 状态

| 能力 | 状态 |
|------|------|
| L2 TAP + 广播/组播 | ✅ |
| L3 TUN / Wintun | ✅ |
| L2 ↔ L3 互通 | ✅ |
| 打洞直连 + 中继回落 | ✅ |
| TCP 回退 | ✅ |
| Argon2id + HKDF 密钥派生 | ✅ |
| Ed25519 设备身份 + 吊销 | ✅ |
| 服务端可自建 + 配置校验 | ✅ |
| 客户端可改服务器地址 | ✅ |
| 容量限制 + 限流 | ✅ |
| CI（Linux/Windows/Android） | ✅ 配置就绪 |
| 多节点高可用 | ❌ 未实现 |
| 前向保密 | ❌ 未实现 |
| Linux 预编译包 | ❌ 需在 Linux 构建 |
| Android 发布签名 | ❌ 当前为 debug 签名 |

完整的未完成清单见 [CHANGELOG.md](CHANGELOG.md) 与
[FINAL_1.0.0_REPORT.md](FINAL_1.0.0_REPORT.md)。

## 许可

MIT，见 [LICENSE](LICENSE)。第三方组件见
[THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)。

本项目与任何商业虚拟局域网产品无关，不含任何第三方产品的代码或逆向工程产物。
