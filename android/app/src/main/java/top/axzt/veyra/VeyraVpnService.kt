package top.axzt.veyra

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.VpnService
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import androidx.core.app.NotificationCompat

/**
 * 前台 VPN 服务：向系统申请 TUN，把 fd 交给 Rust 核心，并轮询状态。
 *
 * 顺序很关键：
 *   1) nativeStart() → Rust 建 UDP 套接字并开始注册（此时还没 VPN，流量走物理网卡）
 *   2) 拿到 udp_fd 后用 protect() 保护它，避免自己进隧道
 *   3) 服务端分配了虚拟 IP 之后，才 establish() 建 TUN
 *   4) 把 TUN fd 交给 Rust，数据面开始跑
 */
class VeyraVpnService : VpnService() {

    companion object {
        const val ACTION_START = "top.axzt.veyra.action.START"
        const val ACTION_STOP = "top.axzt.veyra.action.STOP"
        const val EXTRA_NET = "net"
    const val EXTRA_NETS = "nets"
        const val EXTRA_PASS = "pass"
        const val EXTRA_DEVICE = "device"
        const val EXTRA_NAME = "name"

        private const val CH_ID = "veyra_vpn"
        private const val NOTIF_ID = 1001

        /** 最近的快照，供界面直接读取（服务停时会被重置） */
        @Volatile
        var lastSnapshot: Snapshot = Snapshot()
            private set

        @Volatile
        var running: Boolean = false
            private set

        /** 界面注册回调（主线程） */
        var listener: ((Snapshot) -> Unit)? = null
    }

    private var tun: ParcelFileDescriptor? = null
    private var handler: Handler? = null
    private var protectedFd = -1
    private var notifiedConnected = false

    override fun onCreate() {
        super.onCreate()
        handler = Handler(Looper.getMainLooper())
        createChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopEverything()
                return START_NOT_STICKY
            }
            ACTION_START -> {
                val net = intent.getStringExtra(EXTRA_NET).orEmpty()
                val pass = intent.getStringExtra(EXTRA_PASS).orEmpty()
                val name = intent.getStringExtra(EXTRA_NAME).orEmpty()

                // 设备身份种子：由 Android Keystore 保护的 AES-GCM 密文解出。
                // 不再从 SharedPreferences 读明文设备码——那样任何人都能冒充。
                val seedHex = try {
                    IdentityStore.loadOrCreateSeed(this)
                } catch (e: Throwable) {
                    notify("连接失败", "无法读取设备身份: ${e.message}")
                    stopEverything()
                    return START_NOT_STICKY
                }

                startForegroundSafe(buildNotification("正在连接…", "等待服务器分配虚拟 IP"))

                val ok = try {
                    // 多网络：一个 tun、一张网卡，各网络各跑一个循环
        val specs = intent.getStringExtra(EXTRA_NETS).orEmpty()
        if (specs.isNotEmpty()) {
            VeyraCore.nativeStartMulti(specs, seedHex, name, Prefs(this).server)
        } else {
            VeyraCore.nativeStart(net, pass, seedHex, name, Prefs(this).server)
        }
                } catch (e: Throwable) {
                    false
                }
                if (!ok) {
                    notify("连接失败", "核心初始化失败")
                    stopEverything()
                    return START_NOT_STICKY
                }
                running = true
                startPolling()
            }
        }
        return START_STICKY
    }

    private fun startPolling() {
        val h = handler ?: return
        val tick = object : Runnable {
            override fun run() {
                if (!running) return
                val snap = VeyraCore.snapshot()
                lastSnapshot = snap

                // 1) 保护传输 socket
                if (protectedFd != snap.udpFd && snap.udpFd > 0) {
                    if (protect(snap.udpFd)) protectedFd = snap.udpFd
                }

                // 2) 拿到 VIP 后建 TUN
                if (tun == null && snap.myVip.isNotEmpty() && snap.phase != "error") {
                    establishTun(snap.myVip)
                }

                // 3) 通知 + 界面回调
                updateNotification(snap)
                listener?.invoke(snap)
                h.postDelayed(this, 700)
            }
        }
        h.post(tick)
    }

    private fun establishTun(vip: String) {
        try {
            val builder = Builder()
                .setSession("Veyra")
                .setMtu(1400)
                .addAddress(vip, 10)
                // 虚拟网络固定在 100.64.0.0/16，只把这一段路由进隧道
                .addRoute("100.64.0.0", 10)
                .addDnsServer("223.5.5.5")
                .addDnsServer("119.29.29.29")
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                builder.setMetered(false)
            }
            val p = builder.establish()
            if (p == null) {
                notify("创建隧道失败", "系统拒绝了 VPN 请求")
                stopEverything()
                return
            }
            tun = p
            VeyraCore.nativeSetTun(p.fd)
            notifiedConnected = true
        } catch (e: Throwable) {
            notify("创建隧道失败", e.message ?: "未知错误")
            stopEverything()
        }
    }

    private fun updateNotification(snap: Snapshot) {
        if (!running) return
        val title = when {
            snap.phase == "error" -> "连接出错"
            snap.connected -> "已连接 · ${snap.myVip}"
            else -> "正在连接…"
        }
        val text = when {
            snap.phase == "error" -> snap.err.take(60)
            snap.connected -> "${snap.peers.size} 个成员在线 · ↑${snap.tx} ↓${snap.rx} 包"
            else -> "等待服务器分配虚拟 IP"
        }
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        nm.notify(NOTIF_ID, buildNotification(title, text))
    }

    private fun notify(title: String, text: String) {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        nm.notify(NOTIF_ID, buildNotification(title, text))
    }

    private fun buildNotification(title: String, text: String): Notification {
        val open = PendingIntent.getActivity(
            this, 0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        val stop = PendingIntent.getService(
            this, 1,
            Intent(this, VeyraVpnService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        return NotificationCompat.Builder(this, CH_ID)
            .setContentTitle(title)
            .setContentText(text)
            .setSmallIcon(R.drawable.ic_launcher)
            .setOngoing(true)
            .setContentIntent(open)
            .addAction(0, "断开", stop)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .build()
    }

    private fun startForegroundSafe(n: Notification) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(NOTIF_ID, n, android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(NOTIF_ID, n)
        }
    }

    private fun createChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            if (nm.getNotificationChannel(CH_ID) == null) {
                nm.createNotificationChannel(
                    NotificationChannel(CH_ID, "Veyra 连接状态", NotificationManager.IMPORTANCE_LOW)
                )
            }
        }
    }

    /** 用户在系统设置里撤销了 VPN 授权 */
    override fun onRevoke() {
        stopEverything()
        super.onRevoke()
    }

    private fun stopEverything() {
        running = false
        try {
            VeyraCore.nativeStop()
        } catch (_: Throwable) {
        }
        try {
            tun?.close()
        } catch (_: Throwable) {
        }
        tun = null
        protectedFd = -1
        notifiedConnected = false
        lastSnapshot = Snapshot()
        listener?.invoke(lastSnapshot)
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        running = false
        try {
            VeyraCore.nativeStop()
        } catch (_: Throwable) {
        }
        try {
            tun?.close()
        } catch (_: Throwable) {
        }
        tun = null
        super.onDestroy()
    }
}
