# Veyra 1.0.0 发行说明

## 亮点

1. **完全开源**（MIT）：服务端 + 三端客户端 + 共享核心 + 部署脚本，全部可自行编译
2. **可自建服务端**：一行脚本 / Docker 两种方式，配置项完整且带校验
3. **客户端可改服务器**：Windows 托盘、Android 菜单、Linux 命令行与环境变量，均无需重编译
4. **安全性改进**：指标接口默认只听本机；TCP 监听跟随配置主机；更新包校验 SHA256

## 产物

| 平台 | 文件 |
|---|---|
| Windows x64 | `Veyra-Setup-1.0.0-x64.exe` |
| Windows x86 | `Veyra-Setup-1.0.0-x86.exe` |
| Android | `Veyra-android-1.0.0.apk` |
| Linux 客户端 | `veyra-linux-{amd64,i386,arm64,armv7}` |
| 服务端 | `veyra-server-linux-{amd64,arm64}` |

校验：`SHA256SUMS`

## 升级说明

- 0.7.x → 1.0.0 协议**未变更**，新老客户端可互通
- 配置文件新增 `server` 字段（缺失时使用内置默认，无需手工迁移）
- 服务端新增 `veyra-server.example.toml`，旧的命令行参数仍然可用

## 注意

- 安装包**未做代码签名**，Windows 可能提示「未知发布者」
- 中继带宽是主要运营成本，请按需设置 `relay_mbps`
