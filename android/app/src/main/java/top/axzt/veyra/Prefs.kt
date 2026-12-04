package top.axzt.veyra

import android.content.Context

/**
 * 本地保存：网络名 / 密码 / 服务器地址 / 设备名称。
 *
 * 设备身份**不在这里**：Ed25519 私钥种子由 [IdentityStore] 用 Android
 * Keystore 保护，SharedPreferences 里只有网络名这类非敏感信息。
 */
class Prefs(ctx: Context) {
    private val sp = ctx.getSharedPreferences("veyra", Context.MODE_PRIVATE)

    var net: String
        get() = sp.getString("net", "") ?: ""
        set(v) = sp.edit().putString("net", v).apply()

    var pass: String
        get() = sp.getString("pass", "") ?: ""
        set(v) = sp.edit().putString("pass", v).apply()

    /**
     * 服务器地址（host:port）。
     *
     * 1.0.0 起**不再内置任何运营方服务器**：`VeyraCore.SUPERNODE` 为空字符串，
     * 因此首次启动时这里返回空，界面必须提示用户填写自己的服务器。
     * 用户可以随时改，不需要重新编译 APK。
     */
    var server: String
        get() = sp.getString("server", "").let {
            if (it.isNullOrEmpty()) VeyraCore.SUPERNODE else it
        }
        set(v) = sp.edit().putString("server", v.trim()).apply()

    /** 是否仍是内置默认服务器（用于「恢复默认」按钮的可用性判断） */
    val isDefaultServer: Boolean
        get() = VeyraCore.SUPERNODE.isNotEmpty() && server == VeyraCore.SUPERNODE

    /** 是否还没有配置服务器（需要引导用户填写） */
    val needsServer: Boolean
        get() = server.isEmpty()

    /**
     * 校验 host:port。
     *
     * 支持域名、IPv4 和方括号包裹的 IPv6（`[::1]:7777`）。
     */
    fun validServer(v: String): Boolean {
        val s = v.trim()
        if (s.isEmpty()) return false
        val i = s.lastIndexOf(':')
        if (i <= 0 || i == s.length - 1) return false
        val host = s.substring(0, i).trim()
        val port = s.substring(i + 1).trim().toIntOrNull() ?: return false
        if (port !in 1..65535) return false
        if (host.isEmpty()) return false
        // IPv6 字面量必须用方括号，否则 lastIndexOf(':') 会切错
        if (host.contains(':') && !(host.startsWith("[") && host.endsWith("]"))) return false
        return true
    }

    var name: String
        get() = sp.getString("name", "").let { if (it.isNullOrEmpty()) defaultName() else it }
        set(v) = sp.edit().putString("name", v).apply()

    /** 设备名称默认取机型，用户可改 */
    private fun defaultName(): String =
        (android.os.Build.MODEL ?: "Android").take(20)
}
