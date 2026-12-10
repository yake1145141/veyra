//! 单网卡多网络的分组交换决策。
//!
//! ## 角色
//!
//! 大局域网只有一个网卡，但内部有多个「网络成员」。网卡上收到的每个包都要
//! 决定去向：
//!
//! ```text
//!                  ┌──────────── 网卡（唯一）────────────┐
//!   收包 ──► LanSwitch::dispatch(dst) ──► To(net-a)  ──► 成员 a 加密发送
//!                  │                  ├─► To(net-b)  ──► 成员 b 加密发送
//!                  │                  ├─► Broadcast ──► 所有成员各发一份
//!                  │                  └─► Drop       ──► 丢弃
//! ```
//!
//! 与 [`crate::router::PeerRouter`] 的分工：`PeerRouter` 回答「这个单播地址
//! 属于谁」，`LanSwitch` 在这一层之上再加广播/多播/未知地址的处理策略。
//!
//! 单独成模块的原因同 router：纯逻辑、无 IO，可以脱离真实网卡测试，
//! 客户端引擎改写时只需把 `dispatch` 的返回值接上实际发送。

use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use crate::router::{PeerRoute, PeerRouter};

/// 一个包的去向。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dispatch {
    /// 单播：只有这个成员的设备在目标地址上
    To(String),
    /// 广播/多播：所有成员都要发一份
    Broadcast,
    /// 无人认领：丢弃（避免把无主流量扩散到所有网络）
    Drop,
}

/// 局域网交换表：成员集合 + 单播索引。
#[derive(Default, Debug)]
pub struct LanSwitch {
    router: PeerRouter,
    members: BTreeSet<String>,
}

impl LanSwitch {
    pub fn new() -> Self {
        Self::default()
    }

    /// 加入一个网络成员。
    pub fn add_member(&mut self, net: &str) {
        self.members.insert(net.to_string());
    }

    /// 移除网络成员，并清掉它登记过的对端。
    pub fn remove_member(&mut self, net: &str) {
        self.members.remove(net);
        self.router.remove_net(net);
    }

    /// 登记该成员的一个对端（收到 PeerInfo 时调用）。
    ///
    /// 只登记已加入的成员，避免出现「路由指向一个不存在的成员」
    /// 这种发不出去的死表项。
    pub fn upsert_peer(&mut self, vip: Ipv4Addr, route: PeerRoute) {
        if !self.members.contains(&route.net) {
            return;
        }
        self.router.upsert(vip, route);
    }

    pub fn remove_peer(&mut self, vip: Ipv4Addr) {
        self.router.remove_peer(vip);
    }

    /// 决定一个包该发给哪些成员。
    ///
    /// 顺序很重要：先看广播/多播，再查单播，最后丢弃。
    /// 反过来会把广播地址当成未知单播丢掉，导致 ARP 一类的
    /// 二层发现流量全部失效。
    pub fn dispatch(&self, dst: Ipv4Addr) -> Dispatch {
        if is_broadcast(dst) || is_multicast(dst) {
            return if self.members.is_empty() {
                Dispatch::Drop
            } else {
                Dispatch::Broadcast
            };
        }
        match self.router.lookup(dst) {
            Some(r) if self.members.contains(&r.net) => Dispatch::To(r.net.clone()),
            _ => Dispatch::Drop,
        }
    }

    /// 广播时要发往的成员列表（有序，便于稳定测试）。
    pub fn member_list(&self) -> Vec<String> {
        self.members.iter().cloned().collect()
    }

    pub fn member_count(&self) -> usize {
        self.members.len()
    }

    /// 跨所有成员登记的对端总数。
    pub fn peer_count(&self) -> usize {
        self.router.len()
    }
}

/// 受限广播地址 `255.255.255.255`。
pub fn is_broadcast(ip: Ipv4Addr) -> bool {
    ip == Ipv4Addr::BROADCAST
}

/// 多播地址 `224.0.0.0/4`。
pub fn is_multicast(ip: Ipv4Addr) -> bool {
    (224..=239).contains(&ip.octets()[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(net: &str, dev: &str) -> PeerRoute {
        PeerRoute {
            net: net.to_string(),
            peer_id: 1,
            device: dev.to_string(),
        }
    }

    fn sw() -> LanSwitch {
        let mut s = LanSwitch::new();
        s.add_member("net-a");
        s.add_member("net-b");
        s.upsert_peer(Ipv4Addr::new(100, 64, 0, 5), route("net-a", "d1"));
        s.upsert_peer(Ipv4Addr::new(100, 70, 1, 7), route("net-b", "d2"));
        s
    }

    #[test]
    fn 单播发往对应成员() {
        let s = sw();
        assert_eq!(
            s.dispatch(Ipv4Addr::new(100, 64, 0, 5)),
            Dispatch::To("net-a".into())
        );
        assert_eq!(
            s.dispatch(Ipv4Addr::new(100, 70, 1, 7)),
            Dispatch::To("net-b".into())
        );
    }

    #[test]
    fn 广播与多播发往所有成员() {
        let s = sw();
        assert_eq!(s.dispatch(Ipv4Addr::BROADCAST), Dispatch::Broadcast);
        assert_eq!(s.dispatch(Ipv4Addr::new(224, 0, 0, 251)), Dispatch::Broadcast);
        assert_eq!(s.member_list(), vec!["net-a".to_string(), "net-b".to_string()]);
    }

    #[test]
    fn 未知单播丢弃而不是扩散() {
        let s = sw();
        // 段内在册地址之外 -> 丢弃，避免把无主流量灌给所有网络
        assert_eq!(s.dispatch(Ipv4Addr::new(100, 64, 0, 200)), Dispatch::Drop);
        // 段外地址同样丢弃
        assert_eq!(s.dispatch(Ipv4Addr::new(8, 8, 8, 8)), Dispatch::Drop);
    }

    #[test]
    fn 未加入网络的成员不会被登记() {
        let mut s = LanSwitch::new();
        s.add_member("net-a");
        // net-b 没加入，登记的地址应被忽略
        s.upsert_peer(Ipv4Addr::new(100, 70, 1, 7), route("net-b", "d2"));
        assert_eq!(s.peer_count(), 0);
        assert_eq!(s.dispatch(Ipv4Addr::new(100, 70, 1, 7)), Dispatch::Drop);
    }

    #[test]
    fn 退出网络后其路由失效() {
        let mut s = sw();
        s.remove_member("net-a");
        assert_eq!(s.member_count(), 1);
        assert_eq!(s.dispatch(Ipv4Addr::new(100, 64, 0, 5)), Dispatch::Drop);
        // 另一个网络不受影响
        assert_eq!(
            s.dispatch(Ipv4Addr::new(100, 70, 1, 7)),
            Dispatch::To("net-b".into())
        );
    }

    #[test]
    fn 全部成员退出后广播也丢弃() {
        let mut s = sw();
        s.remove_member("net-a");
        s.remove_member("net-b");
        assert_eq!(s.dispatch(Ipv4Addr::BROADCAST), Dispatch::Drop);
    }

    #[test]
    fn 广播与多播判定边界() {
        assert!(is_broadcast(Ipv4Addr::BROADCAST));
        assert!(!is_broadcast(Ipv4Addr::new(100, 64, 0, 5)));
        assert!(is_multicast(Ipv4Addr::new(224, 0, 0, 1)));
        assert!(is_multicast(Ipv4Addr::new(239, 255, 255, 255)));
        assert!(!is_multicast(Ipv4Addr::new(240, 0, 0, 1)));
        assert!(!is_multicast(Ipv4Addr::new(223, 255, 255, 255)));
    }
}
