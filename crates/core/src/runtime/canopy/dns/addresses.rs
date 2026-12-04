//! The DNS addresses an operator sets, and the checks they must pass.

use std::net::{IpAddr, Ipv4Addr};

/// Why a list of DNS addresses was refused, one entry per offending address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub Vec<String>);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join("; "))
    }
}

/// An address in the form it is stored and compared in: an IPv4-mapped IPv6
/// address is the IPv4 address it maps.
// spec: CDNS#addresses
pub fn canonical(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    }
}

/// Why `address` cannot be a DNS address, if it cannot.
// spec: CDNS#addresses
fn unusable(address: IpAddr) -> Option<&'static str> {
    if address.is_unspecified() {
        return Some("is unspecified");
    }
    if address.is_loopback() {
        return Some("is a loopback address");
    }
    if address.is_multicast() {
        return Some("is a multicast address");
    }
    match address {
        IpAddr::V4(v4) if v4.is_link_local() => Some("is a link-local address"),
        IpAddr::V4(v4) if v4 == Ipv4Addr::BROADCAST => Some("is the broadcast address"),
        IpAddr::V6(v6) if v6.is_unicast_link_local() => Some("is a link-local address"),
        _ => None,
    }
}

/// Parse and check the addresses an operator gave, in their order, each in
/// canonical form.
// spec: CDNS#addresses
// spec: CNPM#changing-dns-settings
pub fn parse(given: &[String]) -> Result<Vec<IpAddr>, Refused> {
    let mut out: Vec<IpAddr> = Vec::with_capacity(given.len());
    let mut refused = Vec::new();
    for text in given {
        let Ok(address) = text.trim().parse::<IpAddr>() else {
            refused.push(format!("{text:?} is not an IPv4 or IPv6 address"));
            continue;
        };
        let address = canonical(address);
        if let Some(why) = unusable(address) {
            refused.push(format!("{address} {why}"));
        } else if out.contains(&address) {
            refused.push(format!("{address} is given more than once"));
        } else {
            out.push(address);
        }
    }
    if refused.is_empty() {
        Ok(out)
    } else {
        Err(Refused(refused))
    }
}

/// Whether two lists hold the same addresses, as sets.
// spec: CDNS#publishing
pub fn same_set(a: &[IpAddr], b: &[IpAddr]) -> bool {
    a.iter().all(|x| b.contains(x)) && b.iter().all(|x| a.contains(x))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn addresses_are_stored_canonically_in_the_order_given() {
        let parsed = parse(&strings(&[
            "2001:DB8::0:1",
            "::ffff:203.0.113.7",
            "198.51.100.2",
        ]))
        .unwrap();
        let text: Vec<String> = parsed.iter().map(ToString::to_string).collect();
        assert_eq!(text, ["2001:db8::1", "203.0.113.7", "198.51.100.2"]);
    }

    #[test]
    fn each_unusable_address_is_named() {
        let refused = parse(&strings(&[
            "0.0.0.0",
            "::",
            "127.0.0.1",
            "::1",
            "224.0.0.1",
            "ff02::1",
            "169.254.1.1",
            "fe80::1",
            "255.255.255.255",
            "not an address",
            "203.0.113.7",
        ]))
        .unwrap_err();
        assert_eq!(refused.0.len(), 10, "{refused}");
    }

    #[test]
    fn the_same_address_twice_is_refused_by_value() {
        let refused = parse(&strings(&["203.0.113.7", "::ffff:203.0.113.7"])).unwrap_err();
        assert_eq!(refused.0, ["203.0.113.7 is given more than once"]);
    }

    #[test]
    fn an_address_the_host_does_not_hold_is_accepted() {
        assert!(parse(&strings(&["10.0.0.5", "2001:db8::5"])).is_ok());
    }

    #[test]
    fn sets_compare_without_order() {
        let a: Vec<IpAddr> = vec!["10.0.0.1".parse().unwrap(), "10.0.0.2".parse().unwrap()];
        let b: Vec<IpAddr> = vec!["10.0.0.2".parse().unwrap(), "10.0.0.1".parse().unwrap()];
        assert!(same_set(&a, &b));
        assert!(!same_set(&a, &b[..1]));
    }
}
