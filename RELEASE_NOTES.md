# Veyra 1.1.0 发行说明

## 这是一个破坏性更新

**1.0.0 与 0.7.x 不互通。** 协议版本从 1 升到 2，密钥派生算法与设备身份机制都
变了。升级前请阅读本节的顺序说明。

### 升级顺序

1. **先升级服务端**（或先部署一台 1.0.0 服务端）
2. **再逐个升级客户端**

老客户端（0.7.8）连接 1.0.0 服务端时会收到明确提示：

```
客户端版本过旧，请升级（upgrade_required）
```

并**停止重试**——不会出现「一直显示连接中但不知道原因」的情况。

### 升级后需要重新加入网络

因为设备身份从「随机字符串」变成了「Ed25519 公钥」，所有设备在升级后都是
**新设备**，需要重新加入网络。房主需要为每个成员重新授权。

这是安全改进的必要代价：旧的设备码可以被任何人复制冒用，无法作为可信身份。

## 主要变化

### 1. 密钥派生彻底重做

| | 0.7.8 | 1.0.0 |
|---|---|---|
| 算法 | 单轮 SHA256 | Argon2id (m=19MiB, t=2, p=1) |
| 盐 | 无 | 16 字节随机盐，服务端下发 |
| 域分离 | 前缀不同 | HKDF-SHA256 独立派生 |

**为什么重要**：旧方案下，相同「网络名 + 密码」在任何部署中派生出完全相同的密钥，
且单轮 SHA256 让 GPU 每秒可尝试数十亿次口令。新方案下，每次网络创建都有独立盐，
且单次派生需要 19 MiB 内存，把离线爆破的性价比压到极低。

### 2. 设备身份改为密码学身份

每台设备持有 Ed25519 长期密钥。注册时对
`(版本, 网络名, 设备码, 公钥, 时间戳, nonce)` 签名，服务端验签并绑定公钥。

效果：

* 抓到设备码**不能**冒充该设备（没有私钥签不出有效报文）
* 「踢人」现在会**同时吊销公钥**，换设备码绕不过去
* 支持「解除吊销」——设备找回后可由房主恢复

### 3. 私钥受系统级保护

| 平台 | 机制 |
|------|------|
| Windows | DPAPI——绑定当前用户账户，拷到其他机器无法解密 |
| Android | Android Keystore——密钥材料由 TEE/StrongBox 持有，不可导出 |
| Linux | `0600` 文件（**已知降级，不防 root**） |

Linux 的限制已在 `SECURITY.md` 与 `docs/zh-CN/SECURITY_MODEL.md` 中明确披露。

### 4. 服务端可自建且配置完整

新增 12 个可配置项，全部有默认值并在启动时校验：

```toml
max_peers = 10000
max_devices_per_net = 253
max_networks = 65536
max_packet_bytes = 2048
reg_per_min = 120
max_conns_per_ip = 64
relay_mbps_per_peer = 0.0
relay_burst_s = 0.1
```

配置写错会**拒绝启动并指出字段名**，不会静默使用默认值。

### 5. 安全加固

* 指标接口默认从 `0.0.0.0:9177` 改为 `127.0.0.1:9177`，不再默认暴露公网
* TCP 回退监听跟随 `bind` 的主机地址（此前固定 `0.0.0.0`）
* 超长 UDP 包在分配内存前丢弃
* 每 IP 注册限流，挡住注册风暴与密码爆破
* 每 IP TCP 连接上限，防止线程耗尽

### 6. 部署更简单

* `install.sh` 强制校验 SHA256，校验失败即中止（不会安装未校验的二进制）
* `Dockerfile` 多阶段构建，非 root、只读根文件系统、丢弃全部 capability
* systemd 单元修正：`veyra-client.service` 原来引用了不存在的 `up` 子命令，
  根本无法启动
* 三个 unit 都加了完整沙箱选项

## 产物

| 平台 | 文件 | 状态 |
|------|------|------|
| Windows x64 安装包 | `Veyra_1.1.0_x64-setup.exe` | ✅ 已构建（NSIS，2.03 MB，**含 wintun.dll**） |
| Windows x64 绿色版 | `veyra-win-x64.exe` | ✅ 已构建（需同目录放 `wintun.dll` + `WebView2Loader.dll`） |
| Windows x86 | `veyra-win-x86.exe` | ⚠️ 本机缺 i686 工具链，由 CI 产出 |
| Android | `veyra-android-1.1.0.apk` | ✅ 已构建（**发布签名**） |
| Linux amd64 | `veyra-linux-amd64` | ✅ 已构建（**musl 静态**，2,113,200 字节） |
| Linux arm64 | `veyra-linux-arm64` | ✅ 已构建（**musl 静态**，1,738,968 字节） |
| 服务端 | 与 Linux 客户端同一二进制 | ✅ 使用 `veyra supernode` 启动 |

**Windows 客户端已完全重写**为 Tauri 2 + Vue 3，界面与旧版完全不同。
旧版 `veyra-win.exe` 被 `veyra-desktop.exe` 取代，安装包从 Inno Setup 换成 NSIS。
**建议先卸载旧版再安装新版**（两者默认装到同一目录，文件不会互相覆盖但会共存）。
旧配置文件 `%APPDATA%\Veyra\config.json` 可直接复用。

校验：`sha256sum -c SHA256SUMS --ignore-missing`

**为什么 Linux 产物是静态的**：用 musl 目标静态链接，`ldd` 显示
「not a dynamic executable」。这样同一个二进制在 Debian / CentOS / Alpine
上都能直接跑，不挑发行版 glibc 版本。

构建方法见 `docs/zh-CN/BUILD.md`。

## 已知限制

这些是**明确没有做到**的，不是「以后会做」的模糊承诺：

1. **前向保密未覆盖 Windows / Android 客户端**。核心实现（X25519 + HKDF）
   已完成并通过 13 个测试，Linux 客户端与服务端已接入；两个图形客户端
   仍在用长期 `data_key`。
2. **TOFU 的首次连接仍可能被中间人欺骗**。客户端会固定服务端指纹并在后续
   连接中比对，但首次仍需带外核对指纹才能排除风险。
3. **控制面明文**。网络名、设备码、显示名以 JSON 明文发送。**不要在其中放敏感信息。**
4. **多节点高可用未实现**。单服务端故障即全网不可用。
5. **状态完整性不防 root**。状态文件已 HMAC 签名，但 root 能同时读身份文件，
   仍可篡改并重算 MAC。
6. **Windows exe 未做代码签名**（需购买证书）。
7. **Linux 私钥仅文件权限保护**，不防 root。
8. **未上架应用商店**，Docker 镜像未推送到公共 registry。

完整清单见 `CHANGELOG.md` 的「未完成」一节与 `FINAL_1.0.0_REPORT.md`。

## 从源码构建

```bash
# Linux 服务端 + 客户端
cargo build --release -p veyra

# Windows 客户端
cargo build --release -p veyra-win

# 测试
cargo test -p veyra-core        # 71 个测试
```

详见 `docs/zh-CN/BUILD.md`。

## 快速开始

### 自建服务端

```bash
curl -fsSL https://你的域名/install.sh | sudo bash
sudo systemctl enable --now veyra-server
```

⚠️ 别忘了放通 **7777/udp**。只放 TCP 会导致客户端能注册但打洞全部失败。

### 客户端连接

```bash
veyra join 我的网络 --password '强密码' --supernode 你的服务器:7777
```

Windows / Android 客户端在「服务器设置」里填地址即可，**不需要重新编译**。

## 反馈

* 问题与建议：[GitHub Issues](https://github.com/veyra/veyra/issues)
* 安全漏洞：**不要**开公开 issue，见 `SECURITY.md`
