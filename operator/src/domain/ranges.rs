//! Proxy ranges: what a source publishes, what a resource selects, and whether a change is safe.

use std::collections::BTreeSet;

use traefik_real_ip::domain::Network;

/// Ranges as published by a source, split by family.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyRanges {
    pub ipv4: Vec<Network>,
    pub ipv6: Vec<Network>,
}

/// The broadest network a source may publish. Anything wider would trust a large part
/// of the internet and is treated as a broken or tampered answer.
pub const MIN_PREFIX_V4: u8 = 8;
pub const MIN_PREFIX_V6: u8 = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangesRejected {
    Empty { family: &'static str },
    WrongFamily(Network),
    TooBroad(Network),
}

impl std::fmt::Display for RangesRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty { family } => write!(f, "the source published no {family} ranges"),
            Self::WrongFamily(n) => write!(f, "{n} is listed under the wrong address family"),
            Self::TooBroad(n) => write!(
                f,
                "{n} is broader than /{MIN_PREFIX_V4} (IPv4) or /{MIN_PREFIX_V6} (IPv6)"
            ),
        }
    }
}

impl ProxyRanges {
    /// Checks a freshly fetched answer before it can be used. Both families must be present:
    /// a source that suddenly publishes nothing for one of them is not believed.
    pub fn validate(&self) -> Result<(), RangesRejected> {
        if self.ipv4.is_empty() {
            return Err(RangesRejected::Empty { family: "IPv4" });
        }
        if self.ipv6.is_empty() {
            return Err(RangesRejected::Empty { family: "IPv6" });
        }
        for n in &self.ipv4 {
            if !n.is_ipv4() {
                return Err(RangesRejected::WrongFamily(*n));
            }
            if n.prefix() < MIN_PREFIX_V4 {
                return Err(RangesRejected::TooBroad(*n));
            }
        }
        for n in &self.ipv6 {
            if n.is_ipv4() {
                return Err(RangesRejected::WrongFamily(*n));
            }
            if n.prefix() < MIN_PREFIX_V6 {
                return Err(RangesRejected::TooBroad(*n));
            }
        }
        Ok(())
    }

    /// The ranges of the selected families, sorted and without duplicates.
    pub fn select(&self, ipv4: bool, ipv6: bool) -> Vec<Network> {
        let mut out: BTreeSet<Network> = BTreeSet::new();
        if ipv4 {
            out.extend(self.ipv4.iter().copied());
        }
        if ipv6 {
            out.extend(self.ipv6.iter().copied());
        }
        out.into_iter().collect()
    }
}

/// Sorted union of networks, without duplicates.
pub fn union(parts: &[&[Network]]) -> Vec<Network> {
    parts
        .iter()
        .flat_map(|p| p.iter().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The difference between two range lists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub added: Vec<Network>,
    pub removed: Vec<Network>,
}

impl Change {
    pub fn between(previous: &[Network], next: &[Network]) -> Self {
        let prev: BTreeSet<_> = previous.iter().copied().collect();
        let next: BTreeSet<_> = next.iter().copied().collect();
        Self {
            added: next.difference(&prev).copied().collect(),
            removed: prev.difference(&next).copied().collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }

    /// Whether more than `max_removed_percent` of `previous` would be removed at once.
    /// An empty previous list never refuses.
    pub fn removes_too_much(&self, previous_len: usize, max_removed_percent: u8) -> bool {
        previous_len > 0
            && self.removed.len() * 100 > previous_len * usize::from(max_removed_percent.min(100))
    }
}

impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let list = |v: &[Network]| {
            v.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        match (self.added.is_empty(), self.removed.is_empty()) {
            (true, true) => write!(f, "no change"),
            (false, true) => write!(f, "added {}", list(&self.added)),
            (true, false) => write!(f, "removed {}", list(&self.removed)),
            (false, false) => write!(
                f,
                "added {}; removed {}",
                list(&self.added),
                list(&self.removed)
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nets(v: &[&str]) -> Vec<Network> {
        v.iter().map(|s| s.parse().unwrap()).collect()
    }

    fn cf() -> ProxyRanges {
        ProxyRanges {
            ipv4: nets(&["173.245.48.0/20", "103.21.244.0/22"]),
            ipv6: nets(&["2400:cb00::/32"]),
        }
    }

    #[test]
    fn valid_ranges_pass() {
        assert_eq!(cf().validate(), Ok(()));
    }

    #[test]
    fn empty_family_is_rejected() {
        let mut r = cf();
        r.ipv6.clear();
        assert_eq!(r.validate(), Err(RangesRejected::Empty { family: "IPv6" }));
        let mut r = cf();
        r.ipv4.clear();
        assert_eq!(r.validate(), Err(RangesRejected::Empty { family: "IPv4" }));
    }

    #[test]
    fn broad_networks_are_rejected() {
        let mut r = cf();
        r.ipv4.push("0.0.0.0/0".parse().unwrap());
        assert!(matches!(r.validate(), Err(RangesRejected::TooBroad(_))));
        let mut r = cf();
        r.ipv6.push("2000::/3".parse().unwrap());
        assert!(matches!(r.validate(), Err(RangesRejected::TooBroad(_))));
    }

    #[test]
    fn wrong_family_is_rejected() {
        let mut r = cf();
        r.ipv4.push("2400:cb00::/32".parse().unwrap());
        assert!(matches!(r.validate(), Err(RangesRejected::WrongFamily(_))));
    }

    #[test]
    fn select_by_family() {
        assert_eq!(cf().select(true, false).len(), 2);
        assert_eq!(cf().select(false, true), nets(&["2400:cb00::/32"]));
        assert_eq!(cf().select(true, true).len(), 3);
        assert!(cf().select(false, false).is_empty());
    }

    #[test]
    fn union_sorts_and_dedups() {
        let a = nets(&["10.0.0.0/8", "173.245.48.0/20"]);
        let b = nets(&["173.245.48.0/20", "192.168.0.0/16"]);
        assert_eq!(union(&[&a, &b]).len(), 3);
    }

    #[test]
    fn change_between_lists() {
        let prev = nets(&["10.0.0.0/8", "172.16.0.0/12"]);
        let next = nets(&["10.0.0.0/8", "192.168.0.0/16"]);
        let c = Change::between(&prev, &next);
        assert_eq!(c.added, nets(&["192.168.0.0/16"]));
        assert_eq!(c.removed, nets(&["172.16.0.0/12"]));
        assert_eq!(c.to_string(), "added 192.168.0.0/16; removed 172.16.0.0/12");
        assert!(Change::between(&prev, &prev).is_empty());
    }

    #[test]
    fn removal_guard() {
        let prev = nets(&["1.0.0.0/24", "2.0.0.0/24", "3.0.0.0/24", "4.0.0.0/24"]);
        let half = Change::between(&prev, &prev[..2]);
        assert!(!half.removes_too_much(prev.len(), 50));
        let most = Change::between(&prev, &prev[..1]);
        assert!(most.removes_too_much(prev.len(), 50));
        assert!(!most.removes_too_much(prev.len(), 100));
        assert!(!Change::between(&[], &prev).removes_too_much(0, 0));
    }
}
