# 快速开始

5 分钟跑通：一台机器建网络，另一台加入，然后互 ping。

## 1. 装客户端

**Windows**：下载 `Veyra-Setup-1.0.0-x64.exe`，右键以管理员身份运行。
首次启动会申请管理员权限（创建虚拟网卡必需）。

**Linux**：

```bash
curl -fsSL https://veyra.axzt.top/install.sh | sudo bash
```

**Android**：安装 `Veyra-android-1.0.0.apk`，打开后点「连接」，系统弹「VPN 连接请求」时选**允许**。

## 2. 建一个网络

在客户端填写：

- 网络名：随便起，例如 `myoffice`
- 网络密码：至少 8 位，**这就是你的密钥**，不要用弱口令

点「连接」。状态变成「已连接 · 100.64.x.x」即成功。

## 3. 让第二台设备加入

同一客户端填**相同的网络名和密码**，连接即可。
两边都能在列表里看到对方，虚拟 IP 在同一网段（例如 `100.64.2.2` 和 `100.64.2.3`）。

## 4. 验证互通

```bash
ping 100.64.2.3
```

Linux 客户端也可以用：

```bash
sudo veyra status          # 看自己的 IP 和成员
sudo veyra ping 100.64.2.3 # 用 Veyra 协议测延迟（不依赖 ICMP）
```

## 5. 想用自己的服务器？

见 [CLIENT_SERVER_CONFIG.md](CLIENT_SERVER_CONFIG.md)（改客户端）
和 [SERVER_DEPLOYMENT.md](SERVER_DEPLOYMENT.md)（自建服务端）。

> 注意：同一网络的所有设备必须连**同一个**服务器，否则彼此看不到。
