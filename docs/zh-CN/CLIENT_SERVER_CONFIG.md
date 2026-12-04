# 客户端修改服务器地址

官方服务器只是**默认值**，可以改成任何自建服务器，**不需要重新编译客户端**。

同一网络的所有设备必须连同一个服务器。

## Windows

1. 右键任务栏托盘里的 Veyra 图标
2. 选择「服务器设置…」
3. 在输入框里填 `host:port`，例如：
   - `150.242.246.20:7777`
   - `vpn.example.com:7777`
4. 点「保存」→ 提示「请断开连接后重新连接」
5. 断开再连接，状态栏里的 IP 若变了说明已连到新服务器

- 「恢复默认」把地址改回内置官方服务器
- 配置保存在 `%APPDATA%\Veyra\config.json` 的 `server` 字段
- 地址格式不对会直接拒绝保存（必须含冒号和合法端口）

## Android

1. 右上角菜单 →「服务器设置」
2. 填 `host:port`
3. 点「测试」可测 TCP 端口是否可达（后台线程，不卡界面）
4. 「保存」后**断开 VPN 再重新连接**才会生效

配置保存在应用私有 SharedPreferences（`server` 键）。
「恢复默认」回到内置官方服务器。

## Linux

三种方式，优先级从高到低：

```bash
# 1) 命令行（对单次连接生效）
sudo veyra join --server vpn.example.com:7777 --password 你的密码 网络名

# 2) 环境变量（对当前 shell 内所有命令生效）
export VEYRA_SERVER=vpn.example.com:7777
sudo -E veyra join --password 你的密码 网络名

# 3) 配置文件：~/.config/veyra/config.toml 或 --config 指定的文件
sudo veyra join --config /etc/veyra/client.toml --password 你的密码 网络名
```

查看当前用的是哪个服务器：

```bash
sudo veyra status
```

## 常见错误

| 现象 | 原因 | 处理 |
|---|---|---|
| 一直「正在连接…」 | 服务器不可达 / UDP 被拦 | 先测 `nc -u host 7777`；确认安全组放行 |
| 「密码错误」或注册被拒 | 密码与该网络上已注册的不一致 | 核对密码；弱口令改强 |
| DNS 解析失败 | 域名写错或用了他机 hosts | 直接改用 IP 试 |
| 换了服务器还是连不上 | 旧连接未断 | 先断开/退出，再连接 |
| 两台设备互相看不到 | 各自连了**不同**服务器 | 改成同一个地址 |
