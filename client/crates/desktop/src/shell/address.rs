//! The server address typed on the sign-in page. https is required, except on addresses that only reach a private
//! network, where plain http is allowed with a warning: the password then crosses that network unencrypted.

use std::net::{Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

/// A server address the app may sign in to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerAddress {
    url: Url,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    #[error("Enter the server's address.")]
    Empty,
    #[error("This is not a web address.")]
    Invalid,
    #[error("The address must start with https:// (or http:// on a private network).")]
    Scheme,
    #[error("Plain http:// is only allowed for addresses on a private network; use https://.")]
    PublicHttp,
    #[error("Enter only the server's address, without a page, query or login in it.")]
    NotAnOrigin,
}

impl ServerAddress {
    /// Reads what the person typed; `example.invalid` means `https://example.invalid/`.
    pub fn parse(typed: &str) -> Result<Self, AddressError> {
        let typed = typed.trim();
        if typed.is_empty() {
            return Err(AddressError::Empty);
        }
        let with_scheme = if typed.contains("://") { typed.to_owned() } else { format!("https://{typed}") };
        let mut url = Url::parse(&with_scheme).map_err(|_| AddressError::Invalid)?;
        let host = url.host().ok_or(AddressError::Invalid)?.to_owned();
        match url.scheme() {
            "https" => {}
            "http" if is_private_host(&host) => {}
            "http" => return Err(AddressError::PublicHttp),
            _ => return Err(AddressError::Scheme),
        }
        let has_extras = !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !matches!(url.path(), "" | "/");
        if has_extras {
            return Err(AddressError::NotAnOrigin);
        }
        url.set_path("/");
        Ok(Self { url })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    /// The password and login travel unencrypted to this address.
    pub fn is_unencrypted(&self) -> bool {
        self.url.scheme() == "http"
    }
}

/// Hosts that only a private network reaches: loopback, private and link-local ranges, the shared address space
/// (100.64.0.0/10, used by carrier NAT and VPNs such as Tailscale), unique-local IPv6, `localhost`, mDNS names
/// (`*.local`) and single-label names, which no public DNS answers.
fn is_private_host(host: &Host<String>) -> bool {
    match host {
        Host::Ipv4(ip) => is_private_v4(*ip),
        Host::Ipv6(ip) => is_private_v6(*ip),
        Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost") || name.ends_with(".local") || !name.contains('.')
        }
    }
}

fn is_private_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || (a == 100 && (64..128).contains(&b))
}

fn is_private_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_private_v4(v4);
    }
    let first = ip.segments()[0];
    ip.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
}

/// Whether plain http to `url` stays on a private network (see [`ServerAddress`]).
pub fn is_private_url(url: &Url) -> bool {
    url.host().is_some_and(|host| is_private_host(&host.to_owned()))
}

/// Whether `url` is on the same origin (scheme, host, port) as `server`.
pub fn same_origin(url: &Url, server: &Url) -> bool {
    url.origin() == server.origin()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<String, AddressError> {
        ServerAddress::parse(s).map(|a| a.url().to_string())
    }

    #[test]
    fn adds_https_when_no_scheme_is_typed() {
        assert_eq!(parse("  hub.example.invalid "), Ok("https://hub.example.invalid/".into()));
        assert_eq!(parse("hub.example.invalid:8443/"), Ok("https://hub.example.invalid:8443/".into()));
    }

    #[test]
    fn allows_plain_http_only_on_private_networks() {
        for ok in [
            "http://localhost:3000",
            "http://127.0.0.1:3000",
            "http://10.20.30.4",
            "http://172.20.0.5",
            "http://192.168.77.20:8080",
            "http://169.254.77.7",
            "http://100.64.77.7",
            "http://[::1]:3000",
            "http://[fd12:3456::1]",
            "http://[fe80::1]",
            "http://agenthub-test:8080",
            "http://agenthub-test.local",
        ] {
            let address = ServerAddress::parse(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
            assert!(address.is_unencrypted(), "{ok}");
        }
        for public in ["http://hub.example.invalid", "http://203.0.113.7", "http://100.128.0.1", "http://[2001:db8::1]", "http://172.32.0.1"] {
            assert_eq!(parse(public), Err(AddressError::PublicHttp), "{public}");
        }
    }

    #[test]
    fn refuses_other_schemes_and_anything_beyond_the_origin() {
        assert_eq!(parse(""), Err(AddressError::Empty));
        assert_eq!(parse("ftp://hub.example.invalid"), Err(AddressError::Scheme));
        assert_eq!(parse("https://"), Err(AddressError::Invalid));
        assert_eq!(parse("https://hub.example.invalid/chat"), Err(AddressError::NotAnOrigin));
        assert_eq!(parse("https://person:secret@example.invalid"), Err(AddressError::NotAnOrigin));
        assert_eq!(parse("https://hub.example.invalid/?x=1"), Err(AddressError::NotAnOrigin));
        assert!(!ServerAddress::parse("https://hub.example.invalid").unwrap().is_unencrypted());
    }

    #[test]
    fn ipv4_mapped_ipv6_follows_the_ipv4_rule() {
        assert!(is_private_v6("::ffff:192.168.77.1".parse().unwrap()));
        assert!(!is_private_v6("::ffff:203.0.113.7".parse().unwrap()));
    }

    #[test]
    fn same_origin_compares_scheme_host_and_port() {
        let server = Url::parse("https://hub.example.invalid/").unwrap();
        assert!(same_origin(&Url::parse("https://hub.example.invalid/house/x").unwrap(), &server));
        assert!(!same_origin(&Url::parse("http://hub.example.invalid/house/").unwrap(), &server));
        assert!(!same_origin(&Url::parse("https://hub.example.invalid:444/").unwrap(), &server));
        assert!(!same_origin(&Url::parse("https://evil.example.invalid/").unwrap(), &server));
    }
}
