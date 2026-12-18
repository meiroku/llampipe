//! IPv4 `IP:PORT` parsing and validation (specification §5.3).
//!
//! llampipe accepts numeric IPv4 endpoints only. IPv6 literals, host
//! names and DNS names are rejected before any network activity starts.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddrV4};

const EXAMPLE: &str = "expected IPv4:PORT, e.g. 10.34.47.48:52001";

/// Parses a strict `a.b.c.d:port` IPv4 endpoint with a port in `1..=65535`.
pub fn parse_ipv4_endpoint(input: &str) -> Result<SocketAddrV4, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err(format!("invalid IPv4 endpoint '': {EXAMPLE}"));
    }
    if s.starts_with('[') || s.matches(':').count() > 1 {
        return Err(format!(
            "invalid IPv4 endpoint '{s}': IPv6 is not supported in llampipe {}",
            crate::VERSION
        ));
    }
    let Some((host, port)) = s.rsplit_once(':') else {
        return Err(format!(
            "invalid IPv4 endpoint '{s}': missing port; {EXAMPLE}"
        ));
    };
    let ip: Ipv4Addr = host.parse().map_err(|_| {
        if host.chars().any(|c| c.is_ascii_alphabetic()) {
            format!(
                "invalid IPv4 endpoint '{s}': host names are not accepted, use a numeric IPv4 address"
            )
        } else {
            format!("invalid IPv4 endpoint '{s}': '{host}' is not a valid IPv4 address")
        }
    })?;
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "invalid IPv4 endpoint '{s}': port must be a number in 1..=65535"
        ));
    }
    let port: u16 = match port.parse() {
        Ok(p) if p != 0 => p,
        _ => {
            return Err(format!(
                "invalid IPv4 endpoint '{s}': port must be in 1..=65535"
            ));
        }
    };
    Ok(SocketAddrV4::new(ip, port))
}

/// Parses a P2P endpoint (`--bind` / `--peer`): a concrete unicast IPv4
/// address. `0.0.0.0`, broadcast and multicast addresses are rejected.
pub fn parse_p2p_endpoint(input: &str) -> Result<SocketAddrV4, String> {
    let ep = parse_ipv4_endpoint(input)?;
    check_p2p_ip(*ep.ip(), &ep.to_string())?;
    Ok(ep)
}

fn check_p2p_ip(ip: Ipv4Addr, shown: &str) -> Result<(), String> {
    if ip.is_unspecified() {
        return Err(format!(
            "invalid IPv4 endpoint '{shown}': 0.0.0.0 is not allowed, specify the concrete IPv4 address of a network adapter"
        ));
    }
    if ip.is_broadcast() || ip.is_multicast() {
        return Err(format!(
            "invalid IPv4 endpoint '{shown}': broadcast/multicast addresses are not allowed"
        ));
    }
    Ok(())
}

/// A P2P address with an optional port: `IP` or `IP:PORT` (llampipe 0.2.0
/// short form). A missing port is derived by [`crate::plan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostSpec {
    pub ip: Ipv4Addr,
    pub port: Option<u16>,
}

impl fmt::Display for HostSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.port {
            Some(p) => write!(f, "{}:{p}", self.ip),
            None => write!(f, "{}", self.ip),
        }
    }
}

impl From<SocketAddrV4> for HostSpec {
    fn from(ep: SocketAddrV4) -> Self {
        HostSpec {
            ip: *ep.ip(),
            port: Some(ep.port()),
        }
    }
}

/// Parses `IP` or `IP:PORT` with the same rules as [`parse_p2p_endpoint`].
pub fn parse_p2p_host(input: &str) -> Result<HostSpec, String> {
    let s = input.trim();
    if s.contains(':') || s.starts_with('[') {
        return parse_p2p_endpoint(s).map(HostSpec::from);
    }
    let ip: Ipv4Addr = s.parse().map_err(|_| {
        if s.is_empty() {
            "invalid IPv4 address '': expected IPv4 or IPv4:PORT, e.g. 10.34.47.55".to_string()
        } else if s.chars().any(|c| c.is_ascii_alphabetic()) {
            format!("invalid IPv4 address '{s}': host names are not accepted, use a numeric IPv4 address")
        } else {
            format!("invalid IPv4 address '{s}': expected IPv4 or IPv4:PORT, e.g. 10.34.47.55")
        }
    })?;
    check_p2p_ip(ip, s)?;
    Ok(HostSpec { ip, port: None })
}

/// Parses a local endpoint (`server --listen` / `worker --target`), which
/// must be an IPv4 loopback address (127.0.0.0/8, normally 127.0.0.1).
pub fn parse_loopback_endpoint(input: &str) -> Result<SocketAddrV4, String> {
    let ep = parse_ipv4_endpoint(input)?;
    if !ep.ip().is_loopback() {
        return Err(format!(
            "invalid IPv4 endpoint '{ep}': only loopback addresses (127.0.0.1) are allowed"
        ));
    }
    Ok(ep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_endpoints() {
        assert_eq!(
            parse_ipv4_endpoint("10.34.47.48:52001").unwrap(),
            SocketAddrV4::new(Ipv4Addr::new(10, 34, 47, 48), 52001)
        );
        assert_eq!(
            parse_ipv4_endpoint(" 127.0.0.1:1 ").unwrap(),
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1)
        );
        assert_eq!(parse_ipv4_endpoint("1.2.3.4:65535").unwrap().port(), 65535);
    }

    #[test]
    fn rejects_malformed_endpoints() {
        for bad in [
            "",
            "10.34.47.48",
            "10.34.47.48:",
            "10.34.47.48:0",
            "10.34.47.48:65536",
            "10.34.47.48:-1",
            "10.34.47.48:+80",
            "10.34.47:80",
            "10.34.47.256:80",
            "010.34.47.48:80",
            ":80",
            "localhost:50050",
            "example.com:80",
            "[::1]:50050",
            "::1:50050",
            "fe80::1",
            "10.34.47.48:52001:1",
        ] {
            let err = parse_ipv4_endpoint(bad).expect_err(bad);
            assert!(err.starts_with("invalid IPv4 endpoint"), "{bad}: {err}");
        }
    }

    #[test]
    fn ipv6_and_hostnames_have_specific_messages() {
        assert!(parse_ipv4_endpoint("[::1]:1").unwrap_err().contains("IPv6"));
        assert!(
            parse_ipv4_endpoint("localhost:1")
                .unwrap_err()
                .contains("host names")
        );
    }

    #[test]
    fn p2p_endpoint_must_be_concrete_unicast() {
        assert!(parse_p2p_endpoint("10.34.47.48:52001").is_ok());
        assert!(parse_p2p_endpoint("127.0.0.1:52001").is_ok());
        assert!(
            parse_p2p_endpoint("0.0.0.0:52001")
                .unwrap_err()
                .contains("0.0.0.0")
        );
        assert!(parse_p2p_endpoint("255.255.255.255:1").is_err());
        assert!(parse_p2p_endpoint("224.0.0.1:1").is_err());
    }

    #[test]
    fn local_endpoint_must_be_loopback() {
        assert!(parse_loopback_endpoint("127.0.0.1:50050").is_ok());
        assert!(parse_loopback_endpoint("127.0.0.2:50050").is_ok());
        let err = parse_loopback_endpoint("10.34.47.48:50050").unwrap_err();
        assert!(err.contains("loopback"), "{err}");
        assert!(parse_loopback_endpoint("0.0.0.0:50050").is_err());
        assert!(parse_loopback_endpoint("[::1]:50050").is_err());
    }

    #[test]
    fn host_spec_accepts_ip_with_or_without_port() {
        let h = parse_p2p_host("10.34.47.55").unwrap();
        assert_eq!(h.ip, Ipv4Addr::new(10, 34, 47, 55));
        assert_eq!(h.port, None);
        assert_eq!(h.to_string(), "10.34.47.55");
        let h = parse_p2p_host("10.34.47.55:51002").unwrap();
        assert_eq!(h.port, Some(51002));
        assert_eq!(h.to_string(), "10.34.47.55:51002");
        for bad in [
            "",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "10.34.47",
            "host",
            "[::1]",
            "10.0.0.1:",
            "10.0.0.1:0",
        ] {
            assert!(parse_p2p_host(bad).is_err(), "{bad}");
        }
        assert!(parse_p2p_host("pc1").unwrap_err().contains("host names"));
        assert!(parse_p2p_host("::1").unwrap_err().contains("IPv6"));
    }
}
