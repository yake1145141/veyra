# 更新日志

## 1.0.0（2026-12-04）正式版

### 开源

- **服务端、Windows 客户端、Android 客户端、Linux 客户端、共享核心全部开源**（MIT）
- 新增 `LICENSE`、`NOTICE`、`THIRD_PARTY_LICENSES.md`、`SECURITY.md`、`CONTRIBUTING.md`、`CODE_OF_CONDUCT.md`
- 补充 Docker / systemd / 安装脚本等部署交付物

### 服务端（可自建）

- 新增 TOML 配置文件（`veyra-server.example.toml`），所有参数可配且有合法性校验
- 新增 `veyra-server` 独立入口（按文件名自动进入服务端模式）
- **安全修复**：指标接口由 `0.0.0.0:9177` 改为默认 `127.0.0.1:9177`，不再默认暴露公网
- **修复**：TCP 回退监听此前固定绑定 `0.0.0.0`，现在跟随 `bind` 中的主机地址
- 中继限速、空闲超时、TCP 回退开关全部可从配置调整
- 新增 `deploy/install-server.sh`（安装/升级/回滚/卸载，幂等）
- 新增 `Dockerfile`、`docker-compose.yml`、`.dockerignore`

### 客户端

- **新增：客户端可修改服务器地址，无需重新编译**
  - Windows：托盘 →「服务器设置…」，配置持久化到 `config.json`
  - Android：菜单 →「服务器设置」，含 TCP 连通性测试
  - Linux：全局 `--server`、`VEYRA_SERVER` 环境变量、配置文件三级优先级
- 修复断电后双实例抢占虚拟网卡导致「显示已入网但无 IP」（互斥量 + 窗口探测 + 会话自愈）
- 降低杀软/沙箱误报：移除进程枚举、更新文件移出 `%TEMP%`

### 文档

- 新增 `docs/zh-CN/`：快速开始、服务端部署、客户端服务器配置、隐私政策、用户协议

### 已知未完成

见 `FINAL_1.0.0_REPORT.md`「未完成项」：密码学设备身份、Argon2id 协议升级、
多节点高可用、UI 全面重做、CI 矩阵、代码签名。
