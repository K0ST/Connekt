use crate::DaemonState;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::collections::HashSet;
use std::net::{Ipv6Addr, SocketAddr};
use std::sync::Arc;
use tracing::warn;

/// Normalized HTTP/HTTPS `Origin` (`scheme://host[:port]`) used for strict CORS & WS Origin checks.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NormalizedOrigin {
    pub scheme: OriginScheme,
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OriginScheme {
    Http,
    Https,
}

impl OriginScheme {
    fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

impl NormalizedOrigin {
    /// Returns `true` for exact loopback origins (`localhost`, `127.0.0.1`, `[::1]`) on any port.
    pub fn is_loopback(&self) -> bool {
        matches!(self.host.as_str(), "localhost" | "127.0.0.1" | "[::1]")
    }
}

/// Strictly parses an HTTP/HTTPS `Origin` header value (`scheme://host[:port]`).
///
/// Rejects `"null"`, non-`http`/`https` schemes, whitespace/control chars, paths/queries/fragments,
/// userinfo (`@`), backslashes, trailing empty ports, port `0`, and malformed hostnames/IPv6 literals.
pub fn parse_origin(raw: &str) -> Result<NormalizedOrigin, String> {
    if raw.is_empty() {
        return Err("origin must not be empty".to_string());
    }
    if raw.eq_ignore_ascii_case("null") {
        return Err("null origin is not allowed".to_string());
    }
    if !raw.is_ascii()
        || raw
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(format!("invalid characters in origin '{raw}'"));
    }

    let Some((scheme_raw, authority)) = raw.split_once("://") else {
        return Err(format!("origin '{raw}' must include http:// or https://"));
    };
    let scheme = if scheme_raw.eq_ignore_ascii_case("http") {
        OriginScheme::Http
    } else if scheme_raw.eq_ignore_ascii_case("https") {
        OriginScheme::Https
    } else {
        return Err(format!(
            "unsupported origin scheme '{scheme_raw}'; only http and https are allowed"
        ));
    };

    if authority.is_empty()
        || authority
            .bytes()
            .any(|b| matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\'))
    {
        return Err(format!(
            "origin '{raw}' must contain only scheme://host[:port] without userinfo, path, or query"
        ));
    }

    let (host, port) = if authority.starts_with('[') {
        let Some(end_bracket) = authority.find(']') else {
            return Err(format!("unclosed IPv6 literal in origin '{raw}'"));
        };
        let ipv6_str = &authority[1..end_bracket];
        let ipv6: Ipv6Addr = ipv6_str
            .parse()
            .map_err(|_| format!("invalid IPv6 literal '{ipv6_str}' in origin '{raw}'"))?;
        let rest = &authority[end_bracket + 1..];
        let port = parse_optional_port(rest, scheme, raw)?;
        (format!("[{ipv6}]"), port)
    } else {
        if authority.contains('[') || authority.contains(']') {
            return Err(format!("unexpected brackets in origin '{raw}'"));
        }
        let (host_raw, port) = match authority.split_once(':') {
            Some((h, p)) => (h, parse_port_digits(p, raw)?),
            None => (authority, scheme.default_port()),
        };
        validate_hostname(host_raw, raw)?;
        (host_raw.to_ascii_lowercase(), port)
    };

    Ok(NormalizedOrigin { scheme, host, port })
}

fn parse_optional_port(rest: &str, scheme: OriginScheme, raw: &str) -> Result<u16, String> {
    if rest.is_empty() {
        return Ok(scheme.default_port());
    }
    let Some(digits) = rest.strip_prefix(':') else {
        return Err(format!("unexpected suffix '{rest}' in origin '{raw}'"));
    };
    parse_port_digits(digits, raw)
}

fn parse_port_digits(digits: &str, raw: &str) -> Result<u16, String> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid port '{digits}' in origin '{raw}'"));
    }
    let port: u16 = digits
        .parse()
        .map_err(|_| format!("port out of range in origin '{raw}'"))?;
    if port == 0 {
        return Err(format!("port 0 is not allowed in origin '{raw}'"));
    }
    Ok(port)
}

fn validate_hostname(host: &str, raw: &str) -> Result<(), String> {
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err(format!("invalid host '{host}' in origin '{raw}'"));
    }
    Ok(())
}

/// Compiled security allowlist for Control API HTTP CORS and Control WebSocket `Origin` checks.
#[derive(Debug, Clone, Default)]
pub struct ControlSecurityPolicy {
    allowed_origins: HashSet<NormalizedOrigin>,
}

impl ControlSecurityPolicy {
    /// Compiles explicit `--allow-origin` entries, skipping any invalid values with a warning.
    pub fn from_raw_origins(raw_origins: &[String]) -> Self {
        let mut allowed_origins = HashSet::new();
        for raw in raw_origins {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            match parse_origin(trimmed) {
                Ok(parsed) => {
                    allowed_origins.insert(parsed);
                }
                Err(err) => {
                    warn!(origin = %trimmed, error = %err, "ignoring invalid configured allowed origin");
                }
            }
        }
        Self { allowed_origins }
    }

    /// Returns `true` when `raw` is a valid loopback origin or matches an explicitly allowed origin.
    pub fn is_origin_allowed(&self, raw: &str) -> bool {
        let Ok(parsed) = parse_origin(raw) else {
            return false;
        };
        parsed.is_loopback() || self.allowed_origins.contains(&parsed)
    }

    /// Evaluates whether `raw` `Origin` is allowed for an HTTP or Control WS request.
    ///
    /// - Always allows loopback origins (`localhost`, `127.0.0.1`, `[::1]`) and `--allow-origin`.
    /// - When `lan_control` is `true` (where Bearer/`?token=` auth is mandatory on non-loopback),
    ///   additionally allows an `http`/`https` `Origin` whose canonical `(host, effective_port)`
    ///   exactly matches the request's single `Host` header so the built-in Web Debugger at
    ///   `http://<lan-ip>:<port>/?token=<token>` works seamlessly without extra `--allow-origin`.
    pub fn is_origin_allowed_for_headers(
        &self,
        raw: &str,
        lan_control: bool,
        headers: &HeaderMap,
    ) -> bool {
        let Ok(parsed) = parse_origin(raw) else {
            return false;
        };
        if parsed.is_loopback() || self.allowed_origins.contains(&parsed) {
            return true;
        }
        if !lan_control {
            return false;
        }
        let Some((req_host, req_port)) = extract_canonical_host(headers, parsed.scheme) else {
            return false;
        };
        parsed.host == req_host && parsed.port == req_port
    }
}

/// Strictly parses a single HTTP `Host` header into canonical `(lowercase_host, effective_port)`
/// matching [`parse_origin`]'s normalization rules.
fn extract_canonical_host(headers: &HeaderMap, scheme: OriginScheme) -> Option<(String, u16)> {
    let mut hosts = headers.get_all(header::HOST).iter();
    let first = hosts.next()?;
    if hosts.next().is_some() {
        return None;
    }
    let raw = first.to_str().ok()?;
    if raw.is_empty()
        || !raw.is_ascii()
        || raw
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\'))
    {
        return None;
    }
    let synthetic = match scheme {
        OriginScheme::Http => format!("http://{raw}"),
        OriginScheme::Https => format!("https://{raw}"),
    };
    let normalized = parse_origin(&synthetic).ok()?;
    Some((normalized.host, normalized.port))
}

/// Generates a 256-bit (64-char lowercase hex) bearer token from the OS CSPRNG.
pub fn generate_auth_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    fill_os_random(&mut bytes)?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(out)
}

#[cfg(unix)]
fn fill_os_random(buf: &mut [u8]) -> std::io::Result<()> {
    use std::fs::File;
    use std::io::Read;
    let mut f = File::open("/dev/urandom")?;
    f.read_exact(buf)
}

#[cfg(windows)]
fn fill_os_random(buf: &mut [u8]) -> std::io::Result<()> {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut core::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let status = unsafe {
        BCryptGenRandom(
            core::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status >= 0 {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "BCryptGenRandom failed with NTSTATUS 0x{:08x}",
            status as u32
        )))
    }
}

/// Constant-time byte comparison for bearer tokens.
pub fn constant_time_eq(provided: &[u8], expected: &[u8]) -> bool {
    if provided.len() != expected.len() {
        let mut sink = 0u8;
        for &b in expected {
            sink |= b ^ 0x5A;
        }
        std::hint::black_box(sink);
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in provided.iter().zip(expected.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let text = first.to_str().ok()?;
    let (scheme, rest) = text.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim_start_matches(' ');
    if token.is_empty() || token.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    Some(token)
}

fn extract_query_token(query: Option<&str>) -> Option<String> {
    let query = query?;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k == "token" {
            let decoded = percent_decode(v)?;
            if !decoded.is_empty() {
                return Some(decoded);
            }
        }
    }
    None
}

fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_request_loopback(req: &Request<Body>) -> bool {
    req.extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|ci| ci.0.ip().to_canonical().is_loopback())
}

fn forbidden_response(is_api: bool, message: &str) -> Response {
    if is_api {
        (
            StatusCode::FORBIDDEN,
            Json(json!({
                "ok": false,
                "err_code": "FORBIDDEN",
                "err_msg": message,
            })),
        )
            .into_response()
    } else {
        (StatusCode::FORBIDDEN, format!("forbidden: {message}")).into_response()
    }
}

fn unauthorized_response(is_api: bool, message: &str) -> Response {
    let mut resp = if is_api {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "ok": false,
                "err_code": "UNAUTHORIZED",
                "err_msg": message,
            })),
        )
            .into_response()
    } else {
        (StatusCode::UNAUTHORIZED, format!("unauthorized: {message}")).into_response()
    };
    resp.headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    resp
}

/// Outer Control-route gate enforcing:
/// 1. S1: Loopback-only access by default unless `--lan-control` is enabled.
/// 2. S3: Strict `Origin` validation on all Control HTTP endpoints (including simple POST CSRF
///    and CORS preflight) and Control WebSocket `/api/v1/control` upgrades.
pub async fn control_ip_and_origin_middleware(
    State(state): State<Arc<DaemonState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let path = req.uri().path();
    let is_api = path.starts_with("/api/");

    let is_loopback = is_request_loopback(&req);
    if !is_loopback && !state.config.lan_control {
        return forbidden_response(
            is_api,
            "control API is restricted to loopback clients; pass --lan-control to allow LAN access",
        );
    }

    let mut origins = req.headers().get_all(header::ORIGIN).iter();
    if let Some(first) = origins.next() {
        if origins.next().is_some() {
            return forbidden_response(is_api, "multiple Origin headers are not allowed");
        }
        let Ok(origin_str) = first.to_str() else {
            return forbidden_response(is_api, "invalid Origin header");
        };
        if !state.security.is_origin_allowed_for_headers(
            origin_str,
            state.config.lan_control,
            req.headers(),
        ) {
            return forbidden_response(
                is_api,
                &format!("origin '{origin_str}' is not allowed"),
            );
        }
    }

    next.run(req).await
}

/// Inner Control-route gate (runs AFTER `CorsLayer` so browser `OPTIONS` preflight succeeds)
/// enforcing Bearer token authentication when configured.
///
/// Accepts `Authorization: Bearer <token>` on all Control routes, and additionally accepts
/// `?token=<token>` on WebSocket `/api/v1/control` and Web UI `/` (where browsers cannot attach
/// custom request headers).
pub async fn control_auth_middleware(
    State(state): State<Arc<DaemonState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let Some(expected) = state.config.auth_token.as_deref() else {
        return next.run(req).await;
    };

    let is_loopback = is_request_loopback(&req);
    if is_loopback && !state.config.require_auth_on_loopback {
        return next.run(req).await;
    }

    let path = req.uri().path();
    let is_api = path.starts_with("/api/");

    let authorized = if req.headers().contains_key(header::AUTHORIZATION) {
        extract_bearer_token(req.headers())
            .is_some_and(|provided| constant_time_eq(provided.as_bytes(), expected.as_bytes()))
    } else if path == "/api/v1/control" || path == "/" {
        extract_query_token(req.uri().query())
            .is_some_and(|provided| constant_time_eq(provided.as_bytes(), expected.as_bytes()))
    } else {
        false
    };

    if !authorized {
        let msg = if path == "/" {
            "missing or invalid bearer token; pass 'Authorization: Bearer <token>' or open '/?token=<token>'"
        } else if path == "/api/v1/control" {
            "missing or invalid bearer token; pass 'Authorization: Bearer <token>' or '?token=<token>'"
        } else {
            "missing or invalid bearer token"
        };
        return unauthorized_response(is_api, msg);
    }

    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_origin_parser_accepts_loopback_and_rejects_spoofs() {
        let policy = ControlSecurityPolicy::from_raw_origins(&[
            "http://192.168.50.10:9527".to_string(),
            "https://panel.internal".to_string(),
        ]);

        // Allowed loopback origins (http/https, with or without port)
        for ok in [
            "http://localhost",
            "https://localhost",
            "http://localhost:9527",
            "https://LOCALHOST:5173",
            "http://127.0.0.1",
            "http://127.0.0.1:9527",
            "https://127.0.0.1:8443",
            "http://[::1]",
            "http://[::1]:9527",
            "https://[::1]:443",
            "http://[0:0:0:0:0:0:0:1]:9527",
            // Explicitly allowlisted origins
            "http://192.168.50.10:9527",
            "https://panel.internal",
            "https://panel.internal:443",
        ] {
            assert!(policy.is_origin_allowed(ok), "expected allowed: {ok}");
        }

        // Rejected spoofed/malformed/disallowed origins
        for bad in [
            "",
            "null",
            "NULL",
            "http://evil.com",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "http://evil.localhost",
            "http://localhost@evil.com",
            "http://evil@localhost",
            "http://localhost\\@evil.com",
            "ftp://localhost",
            "ws://localhost:9527",
            "file://localhost",
            "http://localhost:9527/",
            "http://localhost:9527/api",
            "http://localhost:9527?x=1",
            "http://localhost:9527#frag",
            "http://localhost:",
            "http://localhost:0",
            "http://localhost:99999",
            "http://[::1]:",
            "http://[::1]:0",
            "http://192.168.50.10:8080",
            "http://panel.internal",
            "https://panel.internal:8443",
            "http://127.0.0.2:9527",
        ] {
            assert!(!policy.is_origin_allowed(bad), "expected rejected: {bad}");
        }
    }

    #[test]
    fn csprng_token_is_64_hex_chars_and_unique() {
        let a = generate_auth_token().expect("generate token a");
        let b = generate_auth_token().expect("generate token b");
        assert_eq!(a.len(), 64);
        assert_eq!(b.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(a, b);
    }

    #[test]
    fn query_token_extracts_and_percent_decodes() {
        assert_eq!(
            extract_query_token(Some("foo=1&token=abc%2D123%3D&bar=2")).as_deref(),
            Some("abc-123=")
        );
        assert_eq!(extract_query_token(Some("token=")), None);
        assert_eq!(extract_query_token(Some("other=1")), None);
        assert_eq!(extract_query_token(None), None);
    }

    #[test]
    fn constant_time_eq_checks_exact_match() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"secret1"));
        assert!(!constant_time_eq(b"", b"secret"));
    }
}
