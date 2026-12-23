//! Strict endpoint allowlist validation for official KuroCat Visit WebSocket relays.
//!
//! Mirrors `validateVisitWsUrl` in `visitClient.ts`:
//! - Production allows `wss://` on `kurocat.org` or valid `*.kurocat.org` subdomains only.
//! - Dev/test (`EndpointPolicy::AllowLoopback`) additionally allows `ws://` or `wss://`
//!   on `127.0.0.1` or `localhost`.
//! - Rejects arbitrary domains, suffix spoofing (`evil-kurocat.org`), embedded credentials,
//!   URI fragments, control characters, backslashes, and dot-segment path traversal.

use thiserror::Error;
use url::{Host, Url};

/// Official KuroCat Visit WebSocket gateway URL (`visitTypes.ts` `DEFAULT_VISIT_WS_URL`).
pub const DEFAULT_VISIT_WS_URL: &str = "wss://kurocat.org/ws/visit";

/// Maximum accepted raw WebSocket URL length (`visitClient.ts` `trimmed.length > 512`).
pub const MAX_VISIT_WS_URL_LEN: usize = 512;

/// Host allowlist policy applied when validating a Visit WebSocket endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EndpointPolicy {
    /// Strict production policy: `wss://` on `kurocat.org` or `*.kurocat.org` only.
    ProductionOnly,
    /// Dev and integration-test policy: allows production `wss://*.kurocat.org` plus
    /// `ws://` or `wss://` on `127.0.0.1` or `localhost`.
    #[default]
    AllowLoopback,
}

/// Validation failure returned when a candidate Visit WebSocket URL violates the allowlist.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EndpointError {
    #[error("visit WebSocket URL is empty")]
    Empty,
    #[error("visit WebSocket URL exceeds {MAX_VISIT_WS_URL_LEN} bytes")]
    TooLong,
    #[error("visit WebSocket URL contains illegal characters or backslashes")]
    IllegalCharacters,
    #[error("visit WebSocket URL contains dot-segment path traversal")]
    PathTraversal,
    #[error("invalid URL syntax: {0}")]
    InvalidSyntax(String),
    #[error("embedded credentials are forbidden in visit WebSocket URL")]
    CredentialsForbidden,
    #[error("URI fragments are forbidden in WebSocket URLs")]
    FragmentForbidden,
    #[error("unsupported URL scheme `{0}` (expected `wss` or loopback `ws`)")]
    UnsupportedScheme(String),
    #[error("missing or disallowed host `{0}`")]
    DisallowedHost(String),
}

/// Decode ASCII percent-encoded bytes (`%2e` / `%2E` / `%2f`) in a single path segment
/// so encoded dot-segments (`%2e%2e`) cannot bypass raw path traversal checks.
fn decode_percent_ascii(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            if idx + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[idx + 1] as char).to_digit(16)?;
            let lo = (bytes[idx + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Inspect the raw pre-normalized path before `url::Url::parse` collapses `..` segments.
fn contains_raw_path_traversal(trimmed: &str) -> bool {
    let Some((_, after_scheme)) = trimmed.split_once("://") else {
        return false;
    };
    let before_query_or_frag = after_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let Some((_, raw_path)) = before_query_or_frag.split_once('/') else {
        return false;
    };

    for seg in raw_path.split('/') {
        if seg == "." || seg == ".." {
            return true;
        }
        if let Some(decoded) = decode_percent_ascii(seg) {
            if decoded == "." || decoded == ".." || decoded.contains('/') || decoded.contains('\\')
            {
                return true;
            }
        } else if seg.contains('%') {
            return true;
        }
    }
    false
}

/// Validate a single DNS label (`1..=63` ASCII `[a-z0-9-]`, not starting or ending with `-`).
fn is_valid_dns_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// Returns `true` when `host` is `kurocat.org` or a valid subdomain `*.kurocat.org`.
pub fn is_official_kurocat_domain(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    if lower == "kurocat.org" {
        return true;
    }
    if let Some(sub) = lower.strip_suffix(".kurocat.org") {
        if sub.is_empty() || sub.starts_with('.') || sub.ends_with('.') || sub.contains("..") {
            return false;
        }
        return sub.split('.').all(is_valid_dns_label);
    }
    false
}

/// Returns `true` when `url` targets `127.0.0.1` or `localhost`.
pub fn is_loopback_endpoint(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.octets() == [127, 0, 0, 1],
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv6(_)) | None => false,
    }
}

/// Validate a Visit WebSocket URL against an explicit [`EndpointPolicy`].
pub fn validate_visit_ws_url_with_policy(
    raw: &str,
    policy: EndpointPolicy,
) -> Result<Url, EndpointError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EndpointError::Empty);
    }
    if trimmed.len() > MAX_VISIT_WS_URL_LEN {
        return Err(EndpointError::TooLong);
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c == '\\' || c.is_whitespace())
    {
        return Err(EndpointError::IllegalCharacters);
    }
    if contains_raw_path_traversal(trimmed) {
        return Err(EndpointError::PathTraversal);
    }

    let parsed = Url::parse(trimmed).map_err(|e| EndpointError::InvalidSyntax(e.to_string()))?;

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EndpointError::CredentialsForbidden);
    }
    if parsed.fragment().is_some() {
        return Err(EndpointError::FragmentForbidden);
    }
    if parsed
        .path()
        .split('/')
        .any(|seg| seg == "." || seg == "..")
    {
        return Err(EndpointError::PathTraversal);
    }

    let host_str = parsed
        .host_str()
        .ok_or_else(|| EndpointError::DisallowedHost(String::new()))?;

    match parsed.scheme() {
        "wss" => {
            if let Some(Host::Domain(domain)) = parsed.host() {
                if is_official_kurocat_domain(domain) {
                    return Ok(parsed);
                }
            }
            if policy == EndpointPolicy::AllowLoopback && is_loopback_endpoint(&parsed) {
                return Ok(parsed);
            }
            Err(EndpointError::DisallowedHost(host_str.to_string()))
        }
        "ws" => {
            if policy == EndpointPolicy::AllowLoopback && is_loopback_endpoint(&parsed) {
                return Ok(parsed);
            }
            if let Some(Host::Domain(domain)) = parsed.host() {
                if is_official_kurocat_domain(domain) {
                    return Err(EndpointError::UnsupportedScheme("ws".to_string()));
                }
            }
            Err(EndpointError::DisallowedHost(host_str.to_string()))
        }
        other => Err(EndpointError::UnsupportedScheme(other.to_string())),
    }
}

/// Validate a Visit WebSocket URL strictly against production rules
/// (`wss://` on `kurocat.org` or `*.kurocat.org` only; loopback rejected).
pub fn validate_production_visit_ws_url(raw: &str) -> Result<Url, EndpointError> {
    validate_visit_ws_url_with_policy(raw, EndpointPolicy::ProductionOnly)
}

/// Validate a Visit WebSocket URL allowing official production `wss://*.kurocat.org`
/// endpoints plus loopback `ws://`/`wss://` on `127.0.0.1` or `localhost` for dev/tests.
pub fn validate_visit_ws_url(raw: &str) -> Result<Url, EndpointError> {
    validate_visit_ws_url_with_policy(raw, EndpointPolicy::AllowLoopback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_official_production_kurocat_endpoints() {
        let default_url = validate_production_visit_ws_url(DEFAULT_VISIT_WS_URL)
            .expect("default official URL must pass production allowlist");
        assert_eq!(default_url.as_str(), "wss://kurocat.org/ws/visit");

        for valid in [
            "wss://kurocat.org",
            "wss://kurocat.org/ws/visit",
            "wss://visit.kurocat.org",
            "wss://visit.kurocat.org/ws/visit",
            "wss://node-ap1.visit.kurocat.org/ws/visit?region=ap",
            "  wss://VISIT.KUROCAT.ORG/ws/visit  ",
        ] {
            assert!(
                validate_production_visit_ws_url(valid).is_ok(),
                "expected production allowlist to accept {valid}"
            );
            assert!(
                validate_visit_ws_url(valid).is_ok(),
                "expected default allowlist to accept {valid}"
            );
        }
    }

    #[test]
    fn allows_loopback_in_dev_test_and_rejects_loopback_in_strict_production() {
        for loopback in [
            "ws://127.0.0.1:12345",
            "ws://127.0.0.1:12345/ws/visit",
            "wss://127.0.0.1:8443/ws/visit",
            "ws://localhost:9000/ws/visit",
            "wss://localhost/ws/visit",
        ] {
            let parsed = validate_visit_ws_url(loopback).unwrap_or_else(|e| {
                panic!("expected dev/test allowlist to accept {loopback}: {e}")
            });
            assert!(is_loopback_endpoint(&parsed));

            assert!(
                validate_production_visit_ws_url(loopback).is_err(),
                "expected strict production allowlist to reject loopback {loopback}"
            );
        }
    }

    #[test]
    fn rejects_insecure_ws_on_production_and_untrusted_or_spoofed_hosts() {
        for invalid in [
            "",
            "   ",
            "ws://kurocat.org",
            "ws://kurocat.org/ws/visit",
            "ws://visit.kurocat.org",
            "wss://evil.com",
            "wss://evil.com/ws/visit",
            "wss://evil-kurocat.org",
            "wss://evil-kurocat.org/ws/visit",
            "wss://kurocat.org.evil.com/ws/visit",
            "wss://.kurocat.org/ws/visit",
            "wss://..kurocat.org/ws/visit",
            "wss://a..b.kurocat.org/ws/visit",
            "wss://-bad.kurocat.org/ws/visit",
            "https://kurocat.org/ws/visit",
            "http://127.0.0.1:12345",
            "ws://192.168.1.20:8080/ws/visit",
            "ws://0.0.0.0:8080/ws/visit",
            "ws://localhost.evil.com:8080/ws/visit",
            "wss://user:pass@kurocat.org/ws/visit",
            "wss://token@visit.kurocat.org/ws/visit",
            "wss://kurocat.org/ws/../admin",
            "wss://kurocat.org/..",
            "wss://kurocat.org/ws/%2e%2e/admin",
            "wss://kurocat.org/ws/%2E%2E/admin",
            "wss://kurocat.org/ws\\..\\admin",
            "wss://kurocat.org/ws/visit#frag",
        ] {
            assert!(
                validate_visit_ws_url(invalid).is_err(),
                "expected allowlist to reject {invalid:?}"
            );
            assert!(
                validate_production_visit_ws_url(invalid).is_err(),
                "expected production allowlist to reject {invalid:?}"
            );
        }

        let overlong = format!("wss://visit.kurocat.org/{}", "a".repeat(520));
        assert_eq!(
            validate_visit_ws_url(&overlong),
            Err(EndpointError::TooLong)
        );
    }
}
