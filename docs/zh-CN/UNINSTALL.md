# 卸载 Veyra

本文说明如何彻底卸载 Veyra，以及哪些数据需要保留。

## 1. 卸载客户端（Linux）

### 1.1 停止服务

```bash
sudo systemctl disable --now veyra-client
```

### 1.2 删除 systemd 单元

```bash
sudo rm -f /etc/systemd/system/veyra-client.service
sudo systemctl daemon-reload
```

### 1.3 删除二进制

```bash
sudo rm -f /usr/local/bin/veyra /usr/local/bin/veyra-server
```

### 1.4 处理配置与设备身份

⚠️ **这一步决定你下次重装后是否还是「同一台设备」。**

```bash
# 保留设备身份（推荐：重装后仍是同一设备，不需要房主重新授权）
sudo rm -rf /etc/veyra/client.env
# 保留 /etc/veyra/device.json

# 或者彻底清除（下次会被当作新设备，需房主重新授权）
sudo rm -rf /etc/veyra
```

Linux 客户端的设备身份文件位置：

* 有 `/etc/veyra` 目录时：`/etc/veyra/device.json`
* 否则：`~/.config/veyra/device.json`
* 可用环境变量 `VEYRA_DEVICE_FILE` 覆盖

### 1.5 清理虚拟网卡与路由

客户端异常退出时可能残留网卡：

```bash
sudo ip link del veyra0 2>/dev/null || true
```

如果有多个网络，网卡名会是 `veyra0`、`veyra1`……逐个删除：

```bash
for i in $(seq 0 15); do sudo ip link del veyra$i 2>/dev/null || true; done
```

### 1.6 清理运行时文件

```bash
sudo rm -f /run/veyra-*.sock
```

## 2. 卸载服务端（Linux）

### 2.1 停止服务

```bash
sudo systemctl disable --now veyra-server
# 如果用的是旧服务名
sudo systemctl disable --now veyra-supernode 2>/dev/null || true
```

### 2.2 删除单元文件

```bash
sudo rm -f /etc/systemd/system/veyra-server.service
sudo rm -f /etc/systemd/system/veyra-supernode.service
sudo systemctl daemon-reload
```

### 2.3 删除二进制

```bash
sudo rm -f /usr/local/bin/veyra /usr/local/bin/veyra-server
```

### 2.4 处理状态目录

⚠️ **状态目录含所有网络的设备登记、虚拟 IP 绑定、盐与 `verify_key`。**

```bash
# 先备份（万一以后还要恢复）
sudo tar czf /root/veyra-state-final-$(date +%F).tar.gz -C /var/lib veyra

# 再删除
sudo rm -rf /var/lib/veyra
```

删除后，所有设备下次连接时会被当作新设备（网络需要重新创建，或者用备份恢复）。

### 2.5 删除配置

```bash
sudo rm -rf /etc/veyra
```

### 2.6 删除用户

```bash
sudo userdel veyra 2>/dev/null || true
sudo groupdel veyra 2>/dev/null || true
```

### 2.7 清理运行时文件

```bash
sudo rm -f /run/veyra/admin.sock
```

### 2.8 关闭防火墙端口

```bash
# ufw
sudo ufw delete allow 7777/udp
sudo ufw delete allow 7777/tcp

# firewalld
sudo firewall-cmd --permanent --remove-port=7777/udp
sudo firewall-cmd --permanent --remove-port=7777/tcp
sudo firewall-cmd --reload
```

别忘了去云厂商控制台删除安全组规则。

## 3. 卸载 Docker 部署

```bash
# 停止并删除容器
docker compose down

# 删除数据卷（⚠️ 会丢失所有网络状态）
docker volume rm veyra_veyra-state

# 删除镜像
docker rmi veyra/server:1.0.0

# 删除本地目录
rm -rf config data
```

如果不确定卷名：

```bash
docker volume ls | grep veyra
```

## 4. 卸载 Windows 客户端

Windows 客户端是绿色版，没有安装程序。

### 4.1 退出程序

右键任务栏图标 → 退出。

### 4.2 删除虚拟网卡

打开「设备管理器」→「网络适配器」，找到 `Veyra` 或 `Wintun` 开头的设备，
右键卸载。

或用管理员 PowerShell：

```powershell
Get-NetAdapter | Where-Object { $_.Name -like '*Veyra*' -or $_.InterfaceDescription -like '*Wintun*' } |
  ForEach-Object { Remove-NetAdapter -Name $_.Name -Confirm:$false }
```

### 4.3 删除程序与配置

```powershell
# 删除程序目录（改成你的实际路径）
Remove-Item -Recurse -Force "C:\Program Files\Veyra"

# 删除配置与设备身份
# ⚠️ identity.bin 是设备身份，删了下次就是新设备
Remove-Item -Recurse -Force "$env:APPDATA\Veyra"

# 只删配置、保留身份：
# Remove-Item "$env:APPDATA\Veyra\config.json"
```

设备身份文件：`%APPDATA%\Veyra\identity.bin`（DPAPI 加密）
配置文件：`%APPDATA%\Veyra\config.json`

### 4.4 取消开机自启

如果启用了自启：

```powershell
Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' `
  -Name 'Veyra' -ErrorAction SilentlyContinue
```

## 5. 卸载 Android 客户端

### 5.1 断开 VPN

打开 Veyra → 点「断开连接」。

### 5.2 卸载应用

长按图标 → 卸载，或：设置 → 应用 → Veyra → 卸载。

### 5.3 清理残留

⚠️ 卸载应用会**同时删除 Android Keystore 里的密钥**（如果应用是唯一使用者）。
下次重装会是新设备，需要房主重新授权。

如果只想清除配置但保留身份，在应用内操作，不要卸载。

检查残留的 VPN 配置：

设置 → 网络和互联网 → VPN，确认没有 Veyra 条目。

## 6. 从系统中彻底移除的检查清单

```bash
# 1. 没有进程在跑
pgrep -a veyra || echo "无 veyra 进程"

# 2. 没有服务注册
systemctl list-unit-files | grep veyra || echo "无 veyra 服务"

# 3. 没有监听端口
ss -ulnp | grep 7777 || echo "无 7777 监听"

# 4. 没有残留网卡
ip link show | grep veyra || echo "无 veyra 网卡"

# 5. 没有残留文件
ls /usr/local/bin/veyra* 2>/dev/null || echo "无二进制"
ls /etc/veyra 2>/dev/null || echo "无配置"
ls /var/lib/veyra 2>/dev/null || echo "无状态"

# 6. 没有残留 socket
ls /run/veyra-* 2>/dev/null || echo "无 socket"
```

全部显示「无」即卸载干净。

## 7. 卸载前请确认

在删除数据前，确认你真的不再需要：

| 数据 | 删除后果 |
|------|---------|
| `/var/lib/veyra`（服务端状态） | 所有网络消失，所有设备需重新加入 |
| `/etc/veyra/server.toml` | 配置丢失（可用示例文件重建） |
| `device.json` / `identity.bin`（设备身份） | 变成新设备，需房主重新授权 |
| Android Keystore 密钥 | 同上，且不可恢复 |

**设备身份一旦删除无法恢复。** 如果只是重装程序，请保留身份文件。
