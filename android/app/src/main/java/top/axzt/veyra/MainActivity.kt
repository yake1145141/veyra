package top.axzt.veyra

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.VpnService
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.InputType
import android.view.Menu
import android.view.MenuItem
import android.widget.EditText
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import com.google.android.material.button.MaterialButton
import com.google.android.material.textfield.TextInputEditText
import android.widget.TextView

class MainActivity : AppCompatActivity() {

    private lateinit var prefs: Prefs
    private lateinit var adapter: PeerAdapter
    private lateinit var etNet: TextInputEditText
    private lateinit var etPass: TextInputEditText
    private lateinit var btnConnect: MaterialButton
    private lateinit var tvStatus: TextView
    private lateinit var tvIdentity: TextView
    private lateinit var list: RecyclerView
    private lateinit var btnAdd: MaterialButton
    private lateinit var tvNets: TextView

    private val ui = Handler(Looper.getMainLooper())
    private var lastSnap = Snapshot()

    private val vpnPermit = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { res ->
        if (res.resultCode == RESULT_OK) startVpn() else {
            toast("未获得 VPN 授权，无法建立隧道")
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // 启动即后台查一次推荐服务器（不让 UI 等待）
        prefs = Prefs(this)
        prefs.refreshGeoAsync()
        setContentView(R.layout.activity_main)

        setSupportActionBar(findViewById(R.id.toolbar))

        etNet = findViewById(R.id.et_net)
        etPass = findViewById(R.id.et_pass)
        btnConnect = findViewById(R.id.btn_connect)
        btnAdd = findViewById(R.id.btn_add)
        tvNets = findViewById(R.id.tv_nets)
        btnAdd.setOnClickListener { onAddNet() }
        tvNets.setOnClickListener { onRemoveNet() }
        refreshNets()
        tvStatus = findViewById(R.id.tv_status)
        tvIdentity = findViewById(R.id.tv_identity)
        list = findViewById(R.id.list)

        etNet.setText(prefs.net)
        etPass.setText(prefs.pass)

        adapter = PeerAdapter { row -> onRowTapped(row) }
        list.layoutManager = LinearLayoutManager(this)
        list.adapter = adapter

        btnConnect.setOnClickListener {
            if (VeyraVpnService.running) stopVpn() else requestConnect()
        }

        // 服务端状态回调
        // 允许通过启动参数指定多网络：adb shell am start -e nets "a:p;b:p"
        intent?.getStringExtra("nets")?.takeIf { it.isNotBlank() }?.let {
            prefs.netsSpec = it
        }

        VeyraVpnService.listener = { snap -> ui.post { render(snap) } }
    }

    override fun onResume() {
        super.onResume()
        render(VeyraCore.snapshot())
        ui.postDelayed(poll, 500)
    }

    override fun onPause() {
        ui.removeCallbacks(poll)
        super.onPause()
    }

    private val poll = object : Runnable {
        override fun run() {
            render(VeyraCore.snapshot())
            ui.postDelayed(this, 900)
        }
    }

    // ------------------------------------------------------------- 渲染
    /**
     * 本机设备码。
     *
     * 优先用核心返回的值（由 Ed25519 公钥派生，是真实身份）；
     * 还没连上时退回占位符，避免界面上显示一个假的、和实际不一致的码。
     */
    private fun myDeviceCode(): String =
        lastSnap.myDevice.ifEmpty { "（连接后显示）" }

    private fun render(snap: Snapshot) {
        lastSnap = snap
        val id = "设备码 ${myDeviceCode()} · 名字 ${prefs.name}"
        tvIdentity.text = id

        val statusText = when {
            snap.phase == "error" -> "出错：${snap.err}"
            snap.connected -> "已连接 · ${snap.myVip} · ${snap.peers.size} 人在线"
            snap.phase == "connecting" -> "正在连接 ${snap.net.ifEmpty { prefs.net }} …"
            else -> "未连接"
        }
        tvStatus.text = statusText
        btnConnect.text = if (VeyraVpnService.running) "断开连接" else "连接"
        adapter.submit(snap)
    }

    // ------------------------------------------------------------- 连接/断开
    private fun requestConnect() {
        val net = etNet.text?.toString()?.trim().orEmpty()
        val pass = etPass.text?.toString().orEmpty()
        if (net.isEmpty() || pass.isEmpty()) {
            toast("请填写网络名和密码")
            return
        }
        // 没有内置服务器时必须先配置，否则会连到一个空地址
        if (prefs.needsServer) {
            toast("请先设置服务器地址")
            serverDialog()
            return
        }
        if (!prefs.validServer(prefs.server)) {
            toast("服务器地址格式不正确，请重新设置")
            serverDialog()
            return
        }
        prefs.net = net
        prefs.pass = pass

        val prepare = VpnService.prepare(this)
        if (prepare != null) {
            vpnPermit.launch(prepare)
        } else {
            startVpn()
        }
    }

    private fun startVpn() {
        val i = Intent(this, VeyraVpnService::class.java).apply {
            action = VeyraVpnService.ACTION_START
            putExtra(VeyraVpnService.EXTRA_NET, prefs.net)
            .putExtra(VeyraVpnService.EXTRA_NETS, prefs.netsSpec)
            putExtra(VeyraVpnService.EXTRA_PASS, prefs.pass)
            putExtra(VeyraVpnService.EXTRA_NAME, prefs.name)
        }
        startForegroundService(i)
        ui.postDelayed({ render(VeyraCore.snapshot()) }, 600)
    }

    private fun stopVpn() {
        startService(
            Intent(this, VeyraVpnService::class.java).setAction(VeyraVpnService.ACTION_STOP)
        )
        ui.postDelayed({ render(VeyraCore.snapshot()) }, 400)
    }

    // ------------------------------------------------------------- 列表交互

    /** 已配置的网络列表，来自 prefs.netsSpec（形如 a:p;b:p）。 */
    private fun netsList(): MutableList<Pair<String, String>> {
        val out = mutableListOf<Pair<String, String>>()
        for (part in prefs.netsSpec.split(';')) {
            val t = part.trim()
            if (t.isEmpty()) continue
            val i = t.indexOf(':')
            if (i <= 0) continue
            out.add(t.substring(0, i) to t.substring(i + 1))
        }
        return out
    }

    private fun saveNets(list: List<Pair<String, String>>) {
        prefs.netsSpec = list.joinToString(";") { "${it.first}:${it.second}" }
        refreshNets()
    }

    private fun refreshNets() {
        val list = netsList()
        tvNets.text = if (list.isEmpty()) {
            "尚未添加网络（也可直接用上面的名称和密码连接单个网络）"
        } else {
            "已配置 ${list.size} 个网络，点按可移除：\n" +
                list.joinToString("\n") { "· ${it.first}" }
        }
    }

    private fun onAddNet() {
        val n = etNet.text?.toString()?.trim().orEmpty()
        val p = etPass.text?.toString().orEmpty()
        if (n.isEmpty() || p.isEmpty()) {
            toast("网络名和密码都不能为空")
            return
        }
        val list = netsList()
        if (list.any { it.first == n }) {
            toast("该网络已在列表中")
            return
        }
        list.add(n to p)
        saveNets(list)
        toast("已添加 $n，共 ${list.size} 个网络")
    }

    private fun onRemoveNet() {
        val list = netsList()
        if (list.isEmpty()) {
            toast("列表为空")
            return
        }
        val names = list.map { it.first }.toTypedArray()
        AlertDialog.Builder(this)
            .setTitle("点选要移除的网络")
            .setItems(names) { _, idx ->
                val rm = list.removeAt(idx)
                saveNets(list)
                toast("已移除 ${rm.first}")
            }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun onRowTapped(row: Row) {
        when (row) {
            is Row.Member -> showPeerMenu(row.peer)
            is Row.Banned -> confirm(
                "解除黑名单",
                "把 ${row.device} 从黑名单移除，允许它重新加入？"
            ) {
                VeyraCore.unban(row.device)
                toast("已请求解除")
            }
            is Row.Header -> Unit
        }
    }

    private fun showPeerMenu(p: PeerView) {
        val actions = ArrayList<String>()
        actions.add("复制虚拟 IP")
        actions.add("测延迟（Veyra 内网）")
        if (lastSnap.owner && p.device != lastSnap.myDevice) {
            actions.add("踢出网络并拉黑")
        }
        AlertDialog.Builder(this)
            .setTitle("${p.name}  ·  ${p.vip}")
            .setItems(actions.toTypedArray()) { _, which ->
                when (actions[which]) {
                    "复制虚拟 IP" -> {
                        copy(p.vip)
                        toast("已复制 ${p.vip}")
                    }
                    "测延迟（Veyra 内网）" -> {
                        VeyraCore.ping(p.id)
                        toast("正在测延迟，结果会显示在列表里")
                    }
                    else -> confirm("踢出网络", "将 ${p.name}（${p.device}）踢出并加入黑名单？") {
                        VeyraCore.kick(p.device)
                        toast("已请求踢出")
                    }
                }
            }
            .setNegativeButton("关闭", null)
            .show()
    }

    // ------------------------------------------------------------- 菜单
    override fun onCreateOptionsMenu(menu: Menu): Boolean {
        menu.add(0, 4, 0, "服务器设置")
        menu.add(0, 1, 1, "修改本机名字")
        menu.add(0, 2, 1, "复制设备码")
        menu.add(0, 3, 2, "关于 Veyra")
        return true
    }

    override fun onOptionsItemSelected(item: MenuItem): Boolean {
        when (item.itemId) {
            4 -> serverDialog()
            1 -> renameDialog()
            2 -> {
                copy(myDeviceCode())
                toast("设备码已复制")
            }
            3 -> AlertDialog.Builder(this)
                .setTitle("关于 Veyra")
                .setMessage(
                    // 版本号从 gradle 的 versionName 读，不再硬编码——
                    // 写死的话发版时很容易忘了改，界面就会一直显示旧版本。
                    "Veyra 安卓客户端 ${BuildConfig.VERSION_NAME}\n\n" +
                        "· 与 Windows/Linux 端互通，同一网络名+密码即可组网\n" +
                        "· 数据面 ChaCha20-Poly1305 端到端加密，中继无法解密\n" +
                        "· 设备身份为 Ed25519 密钥，由 Android Keystore 保护\n" +
                        "· 打洞直连优先，失败自动走中继\n" +
                        "· 内核版本 ${VeyraCore.nativeVersion()}\n\n" +
                        "设备码：${myDeviceCode()}"
                )
                .setPositiveButton("好", null)
                .show()
        }
        return super.onOptionsItemSelected(item)
    }


    /** 服务器设置：改地址 / 恢复默认 / 测试连通性 */
    private fun serverDialog() {
        val container = android.widget.LinearLayout(this).apply {
            orientation = android.widget.LinearLayout.VERTICAL
            setPadding(48, 16, 48, 0)
        }
        val et = EditText(this).apply {
            setText(prefs.server)
            inputType = InputType.TYPE_CLASS_TEXT
            hint = VeyraCore.SUPERNODE_EXAMPLE
            setSelection(text.length)
        }
        container.addView(et)
        val result = android.widget.TextView(this).apply {
            text = if (VeyraCore.SUPERNODE.isNotEmpty()) {
                "内置默认：${VeyraCore.SUPERNODE}"
            } else {
                "未内置服务器，请填写你自己的服务器地址（例如 ${VeyraCore.SUPERNODE_EXAMPLE}）。"
            }
            textSize = 12f
            setPadding(0, 12, 0, 0)
        }
        container.addView(result)

        val builder = AlertDialog.Builder(this)
            .setTitle("服务器设置")
            .setView(container)
            .setPositiveButton("保存") { _, _ ->
                val v = et.text.toString().trim()
                if (!prefs.validServer(v)) {
                    toast("地址格式不正确，应为 host:port")
                    return@setPositiveButton
                }
                prefs.server = v
                toast("已保存，重新连接后生效")
                if (VeyraVpnService.running) {
                    toast("当前连接仍使用旧服务器，请断开再连接")
                }
            }
            .setNeutralButton("测试") { _, _ -> testServer(et.text.toString().trim(), result) }

        // 没有内置服务器时，「恢复默认」无意义，不显示
        if (VeyraCore.SUPERNODE.isNotEmpty()) {
            builder.setNegativeButton("恢复默认") { _, _ ->
                prefs.server = VeyraCore.SUPERNODE
                toast("已恢复默认服务器")
            }
        }
        builder.show()
    }

    /** 简单 TCP 连通性测试（后台线程，不阻塞界面） */
    private fun testServer(addr: String, out: android.widget.TextView) {
        if (!prefs.validServer(addr)) {
            out.text = "地址格式不正确"
            return
        }
        val i = addr.lastIndexOf(':')
        val host = addr.substring(0, i)
        val port = addr.substring(i + 1).toInt()
        out.text = "测试中…"
        Thread {
            val t0 = System.currentTimeMillis()
            val msg = try {
                java.net.Socket().use { s ->
                    s.connect(java.net.InetSocketAddress(host, port), 3000)
                    "TCP 可达，耗时 ${System.currentTimeMillis() - t0} ms\n（端口开放即视为可用；UDP 组网需实际连接验证）"
                }
            } catch (e: Exception) {
                "无法连接：${e.message ?: e.javaClass.simpleName}"
            }
            runOnUiThread { out.text = msg }
        }.start()
    }

    private fun renameDialog() {
        val et = EditText(this).apply {
            setText(prefs.name)
            inputType = InputType.TYPE_CLASS_TEXT
            setSelection(text.length)
        }
        AlertDialog.Builder(this)
            .setTitle("本机在组网里显示的名字")
            .setView(et)
            .setPositiveButton("保存") { _, _ ->
                val n = et.text.toString().trim().take(24)
                if (n.isNotEmpty()) {
                    prefs.name = n
                    VeyraCore.rename(n)
                    toast("已改为 $n")
                }
            }
            .setNegativeButton("取消", null)
            .show()
    }

    // ------------------------------------------------------------- 小工具
    private fun confirm(title: String, msg: String, onOk: () -> Unit) {
        AlertDialog.Builder(this)
            .setTitle(title)
            .setMessage(msg)
            .setPositiveButton("确定") { _, _ -> onOk() }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun copy(s: String) {
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        cm.setPrimaryClip(ClipData.newPlainText("veyra", s))
    }

    private fun toast(s: String) = Toast.makeText(this, s, Toast.LENGTH_SHORT).show()
}
