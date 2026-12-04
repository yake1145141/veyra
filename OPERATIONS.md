# Veyra 使用手册

## 一、下载 / 安装

| 平台 | 方式 |
|---|---|
| Windows | 下载并运行 `http://150.242.246.20/Veyra-Setup-0.6.0.exe`（管理员安装，自动创建虚拟网卡驱动目录） |
| Linux | 一行命令：`curl -fsSL http://150.242.246.20/install.sh \| sudo bash` |
| Linux 卸载 | `curl -fsSL http://150.242.246.20/uninstall.sh \| sudo bash` |

Linux 安装脚本会自动识别 apt / dnf / yum / pacman，安装 iproute2、加载 tun 模块、生成设备码，并带上 systemd 单元模板。

## 二、怎么用（和 Radmin 一样的逻辑）

1. 打开 Veyra → 填 **网络名** + **网络密码** → 「创建 / 加入网络」
2. 第一个用这个名字+密码进来的人自动成为 **房主**
3. 其他人用 **同样的网络名 + 密码** 加入即可互相看到、互相 ping
4. 每个人都自动分到一个 **100.64.0.x** 虚拟 IP，并且 **设备码**(VY-XXXX-XXXX) 与 IP 长期绑定
5. 房主可以在对端列表右键 →「踢出网络」；被踢的人会立即断开且无法再用同一设备码进入

**链路**：默认打洞直连（列表里显示"直连"）；打洞不通自动走中继（显示"中继"，服务器限速 20 Mbps）。

## 三、Windows 界面

```
┌────────────────────────────────────────────────┐
│ Veyra   设备码：VY-XXXX-XXXX   名字：DESKTOP  [改名] │
├────────────────────────────────────────────────┤
│ 网络：mynet   我的虚拟 IP：100.64.0.3  我是房主  [断开] │
│ 网络中的设备：2                                  │
│  虚拟 IP       名字      设备码      延迟   链路  身份  │
│  100.64.0.2   nodeA    VY-AAAA-1111  12 ms  直连  成员 │
│  100.64.0.4   laptop   VY-BBBB-2222  43 ms  中继  成员 │
└────────────────────────────────────────────────┘
右键某个 IP：复制 IP / 测延迟 / 踢出网络（仅房主）
```

- 无控制台窗口（GUI 程序）
- 首次运行自动生成设备码，保存在 `%APPDATA%\Veyra\config.json`
- 启动参数（自动化用）：`veyra-win.exe --net 网络名 --pass 密码 --server IP:7777`

## 四、Linux 命令

```bash
veyra                                       # 帮助
veyra join <网络名> --password <密码>        # 创建/加入网络（默认三层 L3）
veyra join <网络名> --password <密码> --l2   # 二层模式（广播/ARP 更完整）
veyra status                                # 我的设备码/IP/是否房主 + 对端表
veyra peers                                 # 只列对端
veyra ping 100.64.0.4                       # 测某台设备延迟
veyra kick VY-AAAA-1111                     # 房主踢人
veyra rename 我的电脑                        # 改自己的名字
veyra device                                # 查看本机设备码
```

后台常驻：

```bash
printf 'VEYRA_NET=网络名\nVEYRA_PASS=密码\n' > /etc/veyra/node.conf
systemctl enable --now veyra-node
```

## 五、服务器端（总控）

| 项 | 值 |
|---|---|
| 地址 | `150.242.246.20:7777`（UDP + TCP） |
| 服务 | `veyra-supernode`（systemd） |
| 下载站 | `veyra-files`（80 端口，`/srv/veyra`） |
| 指标 | `http://150.242.246.20:9177/metrics` |
| 网络状态 | `/var/lib/veyra/state.json`（网络、房主、封禁名单、设备↔IP 绑定） |

```bash
systemctl status veyra-supernode veyra-files
journalctl -u veyra-supernode -f
curl -s 127.0.0.1:9177/metrics
```

启动参数：`--relay-mbps 20`（中继限速）、`--state-dir /var/lib/veyra`。

## 六、密钥与安全

- 数据面加密密钥 = `sha256("veyra-data" ‖ 密码 ‖ 网络名)`，**服务器不保存密码**，只保存
  校验值 `sha256("veyra-auth" ‖ 密码 ‖ 网络名)`，因此服务器无法解密流量
- 换密码 = 换密钥：老成员必须用新密码重新加入
- 房主踢人 = 该网络内永久封禁该设备码

## 七、排障

| 现象 | 处理 |
|---|---|
| 加不进网络，提示"网络密码错误" | 网络名/密码不一致；注意大小写 |
| 提示"你已被房主移出该网络" | 找房主解除（当前版本需重建网络名或房主重新拉群） |
| 列表里一直是"中继" | 双方 NAT 都较严格；中继可用但限速 20 Mbps |
| 连上但没有 IP | 检查防火墙是否放通 UDP 7777 出站；Windows 首次安装驱动后建议重开程序 |
| Windows 中文显示方块 | 已在 0.6.0 修复（加载系统微软雅黑/黑体），若仍异常请反馈 |
## 八、封禁与解封（v0.6.1）

被房主踢出的设备会进入该网络的**封禁名单**，再连接会提示「你已被房主移出该网络」。

**房主解封**
- Windows：界面里「已封禁的设备」那一行，点「解封 VY-XXXX-XXXX」
- Linux：`veyra unban VY-XXXX-XXXX`（本机需已连在同一个网络里）

**服务器管理员解封**（房主不在线也能操作，需在服务器本机 root）
```bash
veyra admin nets                      # 看所有网络/房主/封禁
veyra admin bans yake114514           # 看某个网络的封禁名单
veyra admin unban yake114514 VY-PUZG-DBQR
veyra admin ban   yake114514 VY-XXXX-XXXX
```
`veyra admin` 走本机 socket `/run/veyra-admin.sock`（权限 600，仅 root）。
## 九、多网络（v0.6.2）

一台机器可以**同时加入多个网络**，每个网络独立网段、独立虚拟 IP，互不冲突。

- 服务端按网络自动分配 `100.64.X.0/24`（X 从 0 起，状态存 `/var/lib/veyra/state.json`）
- Windows：左侧「网络」列表，点「＋ 加入网络」再填一个网络名+密码即可并存；
  每个网络有独立的虚拟网卡（Veyra0、Veyra1…）与虚拟 IP
- Linux：每次 `veyra join` 自动占一个槽位（网卡 `veyra0/veyra1…`、端口 `7778+N`），
  `veyra status` 会把所有网络一起列出来；对某个网络操作时用 `VEYRA_SOCK=/run/veyra-N.sock`

服务器地址已**内置**（`150.242.246.20:7777`），客户端界面不再显示、也无法修改。
## 十、后台运行（v0.6.3）

`veyra join` 现在**默认后台运行**：拿到虚拟 IP 后立刻返回命令行，进程常驻。

```
$ veyra join --password yake114514 yake114514
✅ 已加入网络 yake114514
   虚拟 IP : 100.64.2.4
   设备码  : VY-72YD-MFV3
   槽位    : 0（后台运行，日志 /var/log/veyra-0.log）
   退出网络: veyra leave yake114514
```

- 每个网络一个后台进程（槽位 0/1/…），日志 `var/log/veyra-<槽位>.log`
- `veyra status` 列出全部网络；`veyra leave [网络名]` 退出
- 调试要看实时输出：`veyra join ... --foreground`
- 开机自启用 systemd（安装脚本已生成模板，内含 `--foreground`）：
  ```bash
  printf 'VEYRA_NET=网络名\nVEYRA_PASS=密码\n' > /etc/veyra/node.conf
  systemctl enable --now veyra-node
  ```
- 密码错误/网络不存在会立刻报错退出，不会在后台空转
## 十一、常见错误：`TUNSETIFF 失败 / Device or resource busy`

说明 `veyra0` 这类虚拟网卡被别的进程占着了（通常是之前某个实例没退干净）。

现在客户端会**自动换名**（veyra0 占用 → 自动用 veyra1…veyra9），一般无需干预。
如果还想彻底清理：

```bash
veyra cleanup      # 退出所有网络 + 删除遗留网卡和 socket（不影响服务器上的 supernode）
```

对应日志：`/var/log/veyra-<槽位>.log`。
## 十二、多网络下的命令用法（v0.6.4）

同时加入多个网络时，除 `status` 外的命令需要指定操作哪个网络：

```bash
veyra status                      # 列出所有网络（不需要参数）
veyra peers  --net 网络名
veyra ping 100.64.x.y --net 网络名
veyra rename 新名字 --net 网络名
veyra kick  VY-XXXX-XXXX --net 网络名
veyra unban VY-XXXX-XXXX --net 网络名
veyra leave  [网络名]             # 不带参数退出全部
```

只有**一个**网络在运行时，这些命令会自动定位，不用加 `--net`。
## 十三、支持架构（v0.7.3 起）

| 平台 | 架构 | 安装包 / 二进制 |
|---|---|---|
| Windows | x86_64 | `Veyra-Setup-0.7.3.exe` |
| Windows | i386（32 位） | `Veyra-Setup-0.7.3-x86.exe` |
| Linux | x86_64 | `veyra-linux-amd64` |
| Linux | i386 | `veyra-linux-i386` |
| Linux | arm64 (aarch64) | `veyra-linux-arm64` |
| Linux | armv7 (armhf) | `veyra-linux-armv7` |

Linux 端全部是 **musl 静态编译**，不依赖 glibc 版本，任何发行版（含 Alpine、老版本 CentOS）都能直接跑。
安装脚本按 `uname -m` 自动选择：

```
x86_64 / amd64            → veyra-linux-amd64
i386 / i686 / x86         → veyra-linux-i386
aarch64 / arm64           → veyra-linux-arm64
armv7l / armv6l / armhf   → veyra-linux-armv7
```
## 十四、总服务器（150.242.246.20）基础设施

### 服务清单

| 服务 | 作用 | 端口 |
|---|---|---|
| `caddy` | 官网 + 下载站（自动 HTTPS/HTTP3） | 80 / 443 |
| `veyra-supernode` | 会合 + 中继 | 7777 tcp+udp |
| `veyra-admin-ip` | 管理员 IP 变更 → 自动更新 SSH 白名单 | 8787 |
| `metrics`（supernode 内置） | 运行指标，仅本机可读 | 9177 |

站点根目录 `/srv/veyra/www`，证书 `/etc/caddy/certs/`（`*.axzt.top` 通配符，Let's Encrypt）。

### 防火墙（ufw）

```
状态：active，默认拒绝入站、允许出站
放行：
  80/tcp、443/tcp            官网
  7777/tcp、7777/udp         Veyra 会合/中继
  8787/tcp                   管理员 IP 上报（token 保护）
  65534/tcp  ← 仅管理员 IP    SSH
  9177/tcp   ← 仅 127.0.0.1   指标
```

改规则后务必确认新连接仍能登录：

```bash
ufw status numbered
veyra-admin-ip status
```

### 管理员 IP 自动更新（SSH 白名单）

由两部分组成：

| 组件 | 跑在哪 | 作用 |
|---|---|---|
| `veyra-ssh-guard` | **管理员本机**（Linux，systemd 常驻） | 每 60 秒问服务器"你看到的我是哪个 IP"，变化就立刻上报 |
| `veyra-admin-ip` | 总服务器（systemd 常驻） | 接收上报，改 ufw 里 SSH 端口的放行 IP |

**为什么必须在本机跑**：公网 IP 只有"从外面看"才准确。本机自测拿到的是内网地址
（NAT 后面就是 192.168.x.x），所以由服务器回传它看到的源 IP，再据此放行。

**安装（管理员本机，一次性）**：

```bash
# 1) 拿到服务器上的 token
ssh -p 65534 root@150.242.246.20 'veyra-admin-ip token'

# 2) 在本机配置并安装
curl -fsSL https://veyra.axzt.top/download/veyra-ssh-guard -o /usr/local/bin/veyra-ssh-guard
chmod +x /usr/local/bin/veyra-ssh-guard
sudo veyra-ssh-guard init --server http://150.242.246.20:8787 --token <TOKEN>
sudo veyra-ssh-guard install      # 注册 systemd 并开机自启

# 3) 查看
veyra-ssh-guard status
journalctl -u veyra-ssh-guard -f
```

**安全设计**：

- 服务端只认 **TCP 连接的真实源 IP**，忽略 `X-Forwarded-For` 等可伪造头
- 删除旧 IP 规则前检查该 IP 是否仍有活动 SSH 连接，有则跳过 —— 不会踢掉当前会话
- 最多同时保留 3 个 IP（换网络时会自动淘汰最旧的）
- **兜底**：即使守护没跑，任何一次成功 SSH 登录也会被服务器的日志扫描自动加入白名单 —— 永不自锁
- 换电脑/换网络：在新设备上跑一次 `veyra-ssh-guard once`（或访问上报地址）即可恢复

**服务器侧常用命令**：

```bash
veyra-admin-ip status              # 白名单/ufw 现状
veyra-admin-ip set 1.2.3.4         # 手动放行
veyra-admin-ip token [--rotate]    # 查看/轮换 token
```

### 证书续期

当前用静态证书（有效期至 2027-01-24）。`veyra.axzt.top` 的 DNS 指向本机后，
可把 Caddyfile 里的 `tls` 行删掉改为自动 ACME（Caddy 会自动申请并续期），然后 `systemctl reload caddy`。