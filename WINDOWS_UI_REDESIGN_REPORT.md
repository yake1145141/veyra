# Windows 客户端 UI 重构报告

生成时间：2026-12-05　版本：1.0.0　提交：`f7b92a5`

> 本报告只写**实际做过的改动与实测结果**。
> 尚未解决的问题在第十节单独列出，不写入已完成列表。

---

## 一、原 UI 架构

重构前 `windows-client/src/` 是 7 个文件、**3,725 行**（136,563 字节）的
纯 Win32 程序，其中界面逻辑几乎全部集中在 `main.rs`：

| 文件 | 行数 | 字节 | 职责 |
|---|---:|---:|---|
| `src/main.rs` | 1,437 | 54,111 | **全部 UI**：窗口、控件、消息循环、ListView |
| `src/engine.rs` | 741 | 28,061 | 网络引擎（与 UI 无关，可复用） |
| `src/diag.rs` | 539 | 19,984 | 诊断报告（内部有 MessageBox） |
| `src/wintun.rs` | 302 | 12,039 | Wintun FFI |
| `src/update.rs` | 290 | 9,108 | 自动更新（内部有 MessageBox） |
| `src/protocol.rs` | 236 | 7,025 | 协议类型 |
| `src/identity_store.rs` | 180 | 6,235 | DPAPI 身份存储 |

另有 `res/veyra.rc`、`res/veyra.manifest`、`installer/veyra.iss`（Inno Setup）。

### 原生控件清单（已全部移除）

| 控件 | 用途 | 处理 |
|---|---|---|
| `ListView` + `LVM_INSERTITEM` + `LVM_INSERTGROUP` | 设备表格 | 删除，改 Vue 表格 |
| `STATIC` | 标签（设备码、状态栏、提示） | 删除，改 CSS 排版 |
| `EDIT`（`ES_AUTOHSCROLL`） | 网络名/密码/服务器输入 | 删除，改 `AppInput.vue` |
| `BUTTON`（`BS_PUSHBUTTON`） | 连接/断开/设置/保存… | 删除，改 `AppButton.vue` |
| `CreateWindowExW("SysListView32")` 分组 | 房主/成员分组 | 删除，改排序 |
| `MessageBoxW` | 所有提示与确认 | **全部删除**（含 update.rs / diag.rs 内的） |
| `GetDlgItem` / `SetWindowTextW` | 控件读写 | 删除 |
| `HFONT` / `CreateFontW` 自绘字体 | 中文显示 | 删除，改 CSS 字体栈 |
| `WM_COMMAND` 消息分发 | 事件处理 | 删除，改 Vue 事件 |
| 窗口消息循环 `GetMessageW` | 主循环 | 改为 Tauri 事件循环 |

### 必须保留的系统集成（已迁移，非删除）

| 能力 | 原实现 | 新实现 |
|---|---|---|
| 系统托盘 | `Shell_NotifyIconW` + 手写 `WM_TRAY` | Tauri `TrayIconBuilder` + 原生菜单 |
| 单实例 | `CreateMutexW` + `GetLastError()==183` | `tauri-plugin-single-instance` |
| 开机自启 | `reg add HKCU\...\Run` + 计划任务 | HKCU Run 键（去掉计划任务，见下） |
| 提权 | `ShellExecuteW("runas")` | 同左（保留） |
| 剪贴板 | `OpenClipboard`/`SetClipboardData` | 同左（保留） |
| 窗口管理 | `ShowWindow`/`SetForegroundWindow` | Tauri Window API |
| 关闭到托盘 | `WM_CLOSE` 里 `ShowWindow(SW_HIDE)` | `CloseRequested` 事件里 `window.hide()` |

> **开机自启的一处有意改动**：旧实现同时写注册表 Run 键**和**计划任务，
> 且计划任务带 `--elevated`，导致每次登录都弹一次 UAC。对一个常驻托盘工具
> 这是明显的体验问题，改为只写 HKCU Run 键（不需要管理员、不弹 UAC）。

---

## 二、新 UI 架构

```
windows-client/
├── src-tauri/                 Rust 后端
│   ├── src/
│   │   ├── main.rs            Tauri 组装：托盘、单实例、窗口关闭策略
│   │   ├── commands/mod.rs    32 个 Tauri command（前端唯一入口）
│   │   ├── bridge.rs          引擎快照 / 日志 → 前端事件
│   │   ├── state.rs           AppState（设置 + 多网络引擎）
│   │   ├── config.rs          配置读写（兼容旧 config.json）
│   │   ├── dto.rs             前后端数据契约 + 状态机
│   │   ├── logs.rs            环形日志 + 级别归类 + 导出
│   │   ├── services/          提权、剪贴板、开机自启、系统动画偏好
│   │   ├── engine.rs          ← 原样迁移，未改动网络逻辑
│   │   ├── wintun.rs          ← 原样迁移
│   │   ├── identity_store.rs  ← 原样迁移
│   │   ├── protocol.rs        ← 原样迁移
│   │   ├── update.rs          ← 重写：去掉 MessageBox，改为返回结构化结果
│   │   └── diag.rs            ← 微调：save_and_show → save_report（去掉弹窗）
│   ├── wintun/                x64 / x86 / arm64 驱动
│   └── tauri.conf.json
├── src/                       Vue 3 前端
│   ├── main.ts
│   ├── App.vue                布局 + 事件订阅 + 主题
│   ├── styles/tokens.css      设计令牌（65 个变量名，99 处声明）
│   ├── styles/global.css      基础样式 + 过渡动画
│   ├── types/index.ts         与 Rust 侧一一对应的类型
│   ├── services/bridge.ts     invoke/listen 封装
│   ├── stores/app.ts          Pinia 状态
│   ├── composables/useTheme.ts
│   ├── components/
│   │   ├── layout/TitleBar.vue      自绘标题栏
│   │   ├── layout/Sidebar.vue       左侧导航
│   │   ├── StatusOrb.vue            连接状态指示器
│   │   └── ui/                      Button / Card / Input / Switch / Modal / Toasts
│   └── views/                 Dashboard / Networks / Devices / Logs / Settings / About
├── index.html
├── package.json
├── vite.config.ts
└── tsconfig.json
```

### 数据流

```
       ┌──────────────┐   invoke(32 个命令)   ┌─────────────────┐
       │  Vue 3 前端  │ ────────────────────► │  commands/      │
       │              │                       │  （校验+转发）  │
       │  Pinia store │ ◄──────────────────── │  AppState       │
       └──────────────┘   emit(5 类事件)      └────────┬────────┘
              ▲                                        │ Cmd
              │                                        ▼
       ┌──────┴───────┐                        ┌──────────────┐
       │  bridge.rs   │ ◄── 600ms 轮询快照 ─── │ Engine 线程  │
       │ （变化才推） │ ◄── mpsc 日志通道 ──── │ （未改动）   │
       └──────────────┘                        └──────────────┘
```

五类事件：

| 事件 | 方向 | 频率 | 内容 |
|---|---|---|---|
| `net://snapshots` | Rust → 前端 | 变化时（约 600ms 轮询，**内容变化才发**） | 全部网络快照 |
| `log://entries` | Rust → 前端 | 批量（≤200 条/次，500ms 兜底） | 日志条目 |
| `net://changed` | Rust → 前端 | 连接/断开/忘记网络时 | 空 |
| `settings://changed` | Rust → 前端 | 保存设置时 | 空 |
| `diag://requested` | Rust → 前端 | 点击托盘「生成诊断报告」时 | 空 |

**关键设计：只有内容真的变化才 emit。** 轮询不是问题，无脑每次 emit 才是——
后者会让 Vue 每 600ms 重渲染一次，既费 CPU 又会打断动画。

---

## 三、技术选型

| 层 | 选型 | 理由 |
|---|---|---|
| 桌面框架 | **Tauri 2** | 复用现有 Rust 引擎，不重写网络层；安装包 2 MB 而非 Electron 的 80 MB+ |
| 前端 | **Vue 3 + TypeScript** | 组合式 API 适合这种「一个 store + 多页面」的结构；TS 让前后端契约可检查 |
| 构建 | **Vite 6** | 冷启动快，产物按依赖分块 |
| 状态 | **Pinia** | 官方方案，devtools 可用 |
| 图标 | **@lucide/vue** | 统一线框风格；原计划用 `lucide-vue-next`，但它已标记弃用，换成维护中的包 |
| 样式 | 手写 CSS + CSS Variables | 不引 UI 框架，避免「Bootstrap 默认模板感」 |
| 打包 | **NSIS**（Tauri 内置） | 体积小、支持静默安装、可按用户/按机器安装 |

**没有做的事**：没有引入 Element Plus / Naive UI / Tailwind。理由是这个界面
只有 16 个 .vue 组件，引框架反而会被它的默认视觉语言绑住，最终看起来像通用后台。

---

## 四、删除或替换的原生 UI 模块

已删除（连同 `windows-client-legacy/` 整个目录；旧版本可从 git commit
`79998a4` 完整取回）：

| 被删除的符号 | 说明 |
|---|---|
| `wWinMain` / `CreateWindowExW` / 窗口过程 | 改用 Tauri 窗口（`tauri.conf.json` + `Window` API） |
| `WM_COMMAND` 消息分发 | 改用 Vue 事件与 32 个 `#[tauri::command]` |
| `GetMessageW` / `TranslateMessage` / `DispatchMessageW` 主循环 | 改用 Tauri 事件循环 |
| `InitCommonControlsEx` / `WC_LISTVIEW` | 列表改 Vue 渲染 |
| `add_column` / `insert_group` / `add_row_g` | ListView 行列操作 |
| `get_text` / `set_text` / `make_font` / `set_font` | 控件读写与字体设置 |
| `tray_add` / `tray_del` / `WM_TRAY` 处理 | 改 Tauri `TrayIconBuilder` + 原生菜单 |
| `CreateMutexW` + `GetLastError()==183` 单实例检测 | 改 `tauri-plugin-single-instance` |
| `open_server_dialog` | 改 Vue 弹窗 |
| `refresh`（刷新 ListView 全量重建） | 改 Vue 响应式渲染 |
| `sync_identity` | 改 Vue 双向绑定 |
| `warn_no_admin` | 改 toast |
| `activate_existing` | 改单实例插件回调 |
| `res/veyra.rc` / `res/veyra.manifest` | 资源改由 `tauri-build` 生成 |
| `installer/veyra.iss` / `veyra-x86.iss` | 改用 Tauri NSIS |
| `update.rs` 的 `msg()` 与所有 `MessageBoxW` | 改为返回 `UpdateInfo` 结构 |
| `diag.rs` 的 `save_and_show(body, hwnd)` | 改为 `save_report(body) -> PathBuf` |

**`src/main.rs` 整文件删除，共 1,437 行。** 加上 `diag.rs` / `update.rs` 里的
弹窗代码与 Inno Setup 脚本，本轮移除的 Win32 UI 代码约 1,600 行。

---

## 五、保留的 Rust 核心模块

下面用**归一化换行后逐字节比对**的方式说明哪些文件真的没动（CRLF 差异不算改动）：

| 文件 | 旧 → 新 | 结论 |
|---|---|---|
| `wintun.rs` | 302 → 302 行 | **完全未改动**（逐字节相同） |
| `identity_store.rs` | 180 → 180 行 | **完全未改动**（逐字节相同） |
| `protocol.rs` | 236 → 236 行 | **完全未改动**（逐字节相同） |
| `engine.rs` | 741 → 768 行 | 改动：`log_line` 接入 `logs::record`；新增流量计数器 |
| `diag.rs` | 539 → 530 行 | 改动：去掉 MessageBox，`save_and_show`→`save_report` |
| `update.rs` | 290 → 281 行 | 改动：重写为纯逻辑，去掉全部弹窗 |

三个协议与驱动层文件一行未改，这是「没有为了换 UI 而重写网络层」的直接证据。

### 引擎的唯一功能性增强

原引擎不统计流量，因此总览页的「上传/下载速度」没有数据源。为了不用假数据糊弄，
在数据面的收发点加了两个 `Arc<AtomicU64>` 计数器：

```rust
// 收：只有真实载荷才计数，不含帧头与加密开销
P::KIND_DATA | P::KIND_DATA_L3 => {
    recv_bytes.fetch_add(f.body.len() as u64, Ordering::Relaxed);
    wn.send(&f.body);
}

// 发：按实际发出去的份数计（局域网帧可能投递给多个对端）
sent_bytes.fetch_add(payload.len() as u64 * fanout, Ordering::Relaxed);
```

用原子量而不是锁快照：高包率下锁 `Mutex<Snapshot>` 会明显拖慢转发。
前端每秒采样一次做差分，并用 0.55/0.45 指数平滑避免数字跳动。

---

## 六、新增的前端组件

| 组件 | 行数 | 说明 |
|---|---:|---|
| `App.vue` | 203 | 布局 + 事件订阅 + 主题应用 |
| `layout/TitleBar.vue` | 172 | 自绘窗口控件；`data-tauri-drag-region` 拖动；关闭走自定义命令以遵守「关闭行为」设置 |
| `layout/Sidebar.vue` | 236 | 导航；选中项用左侧 2px 强调条 + 淡背景；底部显示连接状态与设备码 |
| `StatusOrb.vue` | 247 | 连接状态指示器；SVG 描边进度环；4 种状态各自不同的动效 |
| `ui/AppButton.vue` | 171 | 5 种变体 × 3 种尺寸；按压下沉 0.5px 而非夸张缩放 |
| `ui/AppCard.vue` | 81 | 卡片容器 |
| `ui/AppInput.vue` | 188 | 聚焦光晕、错误态、密码显示切换、Enter 提交 |
| `ui/AppSwitch.vue` | 107 | 开关 |
| `ui/AppModal.vue` | 144 | 弹窗；Esc 关闭、遮罩关闭、进出场动画 |
| `ui/AppToasts.vue` | 107 | 通知；左侧 2px 色条区分严重程度 |
| `views/DashboardView.vue` | 738 | 总览 |
| `views/NetworksView.vue` | 553 | 网络管理 + 创建/加入表单 |
| `views/DevicesView.vue` | 740 | 设备表格 + 自绘右键菜单 + 二次确认 |
| `views/LogsView.vue` | 444 | 日志查看器 |
| `views/SettingsView.vue` | 979 | 设置（5 个分区） |
| `views/AboutView.vue` | 262 | 关于 |

**前端规模（实测）**：23 个文件、**6,334 行**、157,485 字节：

| 类型 | 文件数 | 行数 | 字节 |
|---|---:|---:|---:|
| `.vue` | 16 | 5,372 | 132,442 |
| `.ts` | 5 | 535 | 15,730 |
| `.css` | 2 | 427 | 9,313 |

### 设计体系

`tokens.css` 里 65 个变量名（深浅色共 99 处声明），全部颜色/间距/圆角/动效都从这里派生：

```css
:root {
  --bg: #0d0f14;        --surface: #171b24;
  --text: #e9edf4;      --text-dim: #8d98aa;
  --accent: #4c8dff;    --success: #35c67c;
  --danger: #ec6161;    --warning: #e2a63d;
  --r-sm: 6px; --r-md: 10px; --r-lg: 14px; --r-xl: 18px;
  --dur-fast: 130ms; --dur: 190ms; --dur-slow: 300ms;
  --ease: cubic-bezier(0.2, 0.8, 0.2, 1);
}
```

深色为默认，浅色覆盖同名变量。组件里**没有任何硬编码色值**——
这是深浅色切换不会漏改的前提。

刻意避开的做法：无彩虹渐变、无粉色、无玻璃拟态堆叠、无巨大标题、
卡片不加彩色图标、边框始终 1px 且低对比。

---

## 七、功能接入情况

| 功能 | 状态 | 后端命令 | 备注 |
|---|---|---|---|
| 加入/创建网络 | ✅ | `connect` | 校验空值/长度/空格/地址格式 |
| 断开网络 | ✅ | `disconnect` | 等引擎真的停下再返回 |
| 忘记网络 | ✅ | `forget_network` | 二次确认 |
| 多网络并存 | ✅ | `list_networks` | 每网络独立网卡与端口 |
| 设备列表 | ✅ | `get_snapshots` | 实时来自引擎快照 |
| 复制 IP | ✅ | `copy_text` | 走系统剪贴板 |
| 测试延迟 | ✅ | `ping_peer` | 结果由引擎回填 |
| 改我的名字 | ✅ | `rename_self` | 长度校验 |
| 踢出（含吊销） | ✅ | `kick_device` | 二次确认，说明会吊销身份 |
| 解除封禁 | ✅ | `unban_device` | 房主可见 |
| 服务器地址 | ✅ | `save_settings` | 格式校验，支持 IPv6 方括号 |
| 备用服务器 | ✅ | `save_settings` | 可一键换主 |
| 服务器连通测试 | ✅ | `test_server` | **只测 TCP**，界面明确标注不代表 UDP |
| 固定 UDP 端口 | ✅ | `connect` | 端口被占用时自动回落槽位端口 |
| 开机自启 | ✅ | `set_autostart` / `get_autostart` | 以注册表实际值为准，不信配置文件 |
| 关闭行为 | ✅ | `close_window` | 托盘 / 退出 |
| 启动时自动连接 | ✅ | — | 前端 bootstrap 时按设置执行 |
| 主题切换 | ✅ | `save_settings` | 实时预览，保存后落盘 |
| 动画开关 | ✅ | `save_settings` | 同时尊重系统「减少动画」 |
| 实时日志 | ✅ | `get_logs` / `onLogEntries` | 级别筛选、关键词、自动滚动 |
| 导出日志 | ✅ | `export_logs` | 导出到桌面并自动定位 |
| 诊断报告 | ✅ | `run_diagnostics` | 托盘菜单也可触发 |
| 检查更新 | ✅ | `check_update` | 未配置更新源时明确提示 |
| 安装更新 | ✅ | `install_update` | 下载 + SHA256 校验 + 提权安装 |
| 托盘 | ✅ | — | 显示/诊断/退出；提示跟随连接状态 |

### 明确「不做假开关」的三处

原始需求里列了「自动重连」「连接策略」「中继策略」，但后端并没有对应可配置项。
我没有放三个点了没用的滑块，而是改成**事实说明**：

* 自动重连 —— 引擎内置，始终开启（注册失败 2 秒重试；密码错/被移出/时钟偏差
  这类重试无效的错误会停止）；
* 连接策略 —— 局域网直连 → 打洞 → 中继 → TCP 回退，自动选择；
* 中继策略 —— 这是**服务端**参数 `relay_mbps`，客户端无权改。

### 状态机：不允许「显示已连接但实际没连」

`dto.rs` 里集中判定，前端只消费：

```rust
pub fn phase_of(snap: &Snapshot) -> Phase {
    if snap.err.is_some()      { return Phase::Failed; }
    if !snap.running           { return Phase::Idle; }
    if !snap.my_vip.is_empty() { return Phase::Connected; }  // 只有拿到 VIP 才算连上
    if !snap.peers.is_empty()  { return Phase::Reconnecting; }
    Phase::Connecting
}
```

延迟未知时显示「—」而不是 `0 ms`（引擎用 `rtt_ms == 0` 表示未测出，
DTO 里转成 `null`）。

---

## 八、构建结果

全部在本机实际执行。

### 8.1 前端

```
$ npx vue-tsc --noEmit
（无输出，0 错误）

$ npx vite build
dist/index.html                  0.55 kB │ gzip:  0.31 kB
dist/assets/index-*.css         47.74 kB │ gzip:  8.32 kB
dist/assets/icons-*.js          27.51 kB │ gzip:  6.16 kB
dist/assets/index-*.js          79.44 kB │ gzip: 25.67 kB
dist/assets/vue-*.js            87.22 kB │ gzip: 34.60 kB
✓ built in 2.96s
```

前端总计 242.5 KB，gzip 后 74.8 KB。

### 8.2 后端

```
$ cargo check --target x86_64-pc-windows-gnu
（0 error，0 warning）

$ cargo build --release --target x86_64-pc-windows-gnu
Finished `release` profile [optimized] target(s) in 1m 13s
```

### 8.3 安装包

```
$ npx tauri build --target x86_64-pc-windows-gnu --bundles nsis
Finished 1 bundle at:
  bundle/nsis/Veyra_1.0.0_x64-setup.exe (2.03 MiB)
```

### 8.4 产物

| 文件 | 大小 | 说明 |
|---|---|---|
| `veyra-desktop.exe` | 5,966,848 B | 主程序 |
| `wintun.dll` | 427,552 B | 必需 |
| `WebView2Loader.dll` | 160,880 B | 必需 |
| `Veyra_1.0.0_x64-setup.exe` | 2,131,123 B | NSIS 安装包 |

### 8.5 一句必须写下来的坑：不要用 `cargo build` 打生产包

`cargo build --release` **不会**启用 `tauri/custom-protocol` 特性，Tauri 会把
它当成开发模式，窗口会去连 `http://localhost:5173`（devUrl），表现为
`ERR_CONNECTION_REFUSED` 的白页。生产二进制只能由 CLI 产出：

```powershell
npx tauri build --target x86_64-pc-windows-gnu --bundles nsis
```

我在自查时踩了这个坑，误以为自己构建的 exe 是成品，结果测到的性能数据
是在错误页上测的。9.1 的数据已全部改用 `tauri build` 的产物重测。

### 8.6 安装 / 卸载测试（实测）

静默安装到临时目录：

```
installer exit code: 0
installed:
  uninstall.exe          83,xxx B
  veyra-desktop.exe   5,966,848 B
  WebView2Loader.dll    160,880 B
  wintun.dll            427,552 B

注册表: Veyra v1.0.0  publisher=Veyra
uninstaller exit code: 0
install dir removed: OK
```

四个文件齐全，`wintun.dll` 确实被打进安装包（不是要用户自己下载）。

---

## 九、性能测试结果

测量对象是 `tauri build` 产出的**生产二进制**（不是 `cargo build` 的开发态二进制，
原因见 8.5）。测试机：2560×1440 显示器、100% 缩放、16 核。

### 9.1 启动与内存

| 指标 | 实测值 |
|---|---|
| **启动到窗口出现** | **193 ms** |
| 主进程工作集 | 40.4 MB |
| 主进程私有内存 | 13.2 MB |
| 线程数 | 41 |
| 句柄数 | 442 |
| 进程总数 | 7（1 应用 + 6 WebView2） |
| **全部进程工作集合计** | **393.2 MB** |
| **全部进程私有内存合计** | **239.9 MB** |
| **空闲 CPU（主进程，5 秒平均）** | **0.00%** |
| 窗口标题 | `Veyra` |

进程明细（按工作集排序）：

| 进程 | 工作集 | 私有 |
|---|---:|---:|
| msedgewebview2（渲染） | 133.7 MB | 40.4 MB |
| msedgewebview2 | 74.6 MB | 35.8 MB |
| msedgewebview2 | 74.5 MB | 128.2 MB |
| veyra-desktop（主进程） | 40.4 MB | 13.2 MB |
| msedgewebview2 | 38.3 MB | 11.8 MB |
| msedgewebview2 | 21.1 MB | 7.9 MB |
| msedgewebview2（GPU） | 10.6 MB | 2.6 MB |

### 9.2 如实说明的取舍

**内存从旧 Win32 客户端的几十 MB 涨到约 393 MB。** 这是 WebView2 的固有成本——
Chromium 的渲染、GPU、网络进程各占一块。这是选择 Tauri 而非原生绘制的代价，
不是实现缺陷。空闲 CPU 为 0.00%，说明常驻开销主要在内存而非算力。

如果这个数字对你的使用场景不可接受，可选的替代路线是自绘 GPU 渲染
（egui / iced），但那样要放弃 HTML/CSS 的表现力，重新实现整套设计体系。

### 9.3 分辨率实测

用真实窗口逐一设成四档尺寸并截图核对（不是靠代码推断）：

| 分辨率 | 实测结果 |
|---|---|
| **900×600**（最小尺寸） | 侧栏完整；统计卡降为 2×2；服务器卡片下移为单列；内容区出现滚动条。无重叠、无截断 |
| **1024×768** | 2×2 统计卡；两列网格改为单列堆叠；正常滚动 |
| **1280×720** | 宽度越过 1080px 断点，统计卡回到一行 4 个；内容区左右留白收窄 |
| **1920×1080** | 侧栏固定 220px；统计卡一行 4 个；两列网格（1.35:1）；内容区不拉伸变形 |

四档都能正常使用。900×600 时纵向需要滚动，这是内容量决定的，不是布局缺陷。

### 9.4 其他性能措施

| 措施 | 实现 |
|---|---|
| 快照节流 | 600ms 轮询 + **序列化后比较**，内容不变不发事件 |
| 日志批量 | mpsc 通道 + 最多 200 条/次合并推送 |
| 前端日志上限 | 3,000 条环形，超出丢弃最旧 |
| 速度采样 | 1 秒一次，指数平滑，切网络时重置基线 |
| 减少动效 | 系统偏好 + 用户开关，CSS 变量直接置 0（不是逐个判断） |
| 动画开销 | 只用 `opacity`/`transform`，不动 `width`/`height`/`top`，避免重排 |
| 长列表 | 日志 3,000 行上限内直接渲染；设备列表用 `TransitionGroup` 做增量 |

---

## 十、尚未解决的问题

### 10.1 未验证项（我做不了的部分）

| 项目 | 原因 |
|---|---|
| **全量交互走查** | 已实测：拖动标题栏、最大化、还原、快速连接、断开、页面切换；并用 UIA 无障碍树逐字核对了总览/设置/关于三页的渲染文本（见 WINDOWS_UI_VERIFICATION.md）。但**仍未逐个点击**踢人、解封、改名、导出日志、诊断、更新这些操作按钮 |
| **Windows 缩放比例** | 测试机是 100% 缩放，**125% / 150% / 200% 未验证**。这是最可能出问题的一项：WebView2 会按 DPI 缩放 CSS 像素，若布局用了固定 px 可能在 150% 下显得局促 |
| **双机互联** | 已验证本机与服务器的完整注册握手（拿到 VIP `100.64.0.2`、成为房主）。但**「两台设备互通 / 打洞 / 中继 / 踢人」需要第二台机器**，未验证 |
| **x86（32 位）安装包** | 本机缺 i686 mingw 的 C 运行库，`i686-pc-windows-msvc` 也未装 C++ 工具链。CI 已配置该 job，但尚未实际跑过 |

> 多分辨率一项已从「未验证」移出：四档（900×600 / 1024×768 / 1280×720 / 1920×1080）
> 都已用真实窗口截图核对，结果见 9.3。

### 10.2 已知的视觉/交互待改进处

| 项 | 说明 |
|---|---|
| 托盘菜单风格 | 用系统原生菜单，无法自绘。这是 Windows 托盘 API 的限制，不在「主界面」范围内 |
| 无窗口贴边/圆角 | 使用 `decorations: false` 但未实现 Windows 11 的贴边布局（Snap Layouts）与圆角；窗口是直角 |
| 无界面缩放 | 需求里写「技术上可行时提供」，本次未做（WebView2 的 `setZoom` 可行但会连带缩放弹窗定位，需要额外调校） |
| 长列表虚拟滚动 | 日志 3,000 行上限内不虚拟化。设备数理论上限 253，也不需要 |
| 无 i18n | 界面文案硬编码中文 |

### 10.3 联调中发现并修复的两个运行时 bug

这两个在纯静态检查（`cargo check`、`vue-tsc`）下都不会暴露，只有真正跑起来才看得到：

| 现象 | 根因 | 修复 |
|---|---|---|
| 界面一直显示「后端服务不可用」，控制台报 `state not managed for field 'state' on command 'get_settings'` | `.manage(state)` 注册的是 `Arc<AppState>`，但 18 个命令声明的是 `State<'_, AppState>`。类型不匹配，Tauri 运行时按类型查找状态找不到 | 把 18 处命令签名统一改为 `State<'_, Arc<AppState>>` |
| 窗口拖不动，标题栏无反应 | 完全没有 `capabilities` 目录。Tauri 2 对 `core:` 插件命令有权限校验，`start_dragging` / `minimize` / `toggle_maximize` 未授权时被静默拒绝（不报错、不提示） | 新增 `src-tauri/capabilities/default.json`，显式授予 `core:window:allow-start-dragging`、`allow-minimize`、`allow-toggle-maximize`、`allow-is-maximized` 等 18 条权限 |

验证方式不是「看起来好了」，而是：

* 拖动：用真实鼠标输入把标题栏从 `(700,316)` 拖到 `(893,413)`，
  位移 `+193,+97` 与目标 `+200,+100` 一致，尺寸 `1176×769` 未变；
* 窗口控制：点最大化后窗口矩形变为 `(-8,-8, 2576×1408)`，即铺满 2560×1440 屏幕；
* 后端可用：界面渲染出真实数据（设备码、协议版本、服务器地址），
  并成功连上服务器拿到 VIP。

### 10.4 与旧版的兼容性注意

**安装到同一目录会与旧客户端冲突。** 本机实测发现旧 Inno Setup 版本的
`C:\Program Files\Veyra\` 仍然存在（其中是 `veyra-win.exe`），而新安装包默认
也装到 `C:\Program Files\Veyra`。两者文件名不同（`veyra-win.exe` vs
`veyra-desktop.exe`），不会互相覆盖，但会共存，卸载信息也会出现两条。

**建议：安装新版前先卸载旧的 Veyra。**

另外旧客户端的配置文件（`%APPDATA%\Veyra\config.json`）**可以直接复用**：
`config.rs` 里所有新字段都有 `#[serde(default)]`，旧文件能读进来并按新结构写回。
有单元测试覆盖这一点。

---

## 十一、交付清单

| 项 | 位置 |
|---|---|
| 新 UI 源码 | `windows-client/src/`（23 个文件，6,334 行） |
| Tauri 配置 | `windows-client/src-tauri/tauri.conf.json` |
| Rust 后端 | `windows-client/src-tauri/src/`（15 个文件，4,573 行） |
| 前后端接口 | `src-tauri/src/commands/mod.rs` + `src/services/bridge.ts` |
| 深/浅色主题 | `src/styles/tokens.css` |
| 动画 | `src/styles/global.css` + 各组件 `scoped` 样式 |
| 安装包 | `dist/Veyra_1.0.0_x64-setup.exe` |
| 构建文档 | `docs/zh-CN/BUILD.md` 第 3 节 |
| 本报告 | `WINDOWS_UI_REDESIGN_REPORT.md` |

### 如何验证

```powershell
# 1. 类型检查 + 前端构建
cd windows-client
npm install
npm run build

# 2. 直接跑（开发调试）
npx tauri dev

# 3. 打包
npx tauri build --target x86_64-pc-windows-gnu --bundles nsis

# 4. 装完验证
& "dist\Veyra_1.0.0_x64-setup.exe"
```
