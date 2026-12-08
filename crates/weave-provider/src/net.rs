// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `net` grants, checked host by host for WASM components.
//!
//! A set's `net` capability lists what it may reach. Each entry is one of:
//!
//! * `*`: any host, any port;
//! * a host name, `example.org`, or `example.org:443` for one port;
//! * every name under a domain, `*.example.org` (not `example.org`
//!   itself), with or without a port;
//! * an address, `192.0.2.7`, `[2001:db8::1]:8080`, or a network,
//!   `10.0.0.0/8`, `2001:db8::/32`.
//!
//! The sandbox sees addresses, not names, when a component connects, so a
//! name is checked when the component looks it up: Weave answers WASI's
//! `ip-name-lookup` itself, refuses a name no entry grants, and remembers
//! the addresses a granted name resolved to, with that entry's port. A
//! connection (or a datagram) then reaches an address only when an address
//! entry covers it or a granted name resolved to it. An address a component
//! made up -- a resolver of its own on UDP port 53, a cached IP -- is
//! refused unless it is granted as an address. Binding is for clients
//! only: the unspecified address on an ephemeral port, unless `*` is
//! granted.
//!
//! Every refusal is counted (the conformance lint reports the count).

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub use weave_plugin::capability::NetEntry as Entry;
use weave_plugin::capability::{host_name, normal_host as normal};

/// How an entry matches.
trait Matches {
    fn grants_name(&self, name: &str) -> Option<Option<u16>>;
    fn grants_addr(&self, addr: &SocketAddr) -> bool;
}

impl Matches for Entry {
    fn grants_name(&self, name: &str) -> Option<Option<u16>> {
        match self {
            Entry::Any => Some(None),
            Entry::Name { name: n, port } if n == name => Some(*port),
            Entry::Under { suffix, port }
                if name.len() > suffix.len() + 1
                    && name.ends_with(suffix.as_str())
                    && name.as_bytes()[name.len() - suffix.len() - 1] == b'.' =>
            {
                Some(*port)
            }
            _ => None,
        }
    }

    fn grants_addr(&self, addr: &SocketAddr) -> bool {
        match self {
            Entry::Any => true,
            Entry::Net { addr: net, prefix, port } => {
                port.is_none_or(|p| p == addr.port()) && in_net(addr.ip().to_canonical(), *net, *prefix)
            }
            _ => false,
        }
    }
}

fn in_net(ip: IpAddr, net: IpAddr, prefix: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
            u32::from(a) & mask == u32::from(n) & mask
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let mask = if prefix == 0 { 0 } else { u128::MAX << (128 - prefix) };
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    }
}

/// What a socket is used for, as the sandbox asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    Bind,
    /// Listening or accepting: only with `*`.
    Listen,
    Connect,
    Send,
}

/// One component's network policy: its grants, the addresses granted
/// names resolved to, and the refusals so far.
#[derive(Debug, Default)]
pub struct Policy {
    entries: Vec<Entry>,
    /// Address → the ports its name was granted on (`None`: any).
    resolved: Mutex<HashMap<IpAddr, HashSet<Option<u16>>>>,
    refused: Arc<AtomicUsize>,
}

impl Policy {
    /// The policy for a `net` list (`None` or empty: nothing). Entries that
    /// do not read are returned as problems and grant nothing.
    pub fn new(net: &[String], refused: Arc<AtomicUsize>) -> (Policy, Vec<String>) {
        let mut problems = Vec::new();
        let entries = net.iter().filter_map(|e| Entry::parse(e).map_err(|p| problems.push(p)).ok()).collect();
        (Policy { entries, resolved: Mutex::default(), refused }, problems)
    }

    /// Whether anything is granted.
    pub fn any(&self) -> bool {
        !self.entries.is_empty()
    }

    fn refuse(&self) -> bool {
        self.refused.fetch_add(1, Ordering::Relaxed);
        false
    }

    /// Refusals so far.
    pub fn refused(&self) -> usize {
        self.refused.load(Ordering::Relaxed)
    }

    /// The ports a lookup of *name* is granted on, or `None` when no entry
    /// grants the name (an address literal is always "granted": it reaches
    /// nothing unless an address entry covers it).
    pub fn lookup_grant(&self, name: &str) -> Option<HashSet<Option<u16>>> {
        let name = normal(name);
        let ports: HashSet<_> = self.entries.iter().filter_map(|e| e.grants_name(&name)).collect();
        if ports.is_empty() {
            self.refuse();
            None
        } else {
            Some(ports)
        }
    }

    /// Look *name* up for the component: its addresses, remembered with the
    /// ports the name is granted on. `Err` when the name is not granted
    /// (`AccessDenied`) or does not resolve.
    pub fn resolve(&self, name: &str) -> Result<Vec<IpAddr>, LookupError> {
        if let Ok(addr) = name.trim_matches(|c| c == '[' || c == ']').parse::<IpAddr>() {
            return Ok(vec![addr.to_canonical()]);
        }
        if !self.any() || !host_name(&normal(name)) {
            self.refuse();
            return Err(if self.any() { LookupError::Invalid } else { LookupError::Denied });
        }
        let ports = self.lookup_grant(name).ok_or(LookupError::Denied)?;
        let addrs: Vec<IpAddr> = (normal(name).as_str(), 0)
            .to_socket_addrs()
            .map_err(|_| LookupError::Unresolvable)?
            .map(|a| a.ip().to_canonical())
            .collect();
        self.remember(&addrs, &ports);
        Ok(addrs)
    }

    /// Remember that a granted name resolved to *addrs*.
    pub fn remember(&self, addrs: &[IpAddr], ports: &HashSet<Option<u16>>) {
        let mut r = self.resolved.lock().unwrap();
        for a in addrs {
            r.entry(a.to_canonical()).or_default().extend(ports.iter().copied());
        }
    }

    /// Whether the component may use *addr* for *how*; a refusal is
    /// counted.
    pub fn allows(&self, addr: &SocketAddr, how: Use) -> bool {
        if self.entries.contains(&Entry::Any) {
            return true;
        }
        let ok = match how {
            Use::Bind => self.any() && addr.ip().is_unspecified() && addr.port() == 0,
            Use::Listen => false,
            Use::Connect | Use::Send => {
                self.entries.iter().any(|e| e.grants_addr(addr))
                    || self
                        .resolved
                        .lock()
                        .unwrap()
                        .get(&addr.ip().to_canonical())
                        .is_some_and(|ports| ports.contains(&None) || ports.contains(&Some(addr.port())))
            }
        };
        ok || self.refuse()
    }
}

/// Why a lookup failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookupError {
    /// No entry grants the name.
    Denied,
    /// Not a host name.
    Invalid,
    Unresolvable,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(net: &[&str]) -> Policy {
        let (p, problems) =
            Policy::new(&net.iter().map(|s| s.to_string()).collect::<Vec<_>>(), Default::default());
        assert!(problems.is_empty(), "{problems:?}");
        p
    }

    fn sa(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn entries_read_as_names_domains_addresses_and_networks() {
        use Entry::*;
        assert_eq!(Entry::parse("*").unwrap(), Any);
        assert_eq!(Entry::parse("Example.ORG.").unwrap(), Name { name: "example.org".into(), port: None });
        assert_eq!(
            Entry::parse("example.org:443").unwrap(),
            Name { name: "example.org".into(), port: Some(443) }
        );
        assert_eq!(
            Entry::parse("*.example.org").unwrap(),
            Under { suffix: "example.org".into(), port: None }
        );
        assert_eq!(
            Entry::parse("192.0.2.7:80").unwrap(),
            Net { addr: "192.0.2.7".parse().unwrap(), prefix: 32, port: Some(80) }
        );
        assert_eq!(
            Entry::parse("[2001:db8::1]:8080").unwrap(),
            Net { addr: "2001:db8::1".parse().unwrap(), prefix: 128, port: Some(8080) }
        );
        assert_eq!(
            Entry::parse("2001:db8::1").unwrap(),
            Net { addr: "2001:db8::1".parse().unwrap(), prefix: 128, port: None }
        );
        assert_eq!(
            Entry::parse("10.0.0.0/8").unwrap(),
            Net { addr: "10.0.0.0".parse().unwrap(), prefix: 8, port: None }
        );
        for bad in
            ["", "exa mple.org", "example.org:0", "example.org:http", "10.0.0.0/33", "*.", "[::1", "-x.org"]
        {
            assert!(Entry::parse(bad).is_err(), "{bad:?} should not read");
        }
    }

    #[test]
    fn a_name_is_checked_at_lookup_and_its_addresses_with_its_port() {
        let p = policy(&["api.example.org:443", "*.data.example.org"]);
        assert!(p.lookup_grant("api.example.org").is_some());
        assert!(p.lookup_grant("API.Example.Org.").is_some(), "case and a trailing dot do not matter");
        assert!(
            p.lookup_grant("x.data.example.org").is_some()
                && p.lookup_grant("a.b.data.example.org").is_some()
        );
        let before = p.refused();
        assert!(p.lookup_grant("data.example.org").is_none(), "*.d is not d itself");
        assert!(p.lookup_grant("evil.org").is_none());
        assert!(p.lookup_grant("xapi.example.org").is_none());
        assert_eq!(p.refused(), before + 3);

        // Nothing resolved yet: no address is reachable.
        assert!(!p.allows(&sa("192.0.2.7:443"), Use::Connect));
        p.remember(&["192.0.2.7".parse().unwrap()], &[Some(443)].into());
        assert!(p.allows(&sa("192.0.2.7:443"), Use::Connect));
        assert!(!p.allows(&sa("192.0.2.7:80"), Use::Connect), "only the granted port");
        assert!(!p.allows(&sa("192.0.2.8:443"), Use::Connect));
        assert!(!p.allows(&sa("[::ffff:192.0.2.8]:443"), Use::Send));
        assert!(
            p.allows(&sa("[::ffff:192.0.2.7]:443"), Use::Connect),
            "a mapped v4 address is the v4 address"
        );
    }

    #[test]
    fn address_entries_need_no_lookup_and_binding_is_for_clients() {
        let p = policy(&["10.0.0.0/8", "[2001:db8::1]:8080"]);
        assert!(p.allows(&sa("10.200.3.4:1"), Use::Connect) && !p.allows(&sa("11.0.0.1:1"), Use::Connect));
        assert!(
            p.allows(&sa("[2001:db8::1]:8080"), Use::Send) && !p.allows(&sa("[2001:db8::1]:8081"), Use::Send)
        );
        assert!(p.allows(&sa("0.0.0.0:0"), Use::Bind));
        assert!(!p.allows(&sa("0.0.0.0:8080"), Use::Bind), "no listening");
        assert!(!p.allows(&sa("10.0.0.1:0"), Use::Bind));
        assert!(!p.allows(&sa("0.0.0.0:0"), Use::Listen));
        // A made-up resolver is an address like any other.
        assert!(!p.allows(&sa("8.8.8.8:53"), Use::Send));
    }

    #[test]
    fn nothing_granted_refuses_everything_and_any_allows_everything() {
        let none = policy(&[]);
        assert_eq!(none.resolve("localhost"), Err(LookupError::Denied));
        assert!(!none.allows(&sa("0.0.0.0:0"), Use::Bind) && !none.allows(&sa("127.0.0.1:80"), Use::Connect));
        assert_eq!(none.refused(), 3);
        let any = policy(&["*"]);
        assert!(
            any.allows(&sa("203.0.113.9:25"), Use::Connect) && any.allows(&sa("0.0.0.0:8080"), Use::Bind)
        );
        assert_eq!(any.refused(), 0);
    }

    #[test]
    fn a_granted_name_resolves_and_its_addresses_open() {
        let p = policy(&["localhost"]);
        let addrs = p.resolve("localhost").expect("localhost resolves");
        assert!(!addrs.is_empty());
        for a in &addrs {
            assert!(p.allows(&SocketAddr::new(*a, 9), Use::Connect));
        }
        assert_eq!(p.resolve("example.invalid"), Err(LookupError::Denied));
        assert_eq!(
            p.resolve("127.0.0.1"),
            Ok(vec!["127.0.0.1".parse().unwrap()]),
            "a literal is its own answer"
        );
        assert!(
            !policy(&["localhost"]).allows(&sa("127.0.0.1:9"), Use::Connect),
            "but reaches nothing unresolved"
        );
    }

    #[test]
    fn unreadable_entries_are_problems_and_grant_nothing() {
        let (p, problems) = Policy::new(&["not a host".into(), "example.org".into()], Default::default());
        assert_eq!(problems.len(), 1);
        assert!(p.lookup_grant("example.org").is_some());
    }
}
