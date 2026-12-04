# 故障排查

本文按症状组织，列出常见问题与解决方法。

## 1. 连接类问题

### 1.1 一直显示「正在连接」

**排查顺序：**

```bash
# 1. 服务端是否在跑
sudo systemctl status veyra-server

# 2. 服务端是否在监听
sudo ss -ulnp | grep 7777

# 3. 从客户端能否到达
nc -u -z -v <服务器IP> 7777
```

**常见原因：**

| 原因 | 表现 | 解决 |
|------|------|------|
| 安全组没放 UDP | `nc -u` 超时 | 放通 7777/udp |
| 服务器地址写错 | 一直重试 | 检查 `host:port` |
| 网络密码错误 | 日志里有 `bad_password` | 核对密码 |
| 系统时钟偏差大 | 日志里有 `clock_skew` | 校对系统时间 |
| 协议版本不匹配 | 提示「版本过旧」 | 升级客户端/服务端 |

**时钟偏差**是很隐蔽的原因。服务端只接受 ±120 秒内的时间戳。检查：

```bash
# Linux
timedatectl status
sudo timedatectl set-ntp true

# Windows
w32tm /resync
```

### 1.2 提示「服务端协议版本过旧」

客户端是 1.0.0（协议 v2），但连的服务端还是 0.7.8（协议 v1）。

解决：升级服务端，或改连一个已升级的服务器。

### 1.3 提示「客户端版本过旧，请升级」

反过来的情况：0.7.8 客户端连 1.0.0 服务端。

这是**有意的设计**。老客户端会收到 `upgrade_required` 并停止重试，而不是
无限重连。升级客户端即可。

### 1.4 提示「设备已被吊销」

房主对你执行了「踢出」。1.0.0 起，踢出会同时吊销设备身份（绑定公钥），
所以换设备码也没用。

解决：

* 请房主在客户端执行「解封」，或
* 运维通过管理接口恢复：

```bash
echo '{"cmd":"reauthorize","net":"网络名","device":"VY-XXXX-XXXX"}' \
  | sudo socat - UNIX-CONNECT:/run/veyra/admin.sock
```

### 1.5 提示「设备身份与登记记录不一致」

有人用你的设备码配了不同的公钥，或者你的身份文件被替换了。

```bash
# 查看服务端记录的公钥
echo '{"cmd":"devices","net":"网络名"}' | sudo socat - UNIX-CONNECT:/run/veyra/admin.sock
```

如果确认是你的设备身份文件损坏，删除它重新生成（会成为新设备，需重新授权）：

```bash
sudo rm -f /etc/veyra/device.json
```

### 1.6 提示「注册过于频繁」

触发了 `reg_per_min` 限流。通常是客户端网络抖动导致的注册风暴。

等待 1 分钟自动恢复。如果持续发生：

```bash
# 检查服务端日志里的来源 IP
sudo journalctl -u veyra-server | grep rate_limited
```

如果是正常使用被误限，调大服务端配置：

```toml
reg_per_min = 300
```

## 2. 能连上但看不到其他人

### 2.1 确认双方在同一网络

网络名必须**完全一致**（区分大小写）。密码也必须一致。

### 2.2 UDP 打洞失败

这是最常见的原因。检查服务端日志：

```bash
sudo journalctl -u veyra-server -f | grep -i relay
```

如果大量走中继，说明打洞失败。原因可能是：

* 双方都在对称型 NAT 后面（打洞本质上不可能成功）
* 云服务器安全组只放了 TCP
* 中间设备拦截 UDP

**这种情况下会自动回落到中继**，只要 `relay_mbps > 0`。如果设成了 0，
双方就无法互通——这是配置问题，不是 bug。

### 2.3 中继带宽被限

```toml
relay_mbps = 0     # ← 这个值表示「不转发任何数据」
```

改成非 0 值：

```toml
relay_mbps = 20.0
```

## 3. 虚拟网卡问题

### 3.1 Linux: `无法创建 TUN 设备`

```bash
# 检查内核模块
lsmod | grep tun
sudo modprobe tun
ls -l /dev/net/tun
```

如果 `/dev/net/tun` 不存在，可能是：

* 内核没编译 TUN 支持
* 在 OpenVZ/LXC 容器里且宿主未开放

```bash
# 创建节点（需要 root）
sudo mkdir -p /dev/net
sudo mknod /dev/net/tun c 10 200
sudo chmod 600 /dev/net/tun
```

### 3.2 Linux: 权限不足

创建 TUN 和配置路由需要 `CAP_NET_ADMIN`。如果用 systemd：

```ini
AmbientCapabilities=CAP_NET_ADMIN
```

手动运行时需要 root 或：

```bash
sudo setcap cap_net_admin+ep /usr/local/bin/veyra
```

### 3.3 Windows: 创建虚拟网卡失败

**原因 1：缺少 `wintun.dll`**

`wintun.dll` 必须与 `veyra-win.exe` 同目录。

**原因 2：没有管理员权限**

创建虚拟网卡需要管理员权限。右键 →「以管理员身份运行」。

**原因 3：驱动签名问题**

极少数系统会拒绝加载 Wintun。检查：

```powershell
Get-WinEvent -LogName System | Where-Object { $_.Message -like '*wintun*' } | Select -First 5
```

### 3.4 Android: VPN 权限被拒

首次连接会弹出 VPN 授权对话框。如果误点了「拒绝」：

设置 → 应用 → Veyra → 权限 → 重新授权，或卸载重装。

### 3.5 网卡残留

程序异常退出后可能留下网卡：

```bash
# Linux
sudo ip link del veyra0
sudo rm -f /run/veyra-*.sock
```

```powershell
# Windows
Get-NetAdapter | Where-Object { $_.Name -like '*Veyra*' } |
  ForEach-Object { Remove-NetAdapter -Name $_.Name -Confirm:$false }
```

## 4. 服务端问题

### 4.1 启动即退出

```bash
sudo journalctl -u veyra-server -n 50 --no-pager
```

常见原因：

| 错误信息 | 原因 | 解决 |
|---------|------|------|
| `绑定 UDP ... 失败` | 端口被占用 | `ss -ulnp \| grep 7777` |
| `state_dir` 权限 | 属主不对 | `chown -R veyra:veyra /var/lib/veyra` |
| 字段名 + 范围 | 配置非法 | 按提示修正 |
| `Address already in use` | 同时跑了两个实例 | 停掉旧的 |

### 4.2 配置校验失败

配置错误会明确报出字段名与合法范围：

```
max_devices_per_net 必须在 1 ~ 253 之间（/24 网段可用主机数），当前值: 300
```

这是**有意的严格**：宁可启动失败并说清楚，也不静默使用默认值让运维困惑。

### 4.3 内存占用持续增长

检查是否有异常注册：

```bash
curl -s http://127.0.0.1:9177/metrics
```

如果 `networks` 异常大，可能是有人在大量创建网络。降低 `max_networks`：

```toml
max_networks = 1000
```

### 4.4 中继带宽被打满

```toml
relay_mbps = 5.0              # 收紧全局
relay_mbps_per_peer = 2.0     # 每设备限速
relay_burst_s = 0.05          # 更平滑
```

查看丢弃计数：

```bash
curl -s http://127.0.0.1:9177/metrics | grep dropped_rate
```

## 5. 构建问题

### 5.1 `linker 'cc' not found`

在 Windows 上构建 Linux 目标时出现。主 crate 是 Unix-only，需要 Linux
交叉链接器。

解决：在 Linux 上构建，或安装 `gcc`/`cross`。

### 5.2 `cannot find 'unix' in 'os'`

主 crate 只能在 Unix 目标上编译：

```bash
cargo check --target x86_64-unknown-linux-gnu
```

### 5.3 Android: APK 里的 .so 是旧的

`jniLibs` 里的 `.so` 是提交到仓库的预编译文件，Gradle 不会重新编译 Rust。

改完 Rust 代码后必须重新执行：

```bash
cd android/core
cargo build --release --target aarch64-linux-android
# ... 另外两个 ABI
# 然后拷贝到 jniLibs
```

### 5.4 `error: no such command: ndk`

不需要 `cargo-ndk`。直接设置链接器环境变量（见 `BUILD.md`）。

## 6. 日志与诊断

### 6.1 服务端日志

```bash
# 实时
sudo journalctl -u veyra-server -f

# 最近 100 行
sudo journalctl -u veyra-server -n 100 --no-pager

# 某个时间段
sudo journalctl -u veyra-server --since "1 hour ago"
```

关键日志前缀：

| 前缀 | 含义 |
|------|------|
| `[net]` | 网络创建 |
| `[reg]` | 注册相关 |
| `[kick]` | 踢人操作 |
| `[unban]` | 解封操作 |
| `[admin]` | 管理接口调用 |
| `[tcp]` | TCP 回退监听 |
| `[metrics]` | 指标接口 |

### 6.2 客户端诊断

```bash
# 前台运行看实时输出
veyra join my-net --password 'xxx' --foreground

# 查看状态
veyra status
```

### 6.3 提高日志详细度

```toml
log_level = "debug"    # 或 "trace"
```

改完需要重启服务端。

## 7. 收集诊断信息

报 bug 时请提供：

```bash
# 1. 版本
veyra --version
veyra-server --version 2>/dev/null || echo "无服务端"

# 2. 系统信息
uname -a
cat /etc/os-release | head -3

# 3. 服务状态
systemctl status veyra-server --no-pager

# 4. 最近日志（脱敏后再贴）
sudo journalctl -u veyra-server -n 200 --no-pager

# 5. 指标
curl -s http://127.0.0.1:9177/metrics

# 6. 端口监听
ss -ulnp | grep 7777
```

⚠️ **贴日志前请脱敏**：删除网络名、设备码、公网 IP、密码。

## 8. 仍无法解决

1. 搜索 [GitHub Issues](https://github.com/veyra/veyra/issues)
2. 如果没找到，新建 issue 并附上第 7 节的诊断信息
3. 安全问题请**不要**开公开 issue，见 `SECURITY.md`
