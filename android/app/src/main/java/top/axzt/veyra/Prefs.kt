package top.axzt.veyra

import android.content.Context
import java.util.UUID

/** 本地保存：网络名/密码/设备码/名字 */
class Prefs(ctx: Context) {
    private val sp = ctx.getSharedPreferences("veyra", Context.MODE_PRIVATE)

    var net: String
        get() = sp.getString("net", "") ?: ""
        set(v) = sp.edit().putString("net", v).apply()

    var pass: String
        get() = sp.getString("pass", "") ?: ""
        set(v) = sp.edit().putString("pass", v).apply()

    /** 服务器地址（host:port）；默认用内置官方服务器，可自行改为自建服务器 */
    var server: String
        get() = sp.getString("server", "").let {
            if (it.isNullOrEmpty()) VeyraCore.SUPERNODE else it
        }
        set(v) = sp.edit().putString("server", v).apply()

    /** 校验 host:port */
    fun validServer(v: String): Boolean {
        val s = v.trim()
        val i = s.lastIndexOf(':')
        if (i <= 0 || i == s.length - 1) return false
        val host = s.substring(0, i).trim()
        val port = s.substring(i + 1).trim().toIntOrNull() ?: return false
        return host.isNotEmpty() && port in 1..65535
    }

    var name: String
        get() = sp.getString("name", "").let { if (it.isNullOrEmpty()) defaultName() else it }
        set(v) = sp.edit().putString("name", v).apply()

    /** 设备码：首次启动生成后长期固定，与虚拟 IP 绑定 */
    val device: String
        get() {
            val cur = sp.getString("device", "") ?: ""
            if (cur.isNotEmpty()) return cur
            val d = genDevice()
            sp.edit().putString("device", d).apply()
            return d
        }

    private fun defaultName(): String =
        (android.os.Build.MODEL ?: "Android").take(20)

    private fun genDevice(): String {
        val alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"
        val u = UUID.randomUUID().toString().replace("-", "").uppercase()
        fun blk(from: Int) = (0 until 4).map { alphabet[(u[from + it].code) % alphabet.length] }.joinToString("")
        return "VY-" + blk(0) + "-" + blk(4)
    }
}
