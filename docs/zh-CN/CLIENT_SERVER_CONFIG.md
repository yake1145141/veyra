# 客户端修改服务器地址

**1.0.0 起客户端不内置任何服务器。** 首次使用时必须填写自己的服务器地址，
之后可随时修改，**不需要重新编译客户端**。

这样设计的原因：客户端把数据发给哪台服务器，应当由用户自己决定，而不是由
发行方硬编码。服务端完全开源，任何人都可以自建（见
[SERVER_DEPLOYMENT.md](SERVER_DEPLOYMENT.md)）。

同一网络的所有设备必须连**同一个**服务器。

## Windows

1. 右键任务栏托盘里的 Veyra 图标
2. 选择「服务器设置…」
3. 在输入框里填 `host:port`，例如 `vpn.example.com:7777` 或 `192.0.2.10:7777`
4. 点「保存」→ 提示「请断开连接后重新连接」
5. 断开再连接，状态栏里的 IP 若变了说明已连到新服务器

- 地址为空时点「连接」会提示先设置服务器
- 配置保存在 `%APPDATA%\Veyra\config.json` 的 `server` 字段
- 地址格式不对会直接拒绝保存（必须含冒号和合法端口）
- 如发行方设置了内置默认值，「恢复默认」按钮会出现在该对话框里

## Android

1. 右上角菜单 →「服务器设置」
2. 填 `host:port`
3. 点「测试」可测 TCP 端口是否可达（后台线程，不卡界面）
4. 「保存」后**断开 VPN 再重新连接**才会生效

配置保存在应用私有 SharedPreferences（`server` 键）。

## Linux

三种方式，优先级从高到低：

```bash
# 1) 命令行（对单次连接生效）
sudo veyra join 网络名 --password 你的密码 --supernode vpn.example.com:7777

# 2) 环境变量（对当前 shell 内所有命令生效）
export VEYRA_SERVER=vpn.example.com:7777
sudo -E veyra join 网络名 --password 你的密码

# 3) 配置文件：~/.config/veyra/config.toml 或 --config 指定的文件
sudo veyra join 网络名 --password 你的密码 --config /etc/veyra/client.toml
```

注意：`--supernode` 与 `--server` 等价，都是全局参数，可放在子命令前后。

查看当前用的是哪个服务器：

```bash
sudo veyra status
```

如果三者都没有设置，`veyra join` 会**报错退出并提示如何指定**，不会静默连接
到任何默认地址。

## 自动更新源

自动更新同样不内置任何站点。如需启用，设置环境变量指向自己的更新源：

```bash
export VEYRA_UPDATE_BASE=https://你的域名/download
```

未设置时**完全不发起更新检查请求**。

## 常见错误

| 现象 | 原因 | 处理 |
|---|---|---|
| 「请先设置服务器地址」 | 未配置服务器 | 按上文填入自己的服务器 |
| 一直「正在连接…」 | 服务器不可达 / UDP 被拦 | 先测 `nc -u host 7777`；确认安全组放行 |
| 「密码错误」或注册被拒 | 密码与该网络上已注册的不一致 | 核对密码；弱口令改强 |
| 「时钟偏差」 | 本机时间与服务端相差超过 120 秒 | `sudo timedatectl set-ntp true` |
| DNS 解析失败 | 域名写错或用了他机 hosts | 直接改用 IP 试 |
| 换了服务器还是连不上 | 旧连接未断 | 先断开/退出，再连接 |
| 两台设备互相看不到 | 各自连了**不同**服务器 | 改成同一个地址 |
| 「服务端版本过旧」 | 服务端是 0.7.x | 升级服务端到 1.0.0 |
