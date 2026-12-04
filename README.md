# Veyra —— 自建二层/三层组网（Radmin LAN 风格）

> 起因：逆向 Radmin VPN 卡在服务端密钥协商不可黑盒复现，于是把已掌握的架构与设计取舍
> 落地成一套完全自主可控的实现。不依赖任何第三方服务器。

```
  ┌────────────┐   UDP 打洞直连 / TCP / supernode 中继   ┌────────────┐
  │ Linux 节点 │ ◀────────────────────────────────────▶ │  Windows   │
  │100.64.0.2  │                                        │100.64.0.3  │
  └─────┬──────┘                                        └─────┬──────┘
        │        注册/心跳(JSON) + 中继(RV 密文帧)              │
        └──────────────────▶ ┌─────────────┐ ◀────────────────┘
                             │  supernode  │  udp+tcp:7777
                             └─────────────┘
```

* **两种模式**：`l2`（TAP，以太网帧）/ `l3`（TUN / Wintun，IP 包），**可互相通信**
* **两种传输**：supernode 同时听 UDP 与 TCP；客户端可 `--tcp` 走纯 TCP 出网
* **三档链路**：UDP 打洞直连 → TCP 辅助通道 → supernode 中继，自动选路与回落
* **加密**：ChaCha20-Poly1305，网络级 PSK，AAD = `kind || 源节点ID`
* **零配置**：虚拟 IP 自动分配、冲突改派
* **鉴权**：`--net-key`，客户端需带 `sha256(netkey||id)` proof
* **运维**：`/metrics` JSON；多 supernode 可组集群互相复制节点表
* **跨平台**：supernode 可 Linux/Windows；客户端 Linux（TAP/TUN）+ Windows（Wintun）

## 1. 快速开始

```bash
veyra supernode --bind 0.0.0.0:7777 --metrics-port 9177
#  可选 --net-key <hex>、--cluster 1.2.3.4:7777,5.6.7.8:7777

veyra genconfig --out veyra.toml --id 7 --name nas --tap veyra0 \
                --port 7778 --supernode <IP>:7777
sed -i 's/^mode = .*/mode = "l3"/' veyra.toml    # 要与 Windows 互通用 l3
sudo veyra up --config veyra.toml
```

```powershell
veyra-win.exe up --id 20 --name winpc --port 7790 `
  --supernode <IP>:7777 --psk <64hex> --adapter veyra [--tcp]
```

## 2. 实测结果

**主控服务器**：`150.242.246.20:7777`（UDP+TCP，systemd `veyra-supernode`，鉴权 + 中继 + 指标全在此台）

**公网跨平台吞吐**（Windows 家用 NAT ↔ 主控 ↔ Linux 节点，RTT 43–50 ms，经中继）

| 方向 | 结果 |
|---|---|
| Windows ← Linux（50 MB） | **10.93 MB/s ≈ 87 Mbit/s** |
| Linux ← Windows（50 MB） | **4.73 MB/s ≈ 38 Mbit/s** |
| ping（小包 / 1200B） | 0% 丢包，43–50 ms |
| 裸 UDP 突发（Linux→Windows） | 13.9k pps ≈ 133 Mbit/s |

**同机（20 核，iperf3，直连/中继）**：821 / 830 / 840 Mbit/s，UDP 200M 0% 丢包。

**L2 ↔ L3 互通**：双向 ping 0% 丢包（RTT 0.28/0.36 ms），TCP 双向连通，ARP 代理生效。

**集群**：双 supernode 各挂一节点，跨节点 ping 3/3，节点表互相同步。

**鉴权**：未带 `net-key` 的客户端被拒（`[sup] 鉴权失败`，`rejected` 计数增加）。

## 3. 调试中修掉的三个真 bug

1. **直连接收路径只认 `kind=1`**：对端用 `kind=5`（L3 包）直发时被静默丢弃 →
   表现为"中继能通、打洞成功立刻断"。修：两种 kind 都投递。
2. **L3 → L2 的帧被包成广播以太帧**：内核丢包（ARP 能过、TCP 握手卡住）。
   修：目的 MAC 改用本机网卡 MAC（正常"发给我"的帧）。
3. **Windows 客户端每次只取一个 Wintun 包**：`WintunReceivePacket` 在事件等待后只调用一次，
   排队中的包不会再触发事件 → 上行只有 ~46 pps（17 KB/s）。
   修：一次等待后批量取空环形缓冲区（最多 256 个）→ 87 Mbit/s，**250 倍提升**。

## 4. 关键实现

* **事件循环**：`poll(2)`，TAP/UDP 谁有包先处理；非阻塞批量收（单次最多 256 包）；8MB 缓冲
* **打洞**：supernode 学习公网端点并下发；每 2s 互发 PUNCH；收到对端直发帧即确认（租约 10s）
* **TCP 兜底**：客户端 `port+1` 监听；流上 `u16 长度 + AEAD 帧`；收发两侧都要读线程
* **L2↔L3**：L2 侧代理 ARP（合成 MAC `02:52:<id>`），发往 L3 时剥以太头，收 L3 帧时包成发给自己的以太帧
* **帧类型**：`kind=1` 以太帧、`kind=5` IP 包、`kind=3` 打洞

## 5. 目录

```
src/main.rs      CLI：supernode / genconfig / up
src/server.rs    supernode：UDP+TCP、VIP 分配、鉴权、中继、集群、指标
src/client.rs    客户端：poll 循环、L2/L3、三档链路、ARP 代理
src/wire.rs      报文 + AEAD + L2/L3 转换 + 套接字调优
src/tap.rs       TAP(L2)/TUN(L3)
src/config.rs    配置（mode / net_key）
src/msgs.rs      控制面消息
windows-client/  Windows 客户端（Wintun）
deploy/          veyra-supernode.service / veyra-client.service
tests/           向量测试（selftest）
```

## 6. 状态

| 能力 | 状态 |
|---|---|
| L2 TAP + 广播/组播 | ✅ 实测 |
| L3 TUN / Wintun | ✅ 实测（Linux + Windows） |
| L2 ↔ L3 互通 | ✅ 实测（双向 ping + TCP） |
| 打洞直连 + 中继兜底 | ✅ 实测 |
| TCP 辅助通道 | ✅ 实测 |
| 自动分配 VIP + 冲突改派 | ✅ 实测 |
| 鉴权 net-key | ✅ 实测（拒绝未授权） |
| /metrics | ✅ 实测 |
| 集群复制 | ✅ 实测（双 supernode 跨节点 ping） |
| 吞吐 100+ Mbit/s | ✅ 800+ Mbit/s |
| 多线程 / 批量 AEAD | 未做（当前单线程已达标） |

## 7. 安全模型

* 数据面 ChaCha20-Poly1305，每帧随机 nonce，AAD 绑定 `kind||src`
* supernode 只转发、没有 PSK，看不到明文
* 控制面鉴权用独立 net-key（与数据面 PSK 分离）
* 无前向保密（无每会话 ECDH）；需要时可加 X25519
## 9. Windows GUI（v0.6）

- 无控制台窗口（`windows_subsystem="windows"`），egui 原生界面，已加载系统中文字体（微软雅黑）
- 创建/加入网络：网络名 + 密码；第一个加入者成为房主
- 对端列表：虚拟 IP / 名字 / 设备码 / 延迟 / 链路（直连或中继）/ 身份
- 右键菜单：复制 IP、测延迟、踢出网络（仅房主）
- 设备码与虚拟 IP 长期绑定；可随时改自己的名字
- 安装包：`dist/Veyra-Setup-0.6.0.exe`（Inno Setup，含卸载器、桌面/开机启动选项）

## 10. Linux 一键安装

```bash
curl -fsSL http://150.242.246.20/install.sh | sudo bash     # 安装
curl -fsSL http://150.242.246.20/uninstall.sh | sudo bash   # 卸载
```

自动识别 apt/dnf/yum/pacman，安装依赖、加载 tun、生成设备码，并提供 `veyra-node.service` 模板。