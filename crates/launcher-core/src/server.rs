//! A Minecraft server address: hostname (or IP literal) plus a
//! TCP port.
//!
//! Addresses come from untrusted places (`servers.dat` is a file
//! the game writes, and a user can paste any address), so parsing
//! validates strictly: no whitespace or control characters, a
//! bounded host length, and a numeric port in range. The address
//! is only ever passed as separate argv entries (`--server <host>
//! --port <port>`) or to a TCP connect — never to a shell, and
//! never executed.

use std::fmt;
use std::str::FromStr;

use crate::{LauncherError, Result};

/// Default Minecraft server port, used when an address carries
/// no explicit port.
pub const DEFAULT_SERVER_PORT: u16 = 25565;

/// A validated Minecraft server address.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ServerAddress {
    /// Hostname or IP literal, without brackets and without a
    /// port. IPv6 literals keep their colons (`::1`).
    pub host: String,
    pub port: u16,
}

impl ServerAddress {
    /// Build from separate host and port parts, validating both.
    pub fn new(host: &str, port: u16) -> Result<Self> {
        let host = validate_host(host)?;
        if port == 0 {
            return Err(LauncherError::validation(
                "server port must be between 1 and 65535",
            ));
        }
        Ok(Self { host, port })
    }

    /// Parse `host`, `host:port`, `[ipv6]` or `[ipv6]:port`.
    /// A missing port defaults to 25565.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.is_empty() {
            return Err(LauncherError::validation("server address is empty"));
        }
        if let Some(bracketed) = text.strip_prefix('[') {
            let (host, rest) = bracketed
                .split_once(']')
                .ok_or_else(|| LauncherError::validation("unclosed '[' in server address"))?;
            let port = match rest.strip_prefix(':') {
                Some(port_text) => parse_port(port_text)?,
                None if rest.is_empty() => DEFAULT_SERVER_PORT,
                None => {
                    return Err(LauncherError::validation(
                        "unexpected text after ']' in server address",
                    ));
                }
            };
            return Self::new(host, port);
        }
        // Without brackets, split on ':': one part is a bare host
        // (default port); two parts are host + numeric port; three
        // or more parts are an IPv6 literal with the default port
        // (an unbracketed IPv6 address with a port is ambiguous,
        // so it must be written `[::1]:25565`). This mirrors how
        // Minecraft itself splits server addresses.
        let parts: Vec<&str> = text.split(':').collect();
        match parts.len() {
            1 => Self::new(text, DEFAULT_SERVER_PORT),
            2 => {
                let port = parse_port(parts[1])?;
                Self::new(parts[0], port)
            }
            _ => {
                if !text
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))
                {
                    return Err(LauncherError::validation(format!(
                        "invalid server address: '{text}'"
                    )));
                }
                Self::new(text, DEFAULT_SERVER_PORT)
            }
        }
    }

    /// `host:port`, bracketing IPv6 literals.
    pub fn to_address_string(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

impl fmt::Display for ServerAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_address_string())
    }
}

impl FromStr for ServerAddress {
    type Err = LauncherError;

    fn from_str(text: &str) -> Result<Self> {
        Self::parse(text)
    }
}

fn parse_port(text: &str) -> Result<u16> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(LauncherError::validation(format!(
            "server port must be a number, got '{text}'"
        )));
    }
    text.parse::<u16>()
        .map_err(|_| LauncherError::validation(format!("server port out of range: '{text}'")))
}

/// A hostname or IP literal: 1–253 characters, ASCII letters,
/// digits, `.`, `-`, `_` and `:` (for IPv6 literals) only — no
/// whitespace, no shell characters, no control characters.
fn validate_host(host: &str) -> Result<String> {
    if host.is_empty() {
        return Err(LauncherError::validation("server host is empty"));
    }
    if host.len() > 253 {
        return Err(LauncherError::validation(
            "server host is too long (max 253 characters)",
        ));
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':'))
    {
        return Err(LauncherError::validation(format!(
            "server host contains an invalid character: '{host}'"
        )));
    }
    Ok(host.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_host_only_defaults_to_25565() {
        let addr = ServerAddress::parse("play.example.com").unwrap();
        assert_eq!(addr.host, "play.example.com");
        assert_eq!(addr.port, 25565);
    }

    #[test]
    fn parse_host_and_port() {
        let addr = ServerAddress::parse("mc.example.com:25570").unwrap();
        assert_eq!(addr.host, "mc.example.com");
        assert_eq!(addr.port, 25570);
    }

    #[test]
    fn parse_ipv4_and_port() {
        let addr = ServerAddress::parse("127.0.0.1:25565").unwrap();
        assert_eq!(addr.host, "127.0.0.1");
        assert_eq!(addr.port, 25565);
    }

    #[test]
    fn parse_bracketed_ipv6() {
        let addr = ServerAddress::parse("[::1]:25566").unwrap();
        assert_eq!(addr.host, "::1");
        assert_eq!(addr.port, 25566);
        assert_eq!(addr.to_address_string(), "[::1]:25566");
    }

    #[test]
    fn parse_bare_ipv6_defaults_to_25565() {
        let addr = ServerAddress::parse("::1").unwrap();
        assert_eq!(addr.host, "::1");
        assert_eq!(addr.port, 25565);
    }

    #[test]
    fn parse_rejects_empty_and_bad_input() {
        assert!(ServerAddress::parse("").is_err());
        assert!(ServerAddress::parse("   ").is_err());
        assert!(ServerAddress::parse("exa mple.com").is_err());
        assert!(ServerAddress::parse("example.com:abc").is_err());
        assert!(ServerAddress::parse("example.com:0").is_err());
        assert!(ServerAddress::parse("example.com:65536").is_err());
        assert!(ServerAddress::parse("example.com:25565:extra").is_err());
        assert!(ServerAddress::parse("[::1").is_err());
        assert!(ServerAddress::parse("host; rm -rf /").is_err());
        assert!(ServerAddress::parse("host|cat").is_err());
    }
}
