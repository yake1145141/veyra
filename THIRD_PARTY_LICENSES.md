# 第三方依赖许可证

本文件列出 Veyra 运行时与构建时使用的第三方组件。许可证以其官方仓库为准；
下表为便于审计的摘要，**不构成法律意见**。

## Rust 依赖（服务端 / 共享核心 / Windows 客户端 / Android 核心）

| 组件 | 版本 | 许可证 | 用途 |
|---|---|---|---|
| anyhow | 1 | MIT OR Apache-2.0 | 错误处理 |
| clap | 4 | MIT OR Apache-2.0 | 命令行解析 |
| serde / serde_json | 1 | MIT OR Apache-2.0 | 配置与协议序列化 |
| toml | 0.8 | MIT OR Apache-2.0 | 服务端配置 |
| rand | 0.8 | MIT OR Apache-2.0 | 随机数与 nonce |
| sha2 | 0.10 | MIT OR Apache-2.0 | SHA-256（KDF/校验） |
| chacha20poly1305 | 0.10 | MIT OR Apache-2.0 | 数据面 AEAD |
| hex | 0.4 | MIT OR Apache-2.0 | 十六进制编解码 |
| libc | 0.2 | MIT OR Apache-2.0 | TUN/poll 等系统调用 |
| aes | 0.8 | MIT OR Apache-2.0 | **当前未使用**，待清理 |
| windows-sys | 0.59 | MIT OR Apache-2.0 | Windows API 绑定 |
| jni (Android) | 0.21 | MIT OR Apache-2.0 | JNI 绑定 |

## Android

| 组件 | 许可证 |
|---|---|
| Kotlin / Kotlin Standard Library | Apache-2.0 |
| AndroidX (core-ktx / appcompat / activity / recyclerview / constraintlayout) | Apache-2.0 |
| Material Components for Android | Apache-2.0 |
| Android SDK / NDK | 见 Android SDK 许可 |

## Windows 打包与驱动

| 组件 | 许可证 | 说明 |
|---|---|---|
| Inno Setup 6 | Inno Setup License（允许自由分发安装包） | 安装器 |
| Wintun (wintun.dll) | WireGuard 项目采用 MIT；Wintun 官方为 GPL-2.0 / 商业双许可 | 用户态 TUN 驱动封装 |

> **注意**：`wintun.dll` 的实际许可条款请以 WireGuard 官方仓库为准。若需闭源商业分发，
> 请自行确认 Wintun 的授权方式；本项目当前按开源方式分发。

## 需要进一步确认的项

- 官网使用的字体来自系统字体栈（不打包字体文件），无需单独授权。
- 图标 `veyra.png` / `veyra.ico` 为项目自有资源，随 MIT 发布。
- 若后续引入新的第三方资源，必须在合入前补充到本文件。
