plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// ---------------------------------------------------------------- 发布签名
//
// 1.0.0 之前 release 直接用 debug 签名，这样的 APK **不能正式分发**：
// debug 密钥是公开的（AOSP 的 testkey），任何人都能签出一个「同包名同签名」
// 的更新包，用户装上就完成了替换攻击。
//
// 现在改为从环境变量或 keystore.properties 读取发布签名：
//
//   VEYRA_KEYSTORE          keystore 路径
//   VEYRA_KEYSTORE_PASSWORD keystore 密码
//   VEYRA_KEY_ALIAS         密钥别名
//   VEYRA_KEY_PASSWORD      密钥密码
//
// 或放一份 android/keystore.properties（已在 .gitignore 中排除）：
//
//   storeFile=/path/to/release.jks
//   storePassword=...
//   keyAlias=veyra
//   keyPassword=...
//
// **没有配置时不会静默回退到 debug 签名**：release 构建会明确失败，
// 提示如何配置。这样就不会出现「以为出了正式包，其实是 debug 签名」。
fun readKeystoreProps(): Map<String, String> {
    val f = rootProject.file("keystore.properties")
    if (!f.exists()) return emptyMap()
    return f.readLines()
        .filter { it.contains('=') && !it.trimStart().startsWith('#') }
        .associate {
            val i = it.indexOf('=')
            it.substring(0, i).trim() to it.substring(i + 1).trim()
        }
}

val ksProps = readKeystoreProps()
val releaseStoreFile = System.getenv("VEYRA_KEYSTORE") ?: ksProps["storeFile"]
val releaseStorePass = System.getenv("VEYRA_KEYSTORE_PASSWORD") ?: ksProps["storePassword"]
val releaseKeyAlias = System.getenv("VEYRA_KEY_ALIAS") ?: ksProps["keyAlias"]
val releaseKeyPass = System.getenv("VEYRA_KEY_PASSWORD") ?: ksProps["keyPassword"]

val hasReleaseSigning = !releaseStoreFile.isNullOrBlank() &&
    !releaseStorePass.isNullOrBlank() &&
    !releaseKeyAlias.isNullOrBlank() &&
    !releaseKeyPass.isNullOrBlank()

android {
    namespace = "top.axzt.veyra"
    compileSdk = 34

    defaultConfig {
        applicationId = "top.axzt.veyra"
        minSdk = 24
        targetSdk = 34
        versionCode = 1000
        versionName = "1.0.0"
        ndk {
            abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        }
    }

    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = file(releaseStoreFile!!)
                storePassword = releaseStorePass
                keyAlias = releaseKeyAlias
                keyPassword = releaseKeyPass
                // 两种现代签名方案都开：v3 支持密钥轮换，v2 兼容 Android 7+
                enableV1Signing = true
                enableV2Signing = true
                enableV3Signing = true
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
        debug {
            isMinifyEnabled = false
        }
    }

    // 未配置发布签名时，release 变体在打包阶段明确失败，
    // 而不是产出一个 unsigned 或 debug 签名的「正式包」。
    //
    // 注意：AGP 在 signingConfig 为空时会产出 `app-release-unsigned.apk`。
    // 那个文件本身没被 debug 密钥污染（这点是好的），但很容易被误当成
    // 正式包发出去——装不上，或者装上去没有更新保障。所以这里直接拦死。
    applicationVariants.all {
        if (buildType.name == "release" && !hasReleaseSigning) {
            val cap = name.replaceFirstChar { it.uppercase() }
            tasks.matching { it.name == "package$cap" }.configureEach {
                doFirst {
                    throw GradleException(
                        "release 未配置发布签名，已中止打包。\n" +
                            "请设置环境变量 VEYRA_KEYSTORE / VEYRA_KEYSTORE_PASSWORD / " +
                            "VEYRA_KEY_ALIAS / VEYRA_KEY_PASSWORD，\n" +
                            "或在 android/keystore.properties 中配置（已在 .gitignore 排除）。\n" +
                            "生成密钥：keytool -genkeypair -v -keystore release.jks " +
                            "-alias veyra -keyalg RSA -keysize 4096 -validity 10000\n" +
                            "理由：debug 密钥是公开的（AOSP testkey），用 debug 签名的 APK " +
                            "任何人都能伪造同包名更新。"
                    )
                }
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    buildFeatures {
        buildConfig = true
    }
    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.recyclerview:recyclerview:1.3.2")
    implementation("androidx.constraintlayout:constraintlayout:2.1.4")
    implementation("androidx.activity:activity-ktx:1.9.3")
}
