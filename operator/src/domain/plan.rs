//! What to write for one resource, given its selection, the latest accepted source ranges
//! and the ranges applied last time.

use traefik_real_ip::domain::Network;

use super::ranges::{Change, ProxyRanges, union};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudflareSelection {
    pub ipv4: bool,
    pub ipv6: bool,
    /// The largest share (percent) of the applied Cloudflare ranges one update may remove.
    pub max_removed_percent: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub cloudflare: Option<CloudflareSelection>,
    pub networks: Vec<Network>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Write the Middleware with `trusted`. `cloudflare` is the Cloudflare part, kept as the
    /// fallback for restarts; `change` is its difference to what was applied before.
    Apply {
        trusted: Vec<Network>,
        cloudflare: Vec<Network>,
        change: Change,
        from_fallback: bool,
    },
    /// The source's update would remove too much at once; the Middleware stays as it is.
    Refuse {
        change: Change,
        previous_len: usize,
        max_removed_percent: u8,
    },
    /// Cloudflare is selected but no ranges are known yet (first start, source unreachable).
    WaitForSource,
}

pub fn plan(
    selection: &Selection,
    latest: Option<&ProxyRanges>,
    applied_cloudflare: &[Network],
) -> Plan {
    let Some(cf) = selection.cloudflare else {
        return Plan::Apply {
            trusted: union(&[&selection.networks]),
            cloudflare: Vec::new(),
            change: Change::between(applied_cloudflare, &[]),
            from_fallback: false,
        };
    };

    // Only the selected families count: deselecting one is a spec change, not a source change.
    let previous: Vec<Network> = applied_cloudflare
        .iter()
        .copied()
        .filter(|n| if n.is_ipv4() { cf.ipv4 } else { cf.ipv6 })
        .collect();

    let (ranges, from_fallback) = match latest {
        Some(l) => (l.select(cf.ipv4, cf.ipv6), false),
        None if !previous.is_empty() => (union(&[&previous]), true),
        None => return Plan::WaitForSource,
    };

    let change = Change::between(&previous, &ranges);
    if !from_fallback && change.removes_too_much(previous.len(), cf.max_removed_percent) {
        return Plan::Refuse {
            change,
            previous_len: previous.len(),
            max_removed_percent: cf.max_removed_percent,
        };
    }

    Plan::Apply {
        trusted: union(&[&selection.networks, &ranges]),
        cloudflare: ranges,
        change,
        from_fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nets(v: &[&str]) -> Vec<Network> {
        v.iter().map(|s| s.parse().unwrap()).collect()
    }

    fn source() -> ProxyRanges {
        ProxyRanges {
            ipv4: nets(&[
                "173.245.48.0/20",
                "103.21.244.0/22",
                "103.22.200.0/22",
                "104.16.0.0/13",
            ]),
            ipv6: nets(&["2400:cb00::/32", "2606:4700::/32"]),
        }
    }

    fn selection(ipv4: bool, ipv6: bool) -> Selection {
        Selection {
            cloudflare: Some(CloudflareSelection {
                ipv4,
                ipv6,
                max_removed_percent: 50,
            }),
            networks: nets(&["10.0.0.0/8"]),
        }
    }

    #[test]
    fn first_apply_uses_source_and_networks() {
        let p = plan(&selection(true, true), Some(&source()), &[]);
        let Plan::Apply {
            trusted,
            cloudflare,
            change,
            from_fallback,
        } = p
        else {
            panic!("{p:?}")
        };
        assert_eq!(cloudflare.len(), 6);
        assert_eq!(trusted.len(), 7);
        assert_eq!(change.added.len(), 6);
        assert!(!from_fallback);
    }

    #[test]
    fn only_selected_families() {
        let Plan::Apply { cloudflare, .. } = plan(&selection(true, false), Some(&source()), &[])
        else {
            panic!()
        };
        assert!(cloudflare.iter().all(Network::is_ipv4));
    }

    #[test]
    fn unchanged_source_is_no_change() {
        let applied = source().select(true, true);
        let Plan::Apply { change, .. } = plan(&selection(true, true), Some(&source()), &applied)
        else {
            panic!()
        };
        assert!(change.is_empty());
    }

    #[test]
    fn large_removal_is_refused() {
        let applied = source().select(true, true);
        let shrunk = ProxyRanges {
            ipv4: nets(&["173.245.48.0/20"]),
            ipv6: nets(&["2400:cb00::/32"]),
        };
        let p = plan(&selection(true, true), Some(&shrunk), &applied);
        assert!(
            matches!(
                p,
                Plan::Refuse {
                    previous_len: 6,
                    max_removed_percent: 50,
                    ..
                }
            ),
            "{p:?}"
        );
    }

    #[test]
    fn small_removal_is_applied() {
        let applied = source().select(true, true);
        let mut smaller = source();
        smaller.ipv4.pop();
        let Plan::Apply { change, .. } = plan(&selection(true, true), Some(&smaller), &applied)
        else {
            panic!()
        };
        assert_eq!(change.removed, nets(&["104.16.0.0/13"]));
    }

    #[test]
    fn deselecting_a_family_is_not_refused() {
        let applied = source().select(true, true);
        let p = plan(&selection(true, false), Some(&source()), &applied);
        let Plan::Apply {
            cloudflare, change, ..
        } = p
        else {
            panic!("{p:?}")
        };
        assert_eq!(cloudflare.len(), 4);
        assert!(change.is_empty());
    }

    #[test]
    fn no_source_falls_back_to_applied_ranges() {
        let applied = source().select(true, true);
        let Plan::Apply {
            cloudflare,
            from_fallback,
            change,
            ..
        } = plan(&selection(true, true), None, &applied)
        else {
            panic!()
        };
        assert_eq!(cloudflare, applied);
        assert!(from_fallback);
        assert!(change.is_empty());
    }

    #[test]
    fn no_source_and_nothing_applied_waits() {
        assert_eq!(plan(&selection(true, true), None, &[]), Plan::WaitForSource);
    }

    #[test]
    fn networks_only() {
        let s = Selection {
            cloudflare: None,
            networks: nets(&["10.0.0.0/8", "10.0.0.0/8"]),
        };
        let Plan::Apply {
            trusted,
            cloudflare,
            ..
        } = plan(&s, None, &[])
        else {
            panic!()
        };
        assert_eq!(trusted, nets(&["10.0.0.0/8"]));
        assert!(cloudflare.is_empty());
    }
}
