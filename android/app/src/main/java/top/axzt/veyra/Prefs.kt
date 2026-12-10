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

    /** 多网络规格："网络名:密码;网络名:密码"。空表示走单网络。 */
    var netsSpec: String
        get() = sp.getString("netsSpec", "") ?: ""
        set(v) = sp.edit().putString("netsSpec", v).apply()

    /**
     * 服务器地址（host:port）。
     *
     * 内置了默认服务器 VeyraCore.SUPERNODE，但**只是默认值**：
     * 用户改过之后就用用户的，不需要重新编译 APK。
     * 用户清空时会回落到内置默认值。
     */
    var server: String
        get() = sp.getString("server", "").let {
            val stored = if (it.isNullOrEmpty()) VeyraCore.SUPERNODE else it
            // 自动选服只覆盖「内置默认」这一层；用户填过的地址照用
            if (wantsAutoPick()) geoRecommended ?: stored else stored
        }
        set(v) = sp.edit().putString("server", v.trim()).apply()

    /**
     * 按出口位置自动选择官方服务器。
     *
     * 规则与桌面端一致：**用户自己填过地址就永远用他的**（自建部署），
     * 只有仍是内置默认时才去问官方接口。失败就保持原样，不能因此连不上。
     */
    var serverAuto: Boolean
        get() = sp.getBoolean("server_auto", true)
        set(v) = sp.edit().putBoolean("server_auto", v).apply()

    /** 后台查到并缓存的推荐地址（仅本次进程有效，不落盘） */
    @Volatile
    private var geoRecommended: String? = null

    /** 是否该走自动选服 */
    fun wantsAutoPick(): Boolean {
        if (!serverAuto) return false
        val cur = sp.getString("server", "").orEmpty().trim()
        return cur.isEmpty() || cur == VeyraCore.SUPERNODE
    }

    /**
     * 后台查一次推荐地址。必须在非主线程调用（内部自己开线程）。
     *
     * 用 HttpURLConnection 而非第三方库：只要一次 GET，不值得加依赖。
     */
    fun refreshGeoAsync() {
        if (!wantsAutoPick()) return
        Thread {
            try {
                val conn = java.net.URL("https://veyra.axzt.top/api/geo")
                    .openConnection() as java.net.HttpURLConnection
                conn.connectTimeout = 4000
                conn.readTimeout = 4000
                conn.setRequestProperty("User-Agent", "veyra-android")
                val body = conn.inputStream.bufferedReader().use { it.readText() }
                conn.disconnect()
                val m = Regex("\"recommended\"\\s*:\\s*\"([^\"]+)\"").find(body)
                val v = m?.groupValues?.get(1)?.trim()
                if (!v.isNullOrEmpty() && v.contains(":")) {
                    geoRecommended = v
                }
            } catch (_: Throwable) {
                // 查不到就用原有地址，不影响连接
            }
        }.start()
    }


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
