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
     * 这是**默认值而不是唯一选项**：用户可以在「服务器设置」里改成任何
     * 自建地址，不需要重新编译 APK。留空则首次启动时提示用户填写。
     */
    const val SUPERNODE = "38.175.202.200:7777"

    /** 输入框提示文案用的示例地址。 */
    const val SUPERNODE_EXAMPLE = "38.175.202.200:7777"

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

    /** 同时加入多个网络，共用一个 tun。specs 形如 "网络名:密码;网络名:密码" */
    external fun nativeStartMulti(
        specs: String,
        device: String,
        name: String,
        supernode: String,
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
    val net: String = "",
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
                            net = p.optString("net", ""),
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
