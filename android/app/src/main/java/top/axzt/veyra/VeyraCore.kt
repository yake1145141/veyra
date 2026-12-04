package top.axzt.veyra

import org.json.JSONObject

/**
 * Rust 核心（libveyra_core.so）的 JNI 封装。
 *
 * 协议、加密、打洞全部在 Rust 侧完成，这里只负责传参与解析状态。
 */
object VeyraCore {
    /**
     * 默认会合/中继服务器。
     *
     * 留空表示「没有内置服务器」——首次启动时界面会要求用户填写自己的服务器地址。
     * 这是 1.0.0 的有意设计：不把任何运营方的服务器地址硬编码进客户端，
     * 用户必须自己指定（可自托管）。
     *
     * 如果你想给自己的用户一个默认值，改这一行即可，无需改其他代码。
     */
    const val SUPERNODE = ""

    /** 示例占位，仅用于输入框提示文案，不会被当作真实地址使用。 */
    const val SUPERNODE_EXAMPLE = "vpn.example.com:7777"

    init {
        System.loadLibrary("veyra_core")
    }

    external fun nativeStart(
        net: String,
        pass: String,
        device: String,
        name: String,
        supernode: String
    ): Boolean

    external fun nativeStop()
    external fun nativeSetTun(fd: Int)
    external fun nativeSnapshot(): String
    external fun nativeCmd(json: String): Boolean
    external fun nativeVersion(): String

    fun snapshot(): Snapshot = try {
        Snapshot.parse(JSONObject(nativeSnapshot()))
    } catch (e: Throwable) {
        Snapshot()
    }

    fun ping(id: Int) = nativeCmd("""{"cmd":"ping","id":$id}""")
    fun kick(device: String) = nativeCmd("""{"cmd":"kick","device":"$device"}""")
    fun unban(device: String) = nativeCmd("""{"cmd":"unban","device":"$device"}""")
    fun rename(name: String) = nativeCmd("""{"cmd":"rename","name":"$name"}""")
}

data class PeerView(
    val id: Int = 0,
    val device: String = "",
    val name: String = "",
    val vip: String = "",
    val rttMs: Double = -1.0,
    val direct: Boolean = false,
    val owner: Boolean = false
)

data class Snapshot(
    val phase: String = "idle",     // idle / connecting / connected / error
    val net: String = "",
    val myVip: String = "",
    val myName: String = "",
    val myDevice: String = "",
    val owner: Boolean = false,
    val err: String = "",
    val peers: List<PeerView> = emptyList(),
    val banned: List<String> = emptyList(),
    val udpFd: Int = -1,
    val tunFd: Int = -1,
    val tx: Long = 0,
    val rx: Long = 0
) {
    val connected: Boolean get() = phase == "connected" && myVip.isNotEmpty()

    companion object {
        fun parse(o: JSONObject): Snapshot {
            val peers = ArrayList<PeerView>()
            o.optJSONArray("peers")?.let { arr ->
                for (i in 0 until arr.length()) {
                    val p = arr.optJSONObject(i) ?: continue
                    peers.add(
                        PeerView(
                            id = p.optInt("id"),
                            device = p.optString("device"),
                            name = p.optString("name"),
                            vip = p.optString("vip"),
                            rttMs = p.optDouble("rtt_ms", -1.0),
                            direct = p.optBoolean("direct"),
                            owner = p.optBoolean("owner")
                        )
                    )
                }
            }
            val banned = ArrayList<String>()
            o.optJSONArray("banned")?.let { arr ->
                for (i in 0 until arr.length()) banned.add(arr.optString(i))
            }
            return Snapshot(
                phase = o.optString("phase", "idle"),
                net = o.optString("net", ""),
                myVip = o.optString("my_vip", ""),
                myName = o.optString("my_name", ""),
                myDevice = o.optString("my_device", ""),
                owner = o.optBoolean("owner"),
                err = o.optString("err", ""),
                peers = peers,
                banned = banned,
                udpFd = o.optInt("udp_fd", -1),
                tunFd = o.optInt("tun_fd", -1),
                tx = o.optLong("tx"),
                rx = o.optLong("rx")
            )
        }
    }
}
