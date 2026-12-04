# Veyra 运维手册

本文面向部署和运维 Veyra 服务端的人。日常使用请先看
[QUICK_START.md](docs/zh-CN/QUICK_START.md)。

## 一、安装

### 服务端

```bash
curl -fsSL https://你的域名/install.sh | sudo bash
sudo systemctl enable --now veyra-server
```

脚本会校验 SHA256、创建 `veyra` 系统用户、生成配置（已存在则不覆盖）、
安装 systemd 单元。

### 客户端

| 平台 | 方式 |
|------|------|
| Linux | 同上，加 `--client` 参数 |
| Windows | 下载 `veyra-win-x64.exe`，放在含 `wintun.dll` 的目录，以管理员运行 |
| Android | 安装 APK |

详见 [docs/zh-CN/BUILD.md](docs/zh-CN/BUILD.md)（从源码构建）与
[docs/zh-CN/DOCKER_DEPLOY.md](docs/zh-CN/DOCKER_DEPLOY.md)（Docker）。

## 二、基本概念

1. 填 **网络名** + **网络密码** → 创建或加入网络
2. 第一个用这个名字+密码进来的人自动成为 **房主**
3. 其他人用**同样的网络名 + 密码**加入即可互相看到、互相 ping
4. 每人自动分到 `100.64.X.Y` 虚拟 IP，与**设备码**（`VY-XXXX-XXXX`）长期绑定
5. 房主可「踢出网络」；1.0.0 起踢出会**同时吊销设备身份**，换设备码也无法绕回

**链路选择**：默认尝试打洞直连（界面显示「直连」）；打洞不通自动走中继
（显示「中继」，受 `relay_mbps` 限速）。

## 三、Windows 客户端

```
┌──────────────────────────────────────────────────────────┐
│ Veyra   设备码：VY-XXXX-XXXX   名字：DESKTOP  [改名]       │
├──────────────────────────────────────────────────────────┤
│ 网络：mynet   我的虚拟 IP：100.64.0.3   我是房主   [断开]  │
│ 网络中的设备：2                                            │
│  虚拟 IP      名字     设备码        延迟   链路   身份    │
│  100.64.0.2  nodeA   VY-AAAA-1111  12 ms  直连   成员     │
│  100.64.0.4  laptop  VY-BBBB-2222  43 ms  中继   成员     │
└──────────────────────────────────────────────────────────┘
右键某个 IP：复制 IP / 测延迟 / 踢出网络（仅房主）
```

* 无控制台窗口（GUI 程序）
* 设备身份保存在 `%APPDATA%\Veyra\identity.bin`（DPAPI 加密，绑定当前用户账户）
* 配置保存在 `%APPDATA%\Veyra\config.json`
* 服务器地址在「服务器设置」里改，**不需要重新编译**
* 启动参数（自动化用）：`veyra-win.exe --net 网络名 --pass 密码 --server IP:7777`

## 四、Linux 客户端命令

```bash
veyra                                       # 帮助
veyra join <网络名> --password <密码>        # 创建/加入网络（默认三层 L3）
veyra join <网络名> --password <密码> --l2   # 二层模式（广播/ARP 更完整）
veyra status                                # 设备码/IP/是否房主 + 对端表
veyra peers                                 # 只列对端
veyra ping 100.64.0.4                       # 测某台设备延迟
veyra kick VY-AAAA-1111                     # 房主踢人（同时吊销）
veyra unban VY-AAAA-1111                    # 房主解封（同时解除吊销）
veyra rename 我的电脑                        # 改自己的名字
veyra device                                # 查看本机设备码
veyra leave                                 # 退出网络
veyra cleanup                               # 清理残留网卡与 socket
veyra selftest                              # 协议自检
```

后台常驻（systemd）：

```bash
sudo cp deploy/veyra-client.service /etc/systemd/system/
# 编辑 /etc/veyra/client.env 填入网络名、密码、服务器地址
sudo systemctl enable --now veyra-client
```

## 五、服务端配置

配置文件默认 `/etc/veyra/server.toml`，完整示例见 `veyra-server.example.toml`。

```toml
bind = "0.0.0.0:7777"
tcp_fallback = true
state_dir = "/var/lib/veyra"

relay_mbps = 20.0            # 全局中继限速，0 = 只做信令
relay_mbps_per_peer = 0.0    # 每设备独立限速，0 = 用全局值
relay_burst_s = 0.1          # 令牌桶容量（秒）

metrics_bind = "127.0.0.1:9177"          # 仅本机
admin_socket = "/run/veyra/admin.sock"   # 仅本机

peer_idle_s = 15
max_peers = 10000
max_devices_per_net = 253
max_networks = 65536
max_packet_bytes = 2048
reg_per_min = 120
max_conns_per_ip = 64
log_level = "info"
```

配置写错会**拒绝启动并指出字段名**，不会静默使用默认值。

优先级：命令行参数 > 配置文件 > 内置默认。

## 六、防火墙

**必须放通 UDP。**

```bash
sudo ufw allow 7777/udp
sudo ufw allow 7777/tcp     # 可选，UDP 被封锁时的回退
```

云厂商安全组同样要单独放通 `7777/udp`。

**不要暴露** `9177`（指标）与管理 socket。它们默认只绑本机。

⚠️ Caddy / Nginx 只能代理 HTTP（官网、下载页）。**组网端口 7777/udp 必须直接暴露**，
不能用 HTTP 反代代替。

## 七、状态查看与日志

```bash
systemctl status veyra-server
journalctl -u veyra-server -f
curl -s 127.0.0.1:9177/metrics | python3 -m json.tool
```

指标字段：

```json
{"networks":3,"peers":12,"relayed":1048576,"dropped_rate":42,
 "regs":8801,"rejected":3,"uptime_s":86400}
```

`rejected` 持续增长可能意味着有人在爆破网络密码。

## 八、管理接口

Unix socket `/run/veyra/admin.sock`，权限 `0600`，一行一个 JSON：

```bash
SOCK=/run/veyra/admin.sock

echo '{"cmd":"nets"}'      | sudo socat - UNIX-CONNECT:$SOCK   # 网络与在线设备
echo '{"cmd":"devices","net":"mynet"}' | sudo socat - UNIX-CONNECT:$SOCK
echo '{"cmd":"revoke","net":"mynet","device":"VY-XXXX-XXXX"}' | sudo socat - UNIX-CONNECT:$SOCK
echo '{"cmd":"reauthorize","net":"mynet","device":"VY-XXXX-XXXX"}' | sudo socat - UNIX-CONNECT:$SOCK
echo '{"cmd":"ban","net":"mynet","device":"VY-XXXX-XXXX"}'   | sudo socat - UNIX-CONNECT:$SOCK
echo '{"cmd":"unban","net":"mynet","device":"VY-XXXX-XXXX"}' | sudo socat - UNIX-CONNECT:$SOCK
```

也可以用 CLI 封装：

```bash
sudo veyra admin nets
sudo veyra admin devices --net mynet
sudo veyra admin revoke --net mynet --device VY-XXXX-XXXX
```

**吊销 vs 封禁**：

* **封禁（ban）**：按设备码。换身份即可回来。
* **吊销（revoke）**：按 Ed25519 公钥。必须房主重新授权，绕不过去。用于设备丢失。

## 九、密钥与安全

* 数据面 ChaCha20-Poly1305，每帧随机 nonce，AAD 绑定 `kind || 源节点ID`
* 服务端**只保存 `verify_key`**，没有 `data_key`，看不到明文
* 设备身份为 Ed25519，注册报文签名覆盖网络名、设备码、公钥、时间戳、nonce
* 私钥存储：Windows 用 DPAPI、Android 用 Keystore、Linux 用 `0600` 文件

⚠️ **Linux 上私钥没有系统级保护**，能读该文件的进程都能冒充这台设备。
建议：专用账号运行、全盘加密。

完整说明见 [docs/zh-CN/SECURITY_MODEL.md](docs/zh-CN/SECURITY_MODEL.md)。

## 十、备份与恢复

只需备份状态目录：

```bash
sudo tar czf veyra-state-$(date +%F).tar.gz -C /var/lib veyra
# 恢复：停服务 → 解压回 /var/lib → 启动
```

⚠️ 状态目录含各网络的 `verify_key`。**备份文件必须加密保存。**

## 十一、升级

```bash
sudo tar czf /root/veyra-state-$(date +%F).tar.gz -C /var/lib veyra
sudo systemctl stop veyra-server
sudo install -m 0755 veyra-linux-amd64 /usr/local/bin/veyra
sudo systemctl start veyra-server
```

状态格式向前兼容，不需要迁移数据。

⚠️ **1.0.0 是破坏性更新**：协议从 v1 升到 v2，0.7.8 客户端会收到
`upgrade_required` 并停止重试。**先升级服务端，再逐个升级客户端。**

## 十二、排障

### 客户端连不上

1. `systemctl status veyra-server` 是否 active
2. 服务器本机 `ss -lunp | grep 7777` 是否在监听
3. 从客户端 `nc -u <服务器IP> 7777` 是否通（很多云厂商安全组默认全封）
4. 客户端配置的服务器地址是否与本机一致
5. 服务端日志里有没有 `rejected`（密码错误会表现为注册被拒）

### 能连上但看不到其他人

最可能是 **UDP 没放通**。或服务端 `relay_mbps = 0`（只做信令，不转发数据）。

### 一直显示「正在连接」

检查系统时钟。服务端只接受 ±120 秒内的时间戳，偏差过大会被拒（`clock_skew`）。

```bash
sudo timedatectl set-ntp true
```

### `TUNSETIFF 失败 / Device or resource busy`

上一个实例没退干净：

```bash
sudo veyra cleanup
sudo ip link del veyra0
```

完整排障见 [docs/zh-CN/TROUBLESHOOTING.md](docs/zh-CN/TROUBLESHOOTING.md)。

## 十三、支持架构

| `uname -m` | 产物 |
|---|---|
| `x86_64` / `amd64` | `veyra-linux-amd64` |
| `aarch64` / `arm64` | `veyra-linux-arm64` |
| `i386` / `i686` | ⚠️ 未提供预编译包 |
| `armv7l` / `armv6l` / `armhf` | ⚠️ 未提供预编译包 |

32 位目标未在 CI 中验证，因此**不宣称支持**。构建方法见
[docs/zh-CN/BUILD.md](docs/zh-CN/BUILD.md)。

## 十四、卸载

见 [docs/zh-CN/UNINSTALL.md](docs/zh-CN/UNINSTALL.md)。
