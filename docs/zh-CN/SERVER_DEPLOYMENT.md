## 官网 HTTPS 证书

CDN 回源若走 HTTPS，源站必须能提供证书，否则 CDN 会返回
521 Origin Down（连得上端口但 TLS 握手失败，现象与源站宕机一样）。

把证书放到 /etc/nginx/certs/：

`
/etc/nginx/certs/fullchain.pem   644  root:root
/etc/nginx/certs/privkey.pem     600  root:root
`

确认证书与私钥配对：

`ash
openssl x509 -noout -modulus -in /etc/nginx/certs/fullchain.pem | openssl md5
openssl rsa  -noout -modulus -in /etc/nginx/certs/privkey.pem   | openssl md5
# 两行必须相同
`

nginx 需要**同时**监听 80 与 443：CDN 会两个都试，只开 80 时
走 HTTPS 回源就会 521。仓库里的 deploy/nginx-veyra-site.conf 只含 80，
启用 HTTPS 时再加一份 443 的 server 块（见 deploy/nginx-veyra-ssl.conf）。

验证：

`ash
echo | openssl s_client -connect 127.0.0.1:443 -servername veyra.axzt.top 2>&1 \
  | grep -E 'subject=|Verify return code'
# 期望：subject=CN = *.axzt.top  /  Verify return code: 0 (ok)
`

# 服务端部署

本文是**可以照着操作**的教程。所有端口均以源码为准：
UDP/TCP **7777** 为组网端口，指标默认 `127.0.0.1:9177`，管理接口为本地 Unix socket。

## 1. 工作原理

服务端（supernode）只做两件事：

1. **会合**：接收客户端注册，分配虚拟 IP，把成员列表发给同一网络的设备
2. **中继**：两台设备打洞失败时，转发它们之间的**加密**数据

服务端**无法解密**虚拟网络内的流量（密钥由网络名+密码在客户端派生）。

## 2. 要求

| 项目 | 要求 |
|---|---|
| 系统 | Ubuntu 22.04 / 24.04，Debian 12 / 13，其他 systemd 发行版亦可 |
| 架构 | x86_64 或 arm64 |
| 内存 | 1000 个网络 / 数千设备约 200 MB 起 |
| 带宽 | **中继流量是主要成本**；打洞成功的连接不占用服务器带宽 |
| 网络 | 需要**公网 IP 且 UDP 7777 可达**（不能用 HTTP 反代替代） |

## 3. 从源码编译

```bash
# 安装 Rust
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source ~/.cargo/env

git clone https://github.com/veyra/veyra.git
cd veyra
cargo build --release
# 产物：target/release/veyra
```

## 4. 一键安装（推荐）

```bash
cd veyra
sudo bash deploy/install-server.sh
```

脚本做的事（**幂等**，可重复执行）：

1. 创建系统用户 `veyra` 与目录 `/var/lib/veyra`
2. 生成 `/etc/veyra/server.toml`（已存在则保留）
3. 安装二进制到 `/usr/local/bin/veyra-server`
4. 写入 systemd 单元并 `enable --now`
5. 启动后自检，失败则打印日志退出

升级 / 回滚 / 卸载：

```bash
sudo bash deploy/install-server.sh --upgrade /path/to/new/veyra
sudo bash deploy/install-server.sh --rollback
sudo bash deploy/install-server.sh --uninstall
```

## 5. 手动部署（systemd）

```bash
sudo useradd -r -s /usr/sbin/nologin -d /var/lib/veyra veyra
sudo mkdir -p /etc/veyra /var/lib/veyra
sudo cp veyra-server.example.toml /etc/veyra/server.toml
sudo install -m755 target/release/veyra /usr/local/bin/veyra-server
sudo cp deploy/veyra-server.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now veyra-server
```

> 二进制名为 `veyra-server` 时会自动进入服务端模式，等价于 `veyra supernode`。

## 6. 配置

编辑 `/etc/veyra/server.toml`（完整字段说明见文件内注释）：

```toml
bind = "0.0.0.0:7777"      # 组网端口
relay_mbps = 20.0          # 中继限速；0 = 只做信令不转发
state_dir = "/var/lib/veyra"
metrics_bind = "127.0.0.1:9177"   # 只允许本机；留空关闭
peer_idle_s = 15
tcp_fallback = true
log_level = "info"
server_name = "vpn.example.com"   # 参与身份签名，防止应答被搬到别的服务器
```

改完 `sudo systemctl restart veyra-server`。
配置有错会**直接拒绝启动并指出字段名**，例如：

```
Error: relay_mbps 必须在 0 ~ 100000 之间，当前值: -1
```

命令行可覆盖配置文件：

```bash
veyra-server --config /etc/veyra/server.toml --relay-mbps 50
```

### 服务端身份与指纹

首次启动会在 `state_dir` 生成 `server-identity.json`（Ed25519 长期密钥，
权限 0600）。对外公布的是它的**公钥指纹**：

```bash
sudo veyra supernode --config /etc/veyra/server.toml --fingerprint
```

把这个指纹通过**带外渠道**发给用户，让客户端固定下来，从而防止 DNS 劫持
与中间人冒充。详见 [CLIENT_SERVER_CONFIG.md](CLIENT_SERVER_CONFIG.md)。

⚠️ `server-identity.json` 泄露不会导致流量被解密（服务端从来没有
`data_key`），但攻击者可以冒充这台服务端。请与状态文件一并备份并加密保存。

⚠️ 删除该文件等于换身份：所有已固定指纹的客户端会报「服务端身份不匹配」
并拒绝连接，需要用户手动清除指纹后重新 TOFU。

## 7. 防火墙

```bash
sudo ufw allow 7777/udp
sudo ufw allow 7777/tcp     # 只用 TCP 回退时需要
# 不建议开放 9177；确需远程采集时限定来源：
# sudo ufw allow from 10.0.0.5 to any port 9177 proto tcp
```

**关于反向代理**：Caddy / Nginx / CDN 只能代理 HTTP 服务（官网、下载页）。
UDP 组网端口必须**直接暴露**，不能用 HTTP 反代代替。

## 8. 查看状态与日志

```bash
systemctl status veyra-server
journalctl -u veyra-server -f
curl -s 127.0.0.1:9177/metrics     # 在线数、中继包数、被拒注册数
```

## 9. 备份与恢复

需要备份的只有状态目录：

```bash
sudo tar czf veyra-state-$(date +%F).tar.gz -C /var/lib veyra
# 恢复：停服务 → 解压回 /var/lib → 启动
```

## 10. 客户端连不上时的排查顺序

1. `systemctl status veyra-server` 是否 active
2. 服务器本机 `ss -lunp | grep 7777` 是否在监听
3. 从客户端 `nc -u <服务器IP> 7777` 是否通（很多云厂商安全组默认全封）
4. 检查客户端设置的服务器地址是否与本机一致（见 CLIENT_SERVER_CONFIG.md）
5. 看服务端日志里有没有 `rejected`（密码错误会表现为注册被拒）

---

## 11. 容量与限流参数（1.0.0 新增）

这些是**资源保护**，不是业务限速。全部有默认值，写错会拒绝启动并指出字段名。

```toml
max_peers = 10000          # 全局在线设备上限
max_devices_per_net = 253  # 单网络设备上限（100.64.X.0/24 的可用主机数）
max_networks = 65536       # 网络数量上限
max_packet_bytes = 2048    # 单包上限，超出直接丢弃
reg_per_min = 120          # 每来源 IP 每分钟注册上限
max_conns_per_ip = 64      # 每来源 IP 的 TCP 回退连接上限
```

`max_devices_per_net` 的上限被硬性限制在 253，因为每个网络固定占用
`100.64.X.0/24`。填 300 会报错：

```
max_devices_per_net 必须在 1 ~ 253 之间（/24 网段可用主机数），当前值: 300
```

`reg_per_min` 的目的不是限速，而是挡住两类情况：

* 客户端网络抖动导致的注册风暴；
* 用暴力尝试猜测网络密码。

被限流时客户端收到 `err_code = "rate_limited"`，归类为 `Retry`（退避重试
有意义）。服务端指标里的 `rejected` 会计数。

## 12. 中继限速详解

```toml
relay_mbps = 20.0           # 全局默认
relay_mbps_per_peer = 0.0   # 0 = 用全局值；>0 则每设备独立令牌桶
relay_burst_s = 0.1         # 桶容量（秒），越小越平滑
```

**`relay_mbps = 0` 的含义**：只做信令，不转发任何数据。此时打洞失败的设备
之间**无法互通**。适合「带宽极度受限但网络环境良好」的场景。

带宽成本估算：

| `relay_mbps` | 满载月流量（30 天） |
|-------------|-------------------|
| 5 | ~1.6 TB |
| 10 | ~3.2 TB |
| 20 | ~6.5 TB |
| 50 | ~16 TB |
| 100 | ~32 TB |

⚠️ 很多云厂商对持续高带宽会限速或额外计费。建议先设保守值观察。

设置 `relay_mbps_per_peer` 后，每个设备有独立的令牌桶，单个设备吃不满全部
中继带宽。适合「不希望某个大流量用户影响其他人」的场景。

## 13. 管理接口（1.0.0 新增吊销能力）

Unix socket `/run/veyra/admin.sock`，权限 `0600`（仅 root 可读写）。
一行一个 JSON 请求。

```bash
SOCK=/run/veyra/admin.sock

# 列出所有网络与在线设备
echo '{"cmd":"nets"}' | sudo socat - UNIX-CONNECT:$SOCK

# 列出某网络已登记的设备（含公钥与吊销状态）
echo '{"cmd":"devices","net":"my-net"}' | sudo socat - UNIX-CONNECT:$SOCK

# 吊销设备身份
echo '{"cmd":"revoke","net":"my-net","device":"VY-XXXX-XXXX"}' | sudo socat - UNIX-CONNECT:$SOCK

# 解除吊销
echo '{"cmd":"reauthorize","net":"my-net","device":"VY-XXXX-XXXX"}' | sudo socat - UNIX-CONNECT:$SOCK

# 封禁 / 解封
echo '{"cmd":"ban","net":"my-net","device":"VY-XXXX-XXXX"}' | sudo socat - UNIX-CONNECT:$SOCK
echo '{"cmd":"unban","net":"my-net","device":"VY-XXXX-XXXX"}' | sudo socat - UNIX-CONNECT:$SOCK
```

没有 `socat` 时可用 `nc`：

```bash
echo '{"cmd":"nets"}' | sudo nc -U /run/veyra/admin.sock
```

### 吊销 vs 封禁：务必理解区别

| 操作 | 绑定对象 | 能否绕过 | 适用场景 |
|------|---------|---------|---------|
| **封禁 ban** | 设备码（字符串） | ✅ 换身份即可回来 | 临时赶走捣乱的人 |
| **吊销 revoke** | Ed25519 公钥 | ❌ 必须房主重新授权 | 设备丢失、疑似被盗 |

1.0.0 起，房主在客户端执行「踢出」会**同时**做封禁与吊销，避免「换个设备码
再来」的绕过路径。解封时也会同时解除吊销，避免「已解封但连不上」的困惑。

## 14. 协议版本与升级注意事项

`PROTO_VERSION = 2`。

* **0.7.8 客户端连 1.0.0 服务端**：收到 `err_code = "upgrade_required"`，
  归类为 `Fatal`，**停止重试**并提示升级。不会陷入无限重连。
* **1.0.0 客户端连 0.7.8 服务端**：客户端主动报 `server_outdated` 并停止。

因此升级顺序建议：**先升级服务端，再逐个升级客户端**。老客户端会明确
提示需要升级，而不是静默失败。

状态文件格式向前兼容，升级不需要迁移数据。

## 15. 资源上限参考

systemd 单元里已设置：

```ini
LimitNOFILE=65535
MemoryMax=1G
CPUQuota=200%
```

按此配置，单实例可稳定支撑约 1 万台在线设备（内存占用主要在每设备的
连接状态与 VIP 绑定表，每设备约数十 KB）。

如需更高并发，调大 `MemoryMax` 与 `max_peers`，并确认 `LimitNOFILE` 足够。

## 16. 安全加固建议

服务端部署在公网，建议额外做：

1. **不要让服务端以 root 运行。** 单元文件已用 `User=veyra`。
2. **不要暴露 9177 与管理 socket。** 默认只绑本机，改配置前请三思。
3. **备份文件加密。** 状态目录含各网络的 `verify_key`，泄露它等于泄露
   「验证成员资格的能力」。
4. **启用自动安全更新**（`unattended-upgrades`）。
5. **限制 SSH 来源**，或用密钥登录并禁用密码登录。
6. **监控 `rejected` 指标。** 持续增长可能意味着有人在爆破网络密码。

