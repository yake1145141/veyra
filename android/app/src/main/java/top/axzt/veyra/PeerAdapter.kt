package top.axzt.veyra

import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.TextView
import androidx.recyclerview.widget.RecyclerView

/** 列表条目：网络分组标题 / 成员 / 黑名单 */
sealed class Row {
    data class Header(
        val net: String,
        val myVip: String,
        val count: Int,
        val owner: Boolean,
        val banned: Int,
        val err: String
    ) : Row()

    data class Member(
        val peer: PeerView,
        val isMe: Boolean,
        val netOwner: Boolean
    ) : Row()

    data class Banned(val device: String) : Row()
}

class PeerAdapter(
    private val onClick: (Row) -> Unit
) : RecyclerView.Adapter<RecyclerView.ViewHolder>() {

    private val items = ArrayList<Row>()

    /**
     * 按网络分组渲染。
     *
     * 多网络共用一张网卡、一个快照，所以 snap.net 是用逗号拼接的网络名列表，
     * 每个成员带自己的 net 字段。这里按 net 分组，各网络单独一个标题，
     * 避免把「所有网络的成员」算到最后一个网络名下（会显示成 N 人在线但实际不是）。
     */
    fun submit(snap: Snapshot) {
        val now = ArrayList<Row>()
        // 分组来源 = 已配置的网络 ∪ 成员自带的网络名。
        // 不能只看 snap.net：那个字段会被每个网络的循环各自覆盖，
        // 最终只剩最后一个网络名，其它网络的成员就会整组丢失。
        val configured = snap.net.split(',').map { it.trim() }.filter { it.isNotEmpty() }
        val groups = LinkedHashSet<String>()
        groups.addAll(configured)
        for (p in snap.peers) if (p.net.isNotEmpty()) groups.add(p.net)
        if (groups.isEmpty() && snap.net.isNotEmpty()) groups.add(snap.net)
        if (groups.any { it.isNotEmpty() } || snap.peers.isNotEmpty()) {
            for (name in groups) {
                val mine = snap.peers.filter { (it.net.ifEmpty { configured.firstOrNull() ?: snap.net }) == name }
                now.add(
                    Row.Header(
                        net = name,
                        myVip = snap.myVip,
                        count = mine.size,
                        owner = snap.owner,
                        banned = snap.banned.size,
                        err = snap.err
                    )
                )
                val sorted = mine.sortedBy {
                    it.vip.substringAfterLast('.').toIntOrNull() ?: 999
                }
                for (p in sorted) {
                    now.add(Row.Member(p, p.device == snap.myDevice, snap.owner))
                }
            }
            for (d in snap.banned) now.add(Row.Banned(d))
        }
        items.clear()
        items.addAll(now)
        notifyDataSetChanged()
    }

    override fun getItemCount() = items.size

    override fun getItemViewType(position: Int): Int = when (items[position]) {
        is Row.Header -> 0
        is Row.Member -> 1
        is Row.Banned -> 2
    }

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): RecyclerView.ViewHolder {
        val inf = LayoutInflater.from(parent.context)
        return when (viewType) {
            0 -> HeaderVH(inf.inflate(R.layout.item_header, parent, false))
            1 -> MemberVH(inf.inflate(R.layout.item_peer, parent, false))
            else -> BannedVH(inf.inflate(R.layout.item_banned, parent, false))
        }
    }

    override fun onBindViewHolder(h: RecyclerView.ViewHolder, position: Int) {
        when (val r = items[position]) {
            is Row.Header -> (h as HeaderVH).bind(r)
            is Row.Member -> (h as MemberVH).bind(r)
            is Row.Banned -> (h as BannedVH).bind(r)
        }
        h.itemView.setOnClickListener { onClick(items[position]) }
        h.itemView.setOnLongClickListener {
            onClick(items[position]); true
        }
    }

    class HeaderVH(v: View) : RecyclerView.ViewHolder(v) {
        private val tvNet: TextView = v.findViewById(R.id.tv_net)
        private val tvMeta: TextView = v.findViewById(R.id.tv_meta)
        fun bind(h: Row.Header) {
            tvNet.text = h.net
            val sb = StringBuilder()
            sb.append(if (h.myVip.isEmpty()) "分配中…" else "我的 IP ${h.myVip}")
            sb.append(" · ${h.count} 人在线")
            if (h.owner) sb.append(" · 房主")
            if (h.banned > 0) sb.append(" · 黑名单 ${h.banned}")
            if (h.err.isNotEmpty()) sb.append(" · ⚠ ${h.err.take(28)}")
            tvMeta.text = sb.toString()
        }
    }

    class MemberVH(v: View) : RecyclerView.ViewHolder(v) {
        private val tvName: TextView = v.findViewById(R.id.tv_name)
        private val tvVip: TextView = v.findViewById(R.id.tv_vip)
        private val tvInfo: TextView = v.findViewById(R.id.tv_info)
        fun bind(m: Row.Member) {
            val p = m.peer
            tvName.text = if (m.isMe) "${p.name}（我）" else p.name
            tvVip.text = p.vip
            val rtt = if (p.rttMs >= 0) "${p.rttMs.toInt()} ms" else "-"
            val link = if (p.direct) "直连" else "中继"
            val role = if (p.owner) "房主" else "成员"
            tvInfo.text = "$rtt · $link · $role · ${p.device}"
        }
    }

    class BannedVH(v: View) : RecyclerView.ViewHolder(v) {
        private val tvDev: TextView = v.findViewById(R.id.tv_dev)
        fun bind(b: Row.Banned) {
            tvDev.text = "（已拉黑）${b.device}"
        }
    }
}
