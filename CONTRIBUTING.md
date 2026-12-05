# 参与开发

## 环境

- Rust 1.75+（服务端与桌面客户端）
- Node 不需要；Windows 打包需要 Inno Setup 6
- Android 构建需要 JDK 17+、Android SDK 34、NDK 26+

## 本地构建

```bash
# 服务端 + Linux 客户端
cargo build --release
cargo test

# Windows 客户端
cargo build --release --manifest-path windows-client/Cargo.toml

# Android（先编译 Rust 核心，再打 APK）
cd android && ./gradlew :app:assembleRelease
```

## 提交约定

1. 一次提交只做一件事，提交信息写清楚「为什么」。
2. 涉及协议的改动必须同时更新 `docs/zh-CN/NETWORK_PROTOCOL.md` 并注明协议版本。
3. 涉及安全逻辑的改动必须附带测试。
4. 不要提交任何密钥、token、生产环境配置。

## 代码风格

- Rust 用 `cargo fmt`，不要引入新的 unsafe 除非有明确理由并写注释。
- Kotlin 遵循 Android 官方风格。
- 中文注释可以有，但标识符统一英文。
