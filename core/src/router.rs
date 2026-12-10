//! 大局域网的跨网络分派。
//!
//! ## 为什么需要这一层
//!
//! 旧模型是「一个网络一张虚拟网卡、一个引擎实例」。加三个网络就有三张网卡
//! `Veyra0/1/2`，路由表里三条 `100.64.x.0/24`，既乱又容易冲突；
//! 而且 Wintun 一个网卡只允许一个 session，没法让多个引擎共用一张网卡。
//!
//! 新模型是「一张网卡 + 一条 `100.64.0.0/10` 路由 + 一个引擎实例」，
//! 引擎内部同时维护多个「网络成员」（每个成员有自己的口令派生密钥、
//! 自己的 socket、自己的对端表）。网卡上下来一个包，就要先问：
//!
//! * 目标 IP 是哪个成员的设备？
//! * 用哪个成员的会话密钥加密？
//! * 从哪个成员的 socket 发出去？
//!
//! 这个模块就是回答这三个问题的索引，只做数据结构和查找，不碰 IO，
//! 因此可以脱离网络单独测试。
//!
//! ## 地址空间
//!
//! 虚拟 IP 由设备码全局确定性散列得到（见服务端 `vip_for_device`），
//! 与网络无关：同一台设备在任何网络里都是同一个地址。
//! 这正是能把多个网络平铺成一张网卡的前提——地址不重叠。

use std::collections::HashMap;
use std::net::Ipv4Addr;

/// 大局域网的地址段：`100.64.0.0/10`。
///
/// 所有虚拟设备都落在这个范围内，客户端只需要一条指向网卡的路由。
pub const BIG_LAN_PREFIX: u8 = 10;

/// `100.64.0.0/10` 的别名，供路由配置使用（如 `100.64.0.0/10`）。
pub const BIG_LAN_CIDR: &str = "100.64.0.0/10";

/// 判断地址是否属于大局域网段。
///
/// `100.64.0.0/10` 覆盖 `100.64.0.0` ~ `100.127.255.255`，
/// 即第二段落在 64..=127。
pub fn in_big_lan(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (64..=127).contains(&o[1])
}

/// 某个对端是从哪个网络学到的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerRoute {
    /// 网络名
    pub net: String,
    /// 该网络内的对端编号（对应 PeerInfo.id）
    pub peer_id: u32,
    /// 设备码
    pub device: String,
}

/// 按目标虚拟 IP 分派到「网络成员」的索引。
///
/// 每个网络成员在注册/收到对端列表后调用 [`PeerRouter::upsert`] 登记，
/// 引擎收发时用 [`PeerRouter::lookup`] 查。
#[derive(Default, Debug)]
pub struct PeerRouter {
    by_vip: HashMap<Ipv4Addr, PeerRoute>,
}

impl PeerRouter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记/更新一个对端。
    ///
    /// 同一 IP 被不同网络重复登记时**后写覆盖**：地址是全局唯一的，
    /// 正常情况下不会发生；真发生了说明对端刚好换了网络重连，
    /// 以最新的会话为准即可。
    pub fn upsert(&mut self, vip: Ipv4Addr, route: PeerRoute) {
        self.by_vip.insert(vip, route);
    }

    /// 查某个目标 IP 应该走哪个网络成员。
    pub fn lookup(&self, vip: Ipv4Addr) -> Option<&PeerRoute> {
        self.by_vip.get(&vip)
    }

    /// 移除某个网络的全部登记（该网络断开时调用）。
    pub fn remove_net(&mut self, net: &str) {
        self.by_vip.retain(|_, r| r.net != net);
    }

    /// 移除单个对端。
    pub fn remove_peer(&mut self, vip: Ipv4Addr) {
        self.by_vip.remove(&vip);
    }

    /// 当前登记的对端数（跨所有网络）。
    pub fn len(&self) -> usize {
        self.by_vip.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_vip.is_empty()
    }

    /// 某个网络登记了多少对端。
    pub fn count_net(&self, net: &str) -> usize {
        self.by_vip.values().filter(|r| r.net == net).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(net: &str, id: u32, dev: &str) -> PeerRoute {
        PeerRoute {
            net: net.to_string(),
            peer_id: id,
            device: dev.to_string(),
        }
    }

    #[test]
    fn 大局域网段判定() {
        // 段内
        assert!(in_big_lan(Ipv4Addr::new(100, 64, 0, 1)));
        assert!(in_big_lan(Ipv4Addr::new(100, 99, 191, 94)));
        assert!(in_big_lan(Ipv4Addr::new(100, 127, 255, 254)));
        // 段外：这是最容易写错的地方，100.63 与 100.128 都不在 /10 内
        assert!(!in_big_lan(Ipv4Addr::new(100, 63, 255, 255)));
        assert!(!in_big_lan(Ipv4Addr::new(100, 128, 0, 0)));
        assert!(!in_big_lan(Ipv4Addr::new(10, 0, 0, 1)));
        assert!(!in_big_lan(Ipv4Addr::new(192, 168, 1, 1)));
    }

    #[test]
    fn 按目标地址分派到正确网络() {
        let mut r = PeerRouter::new();
        let a = Ipv4Addr::new(100, 64, 0, 5);
        let b = Ipv4Addr::new(100, 70, 1, 7);
        r.upsert(a, route("net-a", 11, "VY-AAAA-AAAA"));
        r.upsert(b, route("net-b", 22, "VY-BBBB-BBBB"));

        assert_eq!(r.lookup(a).unwrap().net, "net-a");
        assert_eq!(r.lookup(a).unwrap().peer_id, 11);
        assert_eq!(r.lookup(b).unwrap().net, "net-b");
        // 没登记过的地址不应命中
        assert!(r.lookup(Ipv4Addr::new(100, 64, 0, 6)).is_none());

        assert_eq!(r.len(), 2);
        assert_eq!(r.count_net("net-a"), 1);
        assert_eq!(r.count_net("net-b"), 1);
        assert_eq!(r.count_net("net-c"), 0);
    }

    #[test]
    fn 断网只清理该网络() {
        let mut r = PeerRouter::new();
        r.upsert(Ipv4Addr::new(100, 64, 0, 5), route("net-a", 1, "d1"));
        r.upsert(Ipv4Addr::new(100, 64, 0, 9), route("net-a", 2, "d2"));
        r.upsert(Ipv4Addr::new(100, 70, 0, 5), route("net-b", 3, "d3"));

        r.remove_net("net-a");
        assert_eq!(r.count_net("net-a"), 0);
        assert_eq!(r.count_net("net-b"), 1);
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn 同一地址被重连覆盖为新会话() {
        let mut r = PeerRouter::new();
        let vip = Ipv4Addr::new(100, 64, 0, 5);
        r.upsert(vip, route("net-a", 1, "d1"));
        r.upsert(vip, route("net-a", 99, "d1"));
        assert_eq!(r.lookup(vip).unwrap().peer_id, 99);
        assert_eq!(r.len(), 1, "同一地址不应产生两条登记");
    }

    #[test]
    fn 单地址精确移除() {
        let mut r = PeerRouter::new();
        let a = Ipv4Addr::new(100, 64, 0, 5);
        let b = Ipv4Addr::new(100, 64, 0, 6);
        r.upsert(a, route("n", 1, "d1"));
        r.upsert(b, route("n", 2, "d2"));
        r.remove_peer(a);
        assert!(r.lookup(a).is_none());
        assert!(r.lookup(b).is_some());
    }
}
