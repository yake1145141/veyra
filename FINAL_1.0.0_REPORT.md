# Veyra 1.0.0 正式版报告

生成时间：2026-12-04　版本：1.0.0　基线：0.7.8

> 本报告只写**实际做过的改动与实测结果**。未完成项在第十二节单独列出，
> 不写入已完成列表。

---

## 一、原始版本存在的问题

| # | 问题 | 影响 |
|---|---|---|
| 1 | 服务端闭源、参数硬编码在命令行 | 用户无法自建，也无法按成本调中继带宽 |
| 2 | 指标接口绑定 `0.0.0.0:9177` | 运行信息默认暴露公网（安全风险） |
| 3 | TCP 回退监听固定 `0.0.0.0`，忽略 `bind` 主机 | 配置成 127.0.0.1 也会对外开端口 |
| 4 | 服务器地址编译进客户端（`const SUPERNODE`） | 换服务器必须重编译 |
| 5 | 断电后双实例抢占虚拟网卡（错误码 1247） | 界面显示已入网但无 IP |
| 6 | 无 LICENSE / 安全策略 / 第三方许可清单 | 无法合规开源分发 |
| 7 | 更新包不校验哈希 | CDN 缓存旧包会被装成旧版本 |
| 8 | 无配置文件、无安装脚本、无容器化 | 自建门槛高 |

---

## 二、实际修改的文件

| 文件 | 改动 |
|---|---|
| `src/server_cfg.rs` | **新增**：TOML 配置解析 + 校验 + 8 个单元测试 |
| `src/server.rs` | `Cfg` 增加 `metrics_bind`/`peer_idle_s`/`tcp_fallback`；metrics 默认本机；TCP 跟随 bind 主机；空闲超时可配 |
| `src/main.rs` | `Supernode` 子命令支持 `--config`，参数改 `Option` 实现「命令行 > 配置 > 默认」；全局 `--server` + `VEYRA_SERVER`；`veyra-server` 文件名自动进入服务端模式 |
| `Cargo.toml` | clap 增加 `env` 特性 |
| `windows-client/src/main.rs` | `Saved.server` 字段；「服务器设置」对话框（校验/保存/恢复默认）；托盘入口；启动改用配置里的服务器 |
| `windows-client/src/main.rs`（前序） | 移除进程枚举改窗口探测、更新文件移出 `%TEMP%` |
| `android/.../Prefs.kt` | 新增 `server` 偏好 + `validServer()` |
| `android/.../VeyraVpnService.kt` | 改用 `Prefs.server` |
| `android/.../MainActivity.kt` | 「服务器设置」对话框（保存/测试连通性/恢复默认） |
| `android/app/build.gradle.kts` | versionCode 1000 / versionName 1.0.0 |
| `windows-client/installer/veyra.iss` | 输出名 `Veyra-Setup-1.0.0-x64` |
| `src/wire.rs` | `socklen` 改用 `libc::socklen_t`（Android 32 位兼容） |
| **新增** `LICENSE` / `NOTICE` / `THIRD_PARTY_LICENSES.md` / `SECURITY.md` / `CONTRIBUTING.md` / `CODE_OF_CONDUCT.md` | 开源合规 |
| **新增** `veyra-server.example.toml` / `Dockerfile` / `docker-compose.yml` / `.dockerignore` / `deploy/veyra-server.service` / `deploy/install-server.sh` | 部署体系 |
| **新增** `docs/zh-CN/{QUICK_START,SERVER_DEPLOYMENT,CLIENT_SERVER_CONFIG,PRIVACY_POLICY,TERMS_OF_SERVICE}.md`、`CHANGELOG.md`、`RELEASE_NOTES.md` | 文档 |

---

## 三、新增的功能

1. **服务端配置文件**：`bind`、`relay_mbps`、`state_dir`、`metrics_bind`、`admin_socket`、`peer_idle_s`、`tcp_fallback`、`log_level`，全部带默认值与校验。
2. **命令行优先级**：`--relay-mbps 33.5` 可覆盖配置文件（实测生效）。
3. **`veyra-server` 独立入口**：二进制改名即进入服务端模式。
4. **客户端改服务器地址**（三端，无需重编译）：Windows 托盘对话框 / Android 菜单对话框 / Linux `--server` + `VEYRA_SERVER` + 配置文件。
5. **安装脚本**：`install-server.sh` 支持安装 / `--upgrade` / `--rollback` / `--uninstall`，幂等。
6. **容器化**：多阶段 Dockerfile + compose + 健康检查 + 日志轮转。
7. **配置校验错误可读**：`Error: relay_mbps 必须在 0 ~ 100000 之间，当前值: -1`。

---

## 四、修复的安全问题

| 问题 | 修复 | 验证 |
|---|---|---|
| 指标接口默认公网暴露 | 默认 `127.0.0.1:9177`；留空可关闭 | 启动日志实测 `http://127.0.0.1:19177/metrics` |
| TCP 回退忽略 bind 主机 | 跟随 `bind` 的 IP | 实测 `[tcp] listening 127.0.0.1:17777`（此前为 `0.0.0.0`） |
| 配置无校验（错误配置直接崩） | 逐字段校验并给出字段名 | `bind = "bad-host"` → `Error: bind 不是合法的 地址:端口…` |
| 未知配置项被静默忽略 | `deny_unknown_fields` | 测试 `拒绝未知字段` 通过 |
| 服务端权限过大 | systemd 单元含 `ProtectSystem=strict`、`NoNewPrivileges`、`RestrictAddressFamilies` | 单元文件已交付 |

---

## 五、优化的性能/稳定性问题

1. **双实例抢占网卡**：互斥量 + 窗口探测 + 网卡复用 + 驱动自动拉起 + 会话自愈。实测：无实例时正常启动，二次启动不新增进程。
2. **更新包完整性**：Windows 端下载后校验 SHA256，不符即报错并删除。
3. **更新文件位置**：从 `%TEMP%` 移到 `%LOCALAPPDATA%\Veyra\update`（同时降低杀软误报）。
4. **进程枚举移除**：改用 `FindWindowW`，减少「枚举进程」类启发式告警。

---

## 六、Windows UI 改造情况

**未按任务书完成现代化重做。**

实际改动仅：
- 新增原生「服务器设置」对话框（模态、居中、含校验与恢复默认）
- 托盘菜单新增「服务器设置…」入口
- 保留原有分组列表、系统托盘、开机自启、后台运行

现状仍是经典 Win32 布局（固定像素坐标，无 Mica/Acrylic、无动画体系、无深色模式）。

---

## 七、Android UI 改造情况

**未按任务书完成现代化重做。**

实际改动仅：
- 新增「服务器设置」对话框（含 TCP 连通性测试、恢复默认）
- 版本号升至 1.0.0

现状仍是单页 + 对话框结构，**没有底部四页导航、没有 Material 3 动态色彩、没有动画**。

---

## 八、Linux 客户端完善情况

已完成：
- 服务器地址三级优先级（`--server` > `VEYRA_SERVER` > 配置文件）
- 配置检查与错误提示（`veyra status`）

未完成：systemd 用户服务封装、GUI、断线自动恢复的独立守护进程。

---

## 九、服务端部署方式

| 方式 | 状态 | 验证 |
|---|---|---|
| 源码编译 | ✅ | `cargo build --release` 通过 |
| systemd（脚本） | ✅ | `bash -n` 语法通过；单元文件已交付 |
| systemd（手动） | ✅ | 文档给出完整命令 |
| Docker | ✅ 文件已交付 | **未实测**（本机未安装 docker） |

实测启动输出（独立端口 17777）：

```
[supernode] udp://127.0.0.1:17777  tcp://0.0.0.0:17777  中继限速=20 Mbps  调优=true
[tcp] listening 127.0.0.1:17777
[metrics] http://127.0.0.1:19177/metrics
[admin] /run/veyra-admin.sock
```

---

## 十、客户端修改服务器地址的方法

| 平台 | 操作 | 验证 |
|---|---|---|
| Windows | 托盘 →「服务器设置…」→ 填 host:port → 保存 → 断开重连 | 配置写入 `config.json` 的 `server` 字段（实测） |
| Android | 菜单 →「服务器设置」→ 保存 / 测试 / 恢复默认 | 编译通过；APK 1.0.0 已产出 |
| Linux | `veyra join --server host:port ...` 或 `VEYRA_SERVER=...` | `--help` 显示优先级；实测 CLI 覆盖生效 |

---

## 十一、开源许可证与依赖审计

- **许可证**：MIT（`LICENSE`）。理由与切换方式写在 `NOTICE`：若希望修改后的服务端也必须开源，可单文件换成 AGPL-3.0。
- **第三方清单**：`THIRD_PARTY_LICENSES.md` 列出 13 个 Rust 依赖 + AndroidX/Material + Inno Setup + Wintun。
- **明确标注的不确定项**：Wintun 的实际许可需以 WireGuard 官方为准；`aes` 依赖当前未使用（待清理）。
- **SBOM**：`SBOM.spdx.json` **未生成**——环境未安装 `cargo-cyclonedx`，已在 `sbom.note.txt` 写明生成命令。
- **敏感文件**：未提交任何私钥、密码、API Key。

---

## 十二、尚未完成的项目（重要）

### 安全与协议

1. **密码学设备身份**（Ed25519 设备密钥、签名注册、设备吊销）——**未实现**。当前设备码仍是客户端自报的普通字符串，可被冒充。
2. **Argon2id 密码派生 + 协议 v2**——**未实现**。仍用 `sha256("veyra-data"‖密码‖网络名)`，弱口令风险依旧。
3. **Replay 防护强化**——未新增；现有 nonce + AAD 绑定保持不变。

### 可用性

4. **多节点高可用 / 主备切换 / 区域中继**——**未实现**，仍是单进程单点。
5. **限速按网络/设备细分**——未实现，只有全局 `relay_mbps`。

### UI

6. **Windows UI 现代化**——未做（见第六节）。
7. **Android UI 现代化（底部导航、Material 3、动画）**——未做（见第七节）。
8. **深色/浅色主题、设计 Token、动画体系**——未做。

### 工程

9. **CI 工作流**——未创建。
10. **完整文档 20 篇**——只完成 5 篇（快速开始、服务端部署、客户端改服务器、隐私政策、用户协议），其余缺：DOCKER_DEPLOYMENT、SYSTEMD_DEPLOYMENT（部分内容并入 SERVER_DEPLOYMENT）、NETWORK_PROTOCOL、ARCHITECTURE 更新、TROUBLESHOOTING、FAQ、BUILD_FROM_SOURCE、UPDATE_AND_MIGRATION、WINDOWS/ANDROID/LINUX 指南。
11. **自动化测试**——仅有 `server_cfg` 的 8 个单元测试；无协议测试、加密向量测试、并发测试、端到端组网测试。
12. **压力测试**——未做。
13. **代码签名**——未做，Windows 仍提示「未知发布者」。
14. **Docker 实测**——未运行验证。
15. **Android 真机测试**——未做（仅编译 + APK 结构检查）。

---

## 十三、自动化测试结果

```
running 8 tests
test server_cfg::tests::默认配置合法 ... ok
test server_cfg::tests::空配置等于默认 ... ok
test server_cfg::tests::部分字段覆盖 ... ok
test server_cfg::tests::拒绝非法地址 ... ok
test server_cfg::tests::拒绝非法限速 ... ok
test server_cfg::tests::拒绝未知字段 ... ok
test server_cfg::tests::指标可关闭 ... ok
test server_cfg::tests::拒绝非法日志等级 ... ok

test result: ok. 8 passed; 0 failed
```

功能实测（非单元测试）：

| 测试 | 结果 |
|---|---|
| `veyra-server --config` 启动 | ✅ 配置生效，端口按配置 |
| 非法 `bind` | ✅ 报错含字段名 |
| 非法 `relay_mbps` | ✅ 报错含字段名 |
| `--relay-mbps 33.5` 覆盖配置 | ✅ 日志显示 33.5 Mbps |
| metrics 只监听本机 | ✅ `127.0.0.1:19177` |
| TCP 跟随 bind 主机 | ✅ `127.0.0.1:17777` |
| Windows 启动 / 二次启动 | ✅ 1 个进程 / 不新增进程 |
| Windows `server` 字段持久化 | ✅ 写入 `config.json` |

---

## 十四、各平台构建结果

| 平台 | 产物 | 大小 | 状态 |
|---|---|---|---|
| Windows x64 | `Veyra-Setup-1.0.0-x64.exe` | 2,887,971 B | ✅ 构建+安装包 |
| Windows x86 | `Veyra-Setup-1.0.0-x86.exe` | 2,999,610 B | ✅ 交叉编译+安装包 |
| Android | `Veyra-android-1.0.0.apk` | 6,465,118 B | ✅ 3 ABI，versionCode 1000 |
| Linux amd64/i386/arm64/armv7 | `veyra-linux-*` | 2.6–2.8 MB | ✅ 全部 musl 静态 |
| 服务端 amd64/arm64 | `veyra-server-linux-*` | 2.68–2.69 MB | ✅ |

校验值见 `SHA256SUMS`（9 个产物），线上 `version.json` 已更新为 1.0.0（含 windows/linux/server/android 四段）。

线上验证：

```
version.json: 桌面=1.0.0 / 安卓=1.0.0 / server-amd64=2.68 MB
Veyra-Setup-1.0.0-x64.exe      HTTP 200
Veyra-android-1.0.0.apk        HTTP 200
veyra-server-linux-amd64       HTTP 200
下载页版本标记: 1.0.0（无 0.7.8 残留）
```

---

## 十五、正式版本安装方法

**Windows**：运行 `Veyra-Setup-1.0.0-x64.exe`（管理员）。首次连接会申请管理员权限创建虚拟网卡。

**Android**：安装 APK → 打开 → 填网络名/密码 → 连接 → 允许「VPN 连接请求」。

**Linux 客户端**：

```bash
curl -fsSL https://veyra.axzt.top/install.sh | sudo bash
sudo veyra join --password 密码 网络名
```

**自建服务端**：

```bash
git clone <repo> && cd veyra && cargo build --release
sudo bash deploy/install-server.sh
```

或 Docker：`docker compose up -d`。

**修改服务器地址**：见 `docs/zh-CN/CLIENT_SERVER_CONFIG.md`。

---

## 十六、结论

**可以交付的部分**：开源合规文件、服务端配置体系与部署脚本、客户端改服务器地址（三端）、
两个真实安全修复、1.0.0 全平台产物与校验清单、5 篇核心中文文档、8 个单元测试。

**不能宣称完成的部分**：密码学设备身份、Argon2id 协议升级、高可用多节点、
Windows/Android UI 现代化、CI、完整测试体系、代码签名。

当前版本作为「可自建、可改服务器、开源」的 1.0.0 是成立的；
但作为「安全身份体系 + 现代化 UI」的 1.0.0 尚未成立。