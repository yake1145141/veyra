//! 单网卡的创建/销毁时机。
//!
//! 大局域网的核心诉求是「加多少网络都只有一张网卡」。所以网卡的生命周期
//! 必须与「网络成员数」解耦：
//!
//! ```text
//! 成员 0 -> 1   首次加入：创建网卡，配置 IP 与 100.64.0.0/10 路由
//! 成员 1 -> 2   再并入一个网络：网卡不动（这正是要解决的问题）
//! 成员 2 -> 1   退掉一个网络：网卡不动
//! 成员 1 -> 0   最后一个退出：销毁网卡
//! ```
//!
//! 如果按「每个网络建一张卡」的旧逻辑，上面第二条就会多出一张卡、
//! 多一条路由，网络一多就乱。
//!
//! 这里只做状态判断，不碰系统调用，因此可以单独测试。

use std::collections::BTreeSet;

/// 网卡应当执行的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterAction {
    /// 需要新建网卡（含配置地址与路由）
    Create,
    /// 保持不变
    Keep,
    /// 需要销毁网卡
    Destroy,
}

/// 单网卡生命周期状态机。
#[derive(Debug, Default)]
pub struct AdapterLifecycle {
    members: BTreeSet<String>,
    adapter_present: bool,
}

impl AdapterLifecycle {
    pub fn new() -> Self {
        Self::default()
    }

    /// 网卡当前是否已经存在。
    pub fn present(&self) -> bool {
        self.adapter_present
    }

    pub fn member_count(&self) -> usize {
        self.members.len()
    }

    /// 加入一个网络成员，返回网卡需要执行的动作。
    ///
    /// 重复加入同名成员是幂等的，不会触发任何动作。
    pub fn join(&mut self, net: &str) -> AdapterAction {
        if !self.members.insert(net.to_string()) {
            return AdapterAction::Keep;
        }
        if self.adapter_present {
            // 关键路径：已经有一张卡了，第二个网络直接并进来，不新建
            AdapterAction::Keep
        } else {
            self.adapter_present = true;
            AdapterAction::Create
        }
    }

    /// 退出一个网络成员，返回网卡需要执行的动作。
    ///
    /// 只有在最后一个成员退出时才销毁网卡；退出不存在的成员是幂等的。
    pub fn leave(&mut self, net: &str) -> AdapterAction {
        if !self.members.remove(net) {
            return AdapterAction::Keep;
        }
        if self.members.is_empty() && self.adapter_present {
            self.adapter_present = false;
            AdapterAction::Destroy
        } else {
            AdapterAction::Keep
        }
    }

    /// 全部成员（用于把帧发给所有网络）。
    pub fn members(&self) -> Vec<String> {
        self.members.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 首个网络建卡_后续网络不再建卡() {
        let mut lc = AdapterLifecycle::new();
        assert_eq!(lc.join("net-a"), AdapterAction::Create);
        assert!(lc.present());
        // 这正是本次重构要保证的行为：第二个网络不新建网卡
        assert_eq!(lc.join("net-b"), AdapterAction::Keep);
        assert_eq!(lc.join("net-c"), AdapterAction::Keep);
        assert_eq!(lc.member_count(), 3);
        assert!(lc.present());
    }

    #[test]
    fn 退出网络不销毁网卡_直到最后一个() {
        let mut lc = AdapterLifecycle::new();
        lc.join("net-a");
        lc.join("net-b");
        assert_eq!(lc.leave("net-a"), AdapterAction::Keep);
        assert!(lc.present(), "还有成员在用，网卡不能拆");
        assert_eq!(lc.leave("net-b"), AdapterAction::Destroy);
        assert!(!lc.present());
    }

    #[test]
    fn 重复加入与重复退出都是幂等的() {
        let mut lc = AdapterLifecycle::new();
        assert_eq!(lc.join("net-a"), AdapterAction::Create);
        assert_eq!(lc.join("net-a"), AdapterAction::Keep);
        assert_eq!(lc.member_count(), 1);
        assert_eq!(lc.leave("net-a"), AdapterAction::Destroy);
        // 再退一次不应再报 Destroy，否则上层会重复删卡
        assert_eq!(lc.leave("net-a"), AdapterAction::Keep);
        assert!(!lc.present());
    }

    #[test]
    fn 全部退出后重新加入会重建网卡() {
        let mut lc = AdapterLifecycle::new();
        lc.join("net-a");
        lc.leave("net-a");
        assert_eq!(lc.join("net-b"), AdapterAction::Create);
        assert!(lc.present());
    }

    #[test]
    fn 成员列表有序() {
        let mut lc = AdapterLifecycle::new();
        lc.join("net-c");
        lc.join("net-a");
        lc.join("net-b");
        assert_eq!(
            lc.members(),
            vec!["net-a".to_string(), "net-b".to_string(), "net-c".to_string()]
        );
    }
}
