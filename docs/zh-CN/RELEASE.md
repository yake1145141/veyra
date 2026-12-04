# 发布流程

本文说明如何发布一个 Veyra 版本。面向维护者。

## 1. 发布前检查清单

按顺序完成，不要跳过：

- [ ] `cargo test --workspace --all-targets` 全绿（Linux 上）
- [ ] `cargo clippy --all-targets -- -D warnings` 无警告
- [ ] `cargo fmt --all -- --check` 通过
- [ ] Windows 客户端能构建：`cargo build --release -p veyra-win`
- [ ] Android 三种 ABI 的 `.so` 已重新编译并提交到 `jniLibs`
- [ ] APK 能构建且能安装启动
- [ ] `veyra-server.example.toml` 能通过 `ServerFile::parse`（有测试覆盖）
- [ ] 文档里的命令都实际执行过（至少是新增/修改的部分）
- [ ] `CHANGELOG.md` 已更新
- [ ] `RELEASE_NOTES.md` 已更新
- [ ] `version.json` 里的版本号正确
- [ ] `FINAL_1.0.0_REPORT.md` 里的「未完成」列表仍然准确

**最后一项最重要。** 如果某个功能其实没做完，报告里必须如实标注，不能
因为「这次想发版」就悄悄挪到已完成列表。

## 2. 版本号规则

采用语义化版本 `MAJOR.MINOR.PATCH`：

* **MAJOR**：协议不兼容变更（如 1.x → 2.0 改了密钥派生）
* **MINOR**：向后兼容的功能新增
* **PATCH**：向后兼容的问题修复

协议版本（`PROTO_VERSION`）与产品版本独立。改了线协议必须同时提升
`PROTO_VERSION`，并确保老客户端收到明确的 `upgrade_required`。

## 3. 构建产物

### 3.1 Linux（amd64 / arm64）

```bash
# amd64
cargo build --release --target x86_64-unknown-linux-gnu -p veyra
cp target/x86_64-unknown-linux-gnu/release/veyra dist/veyra-linux-amd64
strip dist/veyra-linux-amd64

# arm64（需要交叉工具链，见 BUILD.md）
cargo build --release --target aarch64-unknown-linux-gnu -p veyra
cp target/aarch64-unknown-linux-gnu/release/veyra dist/veyra-linux-arm64
strip dist/veyra-linux-arm64
```

### 3.2 Windows

```bash
cargo build --release -p veyra-win
cp target/release/veyra-win.exe dist/veyra-win-x64.exe
# Wintun 驱动必须一起打包
cp -r target/release/wintun dist/wintun
```

### 3.3 Android

```bash
# 1. 重编三种 ABI（见 BUILD.md 第 4 节）
# 2. 拷贝到 jniLibs
# 3. 打包
cd android && ./gradlew :app:assembleRelease
cp app/build/outputs/apk/release/app-release.apk ../dist/veyra-android.apk
```

## 4. 签名

### 4.1 Android APK（必须）

⚠️ **当前 `android/app/build.gradle.kts` 使用 debug 签名。** 正式发布前必须
替换：

```kotlin
android {
    signingConfigs {
        create("release") {
            storeFile = file(System.getenv("VEYRA_KEYSTORE") ?: "release.jks")
            storePassword = System.getenv("VEYRA_KEYSTORE_PASS")
            keyAlias = System.getenv("VEYRA_KEY_ALIAS")
            keyPassword = System.getenv("VEYRA_KEY_PASS")
        }
    }
    buildTypes {
        release {
            signingConfig = signingConfigs.getByName("release")
            isMinifyEnabled = true
        }
    }
}
```

密钥材料**绝不提交到仓库**，用 CI secret 或本地环境变量注入。

### 4.2 Windows exe（推荐）

未签名的 exe 会触发 SmartScreen 警告。正式分发建议用代码签名证书：

```powershell
signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 `
  /f cert.pfx /p $env:CERT_PASS dist\veyra-win-x64.exe
```

**当前状态：未实现代码签名。** 见 `FINAL_1.0.0_REPORT.md`。

## 5. 生成校验和

```bash
cd dist
sha256sum * > SHA256SUMS
cat SHA256SUMS
```

`install.sh` 会强制校验这个文件，缺失或不匹配时拒绝安装。

## 6. 打标签与发布

```bash
# 1. 更新版本号
#    Cargo.toml / core/Cargo.toml / windows-client/Cargo.toml
#    android/app/build.gradle.kts (versionCode + versionName)
#    version.json

# 2. 提交
git add -A
git commit -m "chore: release v1.0.0"

# 3. 打标签（触发 CI 的 release job）
git tag -a v1.0.0 -m "Veyra 1.0.0"
git push origin main --tags
```

CI 的 `release` job 会：

1. 等所有构建 job 成功
2. 汇总产物
3. 生成 `SHA256SUMS`
4. 创建 GitHub Release 并上传全部文件

## 7. 发布后验证

不要假设 CI 成功就等于产物可用。实际下载并测试：

```bash
# 1. 下载产物与校验和
curl -fLO https://github.com/.../v1.0.0/veyra-linux-amd64
curl -fLO https://github.com/.../v1.0.0/SHA256SUMS

# 2. 校验
sha256sum -c SHA256SUMS --ignore-missing

# 3. 实际运行
chmod +x veyra-linux-amd64
./veyra-linux-amd64 --version     # 应输出 1.0.0

# 4. 起一个测试服务端
./veyra-linux-amd64 supernode --bind 127.0.0.1:17777 --relay-mbps 1 &
# 5. 用客户端连一下
./veyra-linux-amd64 join test --password testpass --supernode 127.0.0.1:17777 --foreground
```

## 8. 回滚

如果发布后发现严重问题：

```bash
# 1. 在 GitHub Release 上标记为 prerelease 或删除
# 2. 发一个 patch 版本，不要修改已发布的 tag
git checkout v1.0.0
git revert <bad-commit>
git commit -m "fix: revert ..."
git tag -a v1.0.1 -m "Veyra 1.0.1"
git push origin main --tags
```

**永远不要修改已发布的 tag。** 已经下载了旧产物的用户会校验失败，
而且无法判断是下载被篡改还是上游改了内容。

## 9. 各平台的发布渠道

| 平台 | 渠道 | 状态 |
|------|------|------|
| Linux | GitHub Releases + install.sh | ✅ 可用 |
| Windows | GitHub Releases（zip） | ✅ 可用（未签名） |
| Android | GitHub Releases（APK） | ⚠️ debug 签名，需替换 |
| Android | Google Play | ❌ 未上架 |
| Docker | Docker Hub / GHCR | ❌ 未推送 |

未完成的渠道必须在 `RELEASE_NOTES.md` 里说明，不能让用户以为能在应用商店
里搜到。

## 10. 版本元数据

`version.json` 供客户端检查更新：

```json
{
  "version": "1.0.0",
  "protocol": 2,
  "released": "2025-01-01",
  "notes_url": "https://github.com/.../RELEASE_NOTES.md",
  "downloads": {
    "linux_amd64": "...",
    "linux_arm64": "...",
    "windows_x64": "...",
    "android": "..."
  }
}
```

`protocol` 字段必须与代码里的 `PROTO_VERSION` 一致，否则老客户端会误判。
