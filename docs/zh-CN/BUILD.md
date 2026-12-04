# 从源码构建 Veyra

本文说明如何从源码构建三种客户端与服务端。所有命令都在仓库根目录执行。

## 1. 环境要求

### 通用

* **Rust 1.75 或更新**（`rustup toolchain install stable`）
* Git
* 约 2 GB 磁盘空间（含依赖编译缓存）

检查版本：

```bash
rustc --version   # 应 >= 1.75
cargo --version
```

### Linux

```bash
# Debian/Ubuntu
sudo apt-get install -y build-essential pkg-config

# Fedora/RHEL
sudo dnf install -y gcc make

# Alpine
sudo apk add build-base
```

Linux 客户端需要内核 TUN 支持：

```bash
ls /dev/net/tun || sudo modprobe tun
```

### Windows

* Visual Studio Build Tools（含 C++ 工具链）或 MinGW-w64
* 默认使用 `x86_64-pc-windows-msvc` 目标

```powershell
rustup target add x86_64-pc-windows-msvc
```

### Android

* JDK 17
* Android SDK（`compileSdk 34`）
* Android NDK（r26 或更新）
* Rust 的三个 Android 目标：

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
```

## 2. 构建服务端与 Linux 客户端

服务端和 Linux 客户端是**同一个二进制**，通过子命令区分：

```bash
cargo build --release -p veyra
```

产物：`target/release/veyra`

验证：

```bash
./target/release/veyra --version
./target/release/veyra --help
```

### 交叉编译到 ARM64

```bash
rustup target add aarch64-unknown-linux-gnu
sudo apt-get install -y gcc-aarch64-linux-gnu
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
cargo build --release --target aarch64-unknown-linux-gnu -p veyra
```

产物：`target/aarch64-unknown-linux-gnu/release/veyra`

### 32 位 x86

⚠️ **1.0.0 不提供 32 位 x86 预编译包。** 构建它需要
`i686-unknown-linux-gnu` 目标与对应的 `gcc-multilib`：

```bash
rustup target add i686-unknown-linux-gnu
sudo apt-get install -y gcc-multilib
cargo build --release --target i686-unknown-linux-gnu -p veyra
```

我们未在 CI 中验证此目标，因此**不宣称支持**。如果你构建成功并测试通过，
欢迎提交 CI 配置。

## 3. 构建 Windows 客户端

```bash
cargo build --release -p veyra-win
```

产物：`target/release/veyra-win.exe`

### 关于 Wintun 驱动

Windows 客户端依赖 [Wintun](https://www.wintun.net/) 创建虚拟网卡。
`wintun.dll` 必须与 exe 同目录。

仓库里的 `target/release/wintun/` 若存在则已包含驱动；否则需自行下载：

1. 访问 <https://www.wintun.net/> 下载对应架构的压缩包
2. 解压得到 `wintun.dll`
3. 放到 `veyra-win.exe` 同目录（或 `wintun/` 子目录）

Wintun 由 WireGuard 项目提供，GPL-2.0 或 MIT 双许可，详见
`THIRD_PARTY_LICENSES.md`。

## 4. 构建 Android APK

### 4.1 编译原生库

```bash
export NDK="$HOME/Android/Sdk/ndk/26.1.10909125"   # 改成你的 NDK 路径
export TC="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"

export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$TC/aarch64-linux-android24-clang"
export CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER="$TC/armv7a-linux-androideabi24-clang"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$TC/x86_64-linux-android24-clang"

cd android/core
cargo build --release --target aarch64-linux-android
cargo build --release --target armv7-linux-androideabi
cargo build --release --target x86_64-linux-android
```

### 4.2 拷贝到 jniLibs

```bash
cd ../..   # 回到仓库根目录
cp android/core/target/aarch64-linux-android/release/libveyra_core.so \
   android/app/src/main/jniLibs/arm64-v8a/
cp android/core/target/armv7-linux-androideabi/release/libveyra_core.so \
   android/app/src/main/jniLibs/armeabi-v7a/
cp android/core/target/x86_64-linux-android/release/libveyra_core.so \
   android/app/src/main/jniLibs/x86_64/
```

### 4.3 打包 APK

```bash
cd android
./gradlew :app:assembleRelease
```

产物：`android/app/build/outputs/apk/release/app-release.apk`

⚠️ **当前配置使用 debug 签名**（`signingConfig = signingConfigs.getByName("debug")`）。
正式分发前必须换成你自己的签名密钥，否则无法通过应用商店审核，也无法安全
地发布更新。参见 `docs/zh-CN/RELEASE.md`。

## 5. 构建 Docker 镜像

```bash
docker build -t veyra/server:1.0.0 .
```

镜像基于 `debian:bookworm-slim`，以非 root 用户（uid 10001）运行。
详见 `docs/zh-CN/DOCKER_DEPLOY.md`。

## 6. 运行测试

```bash
# 全部测试
cargo test --workspace --all-targets

# 只跑共享核心（跨平台可用）
cargo test -p veyra-core

# 只跑端到端协议测试
cargo test -p veyra-core --test protocol_e2e -- --nocapture
```

⚠️ **主 crate 的测试只能在 Unix 上链接**（依赖 `libc`）。在 Windows 上
`cargo test -p veyra` 会报 `linker 'cc' not found`。这是平台限制，不是
测试失败。CI 在 Linux 上运行主 crate 的测试。

## 7. 常见构建问题

### `linker 'cc' not found`（Linux 目标在 Windows 上构建）

Windows 上没有 Linux 交叉链接器。要么在 Linux 上构建，要么安装 MinGW 并
使用 `x86_64-pc-windows-gnu` 目标构建 Windows 产物。

### `cannot find 'unix' in 'os'`

主 crate 是 Unix-only。构建它时必须指定 Linux 目标：

```bash
cargo check --target x86_64-unknown-linux-gnu
```

### `error: no such command: ndk`

不需要 `cargo-ndk`。按第 4.1 节直接设置 `CARGO_TARGET_*_LINKER` 即可。

### Android 构建后 APK 里的 .so 还是旧的

`jniLibs` 里的 `.so` 是**提交到仓库的预编译文件**，Gradle 不会自动重新编译
Rust。改完 Rust 代码后必须重新执行第 4.1–4.2 节。

### `multiple non-default manifests` 链接警告

MinGW 工具链的已知警告，不影响产物可用性。

## 8. 校验构建产物

```bash
sha256sum target/release/veyra
```

与官方 `SHA256SUMS` 对比可确认二进制一致（需要相同的工具链与目标）。
