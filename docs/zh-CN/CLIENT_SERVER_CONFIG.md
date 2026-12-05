# 客户端修改服务器地址

客户端**内置默认服务器** `38.175.202.200:7777`，但这是默认值而不是唯一选项：
你可以随时改成任何自建服务器，**不需要重新编译客户端**。

把数据发给哪台服务器应当由用户自己决定。服务端完全开源，任何人都可以自建
（见 [SERVER_DEPLOYMENT.md](SERVER_DEPLOYMENT.md)）。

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

如果三者都没有设置，就使用内置默认 `38.175.202.200:7777`。
若想让客户端在未配置时**拒绝连接**（例如自托管场景不希望流量外发），
把 `DEFAULT_SUP` 改成空字符串即可，此时 `veyra join` 会报错并提示如何指定。

## 固定服务端指纹（防中间人）

客户端会验证服务端身份。首次连接时记录服务端 Ed25519 公钥的指纹（TOFU），
之后每次连接都比对，**指纹变化即拒绝连接**。

管理员在服务端上取指纹：

```bash
sudo veyra supernode --config /etc/veyra/server.toml --fingerprint
# 输出形如：a1b2c3d4:e5f6a7b8:c9d0e1f2:a3b4c5d6:a7b8c9d0:e1f2a3b4:c5d6e7f8:a9b0c1d2
```

把指纹用**带外渠道**（聊天、当面、内网 wiki）告诉用户。用户填进配置：

```toml
# ~/.config/veyra/client.toml
[supernode]
addr = "vpn.example.com:7777"
fingerprint = "a1b2c3d4:e5f6a7b8:c9d0e1f2:a3b4c5d6:a7b8c9d0:e1f2a3b4:c5d6e7f8:a9b0c1d2"
forward_secrecy = true   # 默认 true
```

或：

```bash
sudo veyra join 网络名 --password 密码 --config /etc/veyra/client.toml
```

**为什么必须带外核对**：TOFU 的首次连接仍可能被中间人欺骗。只有把指纹
从可信渠道拿到手，才能排除这个风险。

指纹格式：32 个 hex 字符，可带冒号分隔（大小写不敏感）。格式不对会在
加载配置时直接报错，不会静默忽略。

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
| **「服务端身份不匹配」** | 服务端换了密钥，**或**遭中间人 | 先核实服务端是否重装过；若确实换过，删掉配置里的 `fingerprint` 重新 TOFU；若没换过，**停止使用并排查网络** |
| 两台设备互相看不到 | 各自连了**不同**服务器 | 改成同一个地址 |
| 「服务端版本过旧」 | 服务端是 0.7.x | 升级服务端到 1.0.0 |
