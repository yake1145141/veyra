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
