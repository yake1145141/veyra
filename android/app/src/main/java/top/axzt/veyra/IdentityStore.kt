package top.axzt.veyra

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import android.util.Log
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * 设备身份种子的安全存储。
 *
 * ## 为什么不能明文存
 *
 * 32 字节 Ed25519 种子就是这台设备的身份。明文放在 SharedPreferences 里，
 * 任何拿到应用私有目录（root、adb backup、云备份、恶意同签名应用）的人
 * 都能复制它，从而完全冒充这台设备上线。
 *
 * ## 用什么保护
 *
 * 用 **Android Keystore** 生成一把不可导出的 AES-256 密钥，密钥材料由
 * 系统（通常由 TEE/StrongBox 支撑）持有，应用进程拿不到原始字节；
 * 再用它做 AES/GCM 加密种子，密文与 IV 存在 SharedPreferences。
 *
 * 效果：
 * * 密钥无法从设备导出，拷走 SharedPreferences 也解不开；
 * * 不同设备、不同安装的密钥互不相同。
 *
 * ## 降级说明
 *
 * 极少数设备（无可用 Keystore 提供者）会失败。此时**不静默降级为明文**，
 * 而是记录错误并让身份每次运行重新生成——用户会看到设备码变化，
 * 需要房主重新授权。这个代价比悄悄明文存储私钥小得多。
 */
object IdentityStore {
    private const val TAG = "VeyraIdentity"
    private const val PREFS = "veyra_identity"
    private const val KEY_ALIAS = "veyra_device_identity_v1"
    private const val KEY_CIPHERTEXT = "seed_ciphertext"
    private const val KEY_IV = "seed_iv"
    private const val ANDROID_KEYSTORE = "AndroidKeyStore"
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private const val GCM_TAG_BITS = 128

    /**
     * 读取或生成设备身份种子，返回 64 位 hex 字符串（32 字节）。
     *
     * 返回值直接传给 `VeyraCore.nativeStart(..., device = seedHex, ...)`。
     */
    @Synchronized
    fun loadOrCreateSeed(ctx: Context): String {
        val prefs = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val storedCt = prefs.getString(KEY_CIPHERTEXT, null)
        val storedIv = prefs.getString(KEY_IV, null)

        if (storedCt != null && storedIv != null) {
            try {
                val seed = decrypt(storedCt, storedIv)
                if (seed.size == 32) return seed.toHex()
            } catch (e: Throwable) {
                // 解密失败通常是 Keystore 密钥被清除（恢复出厂/换机/卸载重装）。
                // 不能继续用旧密文，只能重新生成身份。
                Log.w(TAG, "读取设备身份失败，将重新生成: ${e.message}")
            }
        }

        val seed = ByteArray(32).also { java.security.SecureRandom().nextBytes(it) }
        try {
            val (ct, iv) = encrypt(seed)
            prefs.edit()
                .putString(KEY_CIPHERTEXT, ct)
                .putString(KEY_IV, iv)
                .apply()
        } catch (e: Throwable) {
            Log.e(TAG, "保存设备身份失败，本次身份不会被持久化: ${e.message}")
        }
        return seed.toHex()
    }

    /** 删除设备身份（用户主动「重新生成身份」时调用）。 */
    @Synchronized
    fun reset(ctx: Context) {
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().clear().apply()
        try {
            KeyStore.getInstance(ANDROID_KEYSTORE).apply {
                load(null)
                if (containsAlias(KEY_ALIAS)) deleteEntry(KEY_ALIAS)
            }
        } catch (e: Throwable) {
            Log.w(TAG, "删除 Keystore 条目失败: ${e.message}")
        }
    }

    private fun secretKey(): SecretKey {
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        (ks.getEntry(KEY_ALIAS, null) as? KeyStore.SecretKeyEntry)?.let { return it.secretKey }

        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        gen.init(
            KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                // 不要求用户认证：VPN 需要在后台/开机后自动连上，
                // 若强制指纹解锁会导致无法自动重连。
                .setUserAuthenticationRequired(false)
                .build()
        )
        return gen.generateKey()
    }

    private fun encrypt(plain: ByteArray): Pair<String, String> {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, secretKey())
        val ct = cipher.doFinal(plain)
        return Base64.encodeToString(ct, Base64.NO_WRAP) to
            Base64.encodeToString(cipher.iv, Base64.NO_WRAP)
    }

    private fun decrypt(ctB64: String, ivB64: String): ByteArray {
        val ct = Base64.decode(ctB64, Base64.NO_WRAP)
        val iv = Base64.decode(ivB64, Base64.NO_WRAP)
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, secretKey(), GCMParameterSpec(GCM_TAG_BITS, iv))
        return cipher.doFinal(ct)
    }

    private fun ByteArray.toHex(): String {
        val sb = StringBuilder(size * 2)
        for (b in this) sb.append(String.format("%02x", b))
        return sb.toString()
    }
}
