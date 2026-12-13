use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use anyhow::Result;

/// Application settings
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub server: ServerSettings,
    #[serde(default)]
    pub security: SecuritySettings,
    #[serde(default)]
    pub printing: PrintingSettings,
    #[serde(default)]
    pub logging: LoggingSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSettings {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
}

fn default_host() -> String {
    "127.0.0.1".to_string()
}

fn default_port() -> u16 {
    9718
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecuritySettings {
    #[serde(default = "default_allowed_origins")]
    pub allowed_origins: Vec<String>,
    #[serde(default)]
    pub auth_token: Option<String>,
    #[serde(default = "default_true")]
    pub https_only: bool,
    /// Hosts documents may be downloaded from. `None` allows any host.
    /// Entries are exact hosts or `*.example.com` suffix patterns.
    #[serde(default)]
    pub allowed_url_hosts: Option<Vec<String>>,
    /// Refuse downloads from loopback, private, link-local and other
    /// internal addresses, so a web page cannot use the agent to reach
    /// services on the user's network (SSRF). Hosts that are names are
    /// checked for `localhost` only; use `allowedUrlHosts` for strict control.
    #[serde(default = "default_true")]
    pub block_private_hosts: bool,
    /// Largest document the agent will download, in bytes.
    #[serde(default = "default_max_download_size")]
    pub max_download_size: u64,
    /// Largest blob a client may upload, in bytes.
    #[serde(default = "default_max_upload_size")]
    pub max_upload_size: u64,
}

/// Only pages served from this machine may connect out of the box. Any other
/// web app has to be added to `security.allowedOrigins` explicitly: with a
/// wildcard default every website the user visits could list their printers
/// and print to them.
fn default_allowed_origins() -> Vec<String> {
    [
        "http://localhost",
        "http://localhost:*",
        "http://127.0.0.1",
        "http://127.0.0.1:*",
        "https://localhost",
        "https://localhost:*",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn default_max_download_size() -> u64 {
    256 * 1024 * 1024
}

fn default_max_upload_size() -> u64 {
    128 * 1024 * 1024
}

fn default_true() -> bool {
    true
}

impl Default for SecuritySettings {
    fn default() -> Self {
        Self {
            allowed_origins: default_allowed_origins(),
            auth_token: None,
            https_only: true,
            allowed_url_hosts: None,
            block_private_hosts: true,
            max_download_size: default_max_download_size(),
            max_upload_size: default_max_upload_size(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintingSettings {
    #[serde(default)]
    pub temp_directory: Option<PathBuf>,
    #[serde(default = "default_cleanup_interval")]
    pub cleanup_interval: u64,
    #[serde(default = "default_max_cache_age")]
    pub max_cache_age: u64,
    #[serde(default)]
    pub default_printer: Option<String>,
}

fn default_cleanup_interval() -> u64 {
    3600 // 1 hour
}

fn default_max_cache_age() -> u64 {
    86400 // 24 hours
}

impl Default for PrintingSettings {
    fn default() -> Self {
        Self {
            temp_directory: None,
            cleanup_interval: default_cleanup_interval(),
            max_cache_age: default_max_cache_age(),
            default_printer: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoggingSettings {
    #[serde(default = "default_log_level")]
    pub level: String,
    #[serde(default = "default_max_files")]
    pub max_files: u32,
    #[serde(default = "default_max_size")]
    pub max_size: String,
}

fn default_log_level() -> String {
    "info".to_string()
}

fn default_max_files() -> u32 {
    5
}

fn default_max_size() -> String {
    "10MB".to_string()
}

impl Default for LoggingSettings {
    fn default() -> Self {
        Self {
            level: default_log_level(),
            max_files: default_max_files(),
            max_size: default_max_size(),
        }
    }
}

impl Settings {
    /// Get the config directory path
    pub fn config_dir() -> Result<PathBuf> {
        let dir = dirs::config_dir()
            .ok_or_else(|| anyhow::anyhow!("Could not determine config directory"))?
            .join("PrintBridge");

        if !dir.exists() {
            fs::create_dir_all(&dir)?;
        }

        // Keep cached documents private to the user on shared systems.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }

        Ok(dir)
    }

    /// Get the config file path
    pub fn config_path() -> Result<PathBuf> {
        Ok(Self::config_dir()?.join("config.json"))
    }

    /// Get the temp directory for downloads/cache
    pub fn temp_dir(&self) -> Result<PathBuf> {
        let dir = if let Some(ref custom) = self.printing.temp_directory {
            custom.clone()
        } else {
            dirs::data_local_dir()
                .ok_or_else(|| anyhow::anyhow!("Could not determine data directory"))?
                .join("PrintBridge")
                .join("cache")
        };

        if !dir.exists() {
            fs::create_dir_all(&dir)?;
        }

        // Keep cached documents private to the user on shared systems.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }

        Ok(dir)
    }

    /// Load settings from disk
    pub fn load() -> Result<Self> {
        let path = Self::config_path()?;

        if path.exists() {
            let content = fs::read_to_string(&path)?;
            let mut settings: Settings = serde_json::from_str(&content)?;
            // Treat an empty or whitespace-only token as unset so it can never
            // satisfy authentication or the non-loopback bind check.
            if settings
                .security
                .auth_token
                .as_deref()
                .map(|t| t.trim().is_empty())
                .unwrap_or(false)
            {
                settings.security.auth_token = None;
            }
            Ok(settings)
        } else {
            // Create default settings file
            let settings = Settings::default();
            settings.save()?;
            Ok(settings)
        }
    }

    /// Save settings to disk
    pub fn save(&self) -> Result<()> {
        let path = Self::config_path()?;
        let content = serde_json::to_string_pretty(self)?;
        fs::write(&path, content)?;
        // The file may hold the auth token: keep it private to the user.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    /// Whether the server is bound to a loopback address only.
    pub fn is_loopback_only(&self) -> bool {
        let host = self.server.host.trim();
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .map(|ip| ip.is_loopback())
                .unwrap_or(false)
    }

    /// Check if an origin is allowed
    pub fn is_origin_allowed(&self, origin: &str) -> bool {
        let origin = origin.trim().to_ascii_lowercase();
        self.security
            .allowed_origins
            .iter()
            .any(|pattern| origin_matches(&pattern.trim().to_ascii_lowercase(), &origin))
    }

    /// Check if a download host is allowed
    pub fn is_url_host_allowed(&self, host: &str) -> bool {
        match &self.security.allowed_url_hosts {
            None => true,
            Some(hosts) => {
                let host = host.to_ascii_lowercase();
                hosts.iter().any(|pattern| {
                    let pattern = pattern.trim().to_ascii_lowercase();
                    match pattern.strip_prefix("*.") {
                        Some(base) => {
                            host.len() > base.len() + 1
                                && host.ends_with(base)
                                && host.as_bytes()[host.len() - base.len() - 1] == b'.'
                        }
                        None => pattern == host,
                    }
                })
            }
        }
    }

    /// Whether a download host is an internal address that must not be fetched.
    pub fn is_internal_host(&self, host: &str) -> bool {
        if !self.security.block_private_hosts {
            return false;
        }
        is_internal_host(host)
    }

    /// Configured auth token, or `None` if unset or blank.
    pub fn effective_auth_token(&self) -> Option<&str> {
        self.security
            .auth_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }

    /// Check if auth token matches
    pub fn check_auth(&self, token: Option<&str>) -> bool {
        match self.effective_auth_token() {
            Some(expected) => token
                .map(|t| constant_time_eq(t.as_bytes(), expected.as_bytes()))
                .unwrap_or(false),
            None => true, // No auth required
        }
    }

    /// Validate a WebSocket handshake. Returns the HTTP status to reject with.
    ///
    /// A request without an `Origin` header cannot come from a browser page
    /// (browsers always send it on WebSocket handshakes), so it is a local
    /// program that could reach the print spooler directly anyway. It still
    /// has to present the auth token when one is configured.
    pub fn validate_handshake(&self, origin: Option<&str>, query: Option<&str>) -> Result<(), u16> {
        if let Some(origin) = origin {
            if !self.is_origin_allowed(origin) {
                return Err(403);
            }
        }
        if self.effective_auth_token().is_some() {
            let token = query.and_then(|q| {
                q.split('&')
                    .find_map(|pair| pair.strip_prefix("token="))
                    .map(percent_decode)
            });
            if !self.check_auth(token.as_deref()) {
                return Err(401);
            }
        }
        Ok(())
    }
}

/// Match an origin (`scheme://host[:port]`) against an allow-list pattern.
///
/// Supported patterns: `*` (anything), an exact origin, or an origin with a
/// single `*` standing for one or more host labels or a port, for example
/// `https://*.example.com` or `http://localhost:*`. A pattern without a
/// scheme (`*.example.com`) is compared against the host part only.
fn origin_matches(pattern: &str, origin: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let subject = if pattern.contains("://") {
        origin
    } else {
        match origin.split_once("://") {
            Some((_, rest)) => rest,
            None => return false,
        }
    };
    match pattern.split_once('*') {
        None => pattern == subject,
        Some((prefix, suffix)) => {
            if suffix.contains('*') || subject.len() <= prefix.len() + suffix.len() {
                return false;
            }
            if !subject.starts_with(prefix) || !subject.ends_with(suffix) {
                return false;
            }
            // The wildcard may only cover host-label or port characters, so it
            // can never swallow a scheme separator, a port colon or a path.
            let middle = &subject[prefix.len()..subject.len() - suffix.len()];
            let port_wildcard = prefix.ends_with(':') && suffix.is_empty();
            if port_wildcard {
                middle.chars().all(|c| c.is_ascii_digit())
            } else {
                !middle.starts_with('.')
                    && !middle.ends_with('.')
                    && middle
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
            }
        }
    }
}

/// True for `localhost` and for IP literals in loopback, private,
/// link-local, unique-local, CGNAT, multicast or unspecified ranges.
pub(crate) fn is_internal_host(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host.ends_with(".internal") {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(ip) => is_internal_ip(ip),
        Err(_) => false,
    }
}

/// True for loopback, private, link-local, unique-local, CGNAT, multicast
/// and unspecified addresses (IPv4-mapped IPv6 included).
pub(crate) fn is_internal_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => is_internal_v4(ip),
        std::net::IpAddr::V6(ip) => {
            // IPv4-mapped/-compatible (::ffff:a.b.c.d, ::a.b.c.d), NAT64
            // (64:ff9b::a.b.c.d) and 6to4 (2002:aabb:ccdd::) all carry an
            // IPv4 address that must pass the same check.
            let seg = ip.segments();
            let embedded = |hi: u16, lo: u16| {
                std::net::Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8)
            };
            if let Some(v4) = ip.to_ipv4() {
                if !ip.is_loopback() && !ip.is_unspecified() {
                    return is_internal_v4(v4);
                }
            }
            if seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] && is_internal_v4(embedded(seg[6], seg[7])) {
                return true;
            }
            if seg[..3] == [0x64, 0xff9b, 0x0001] {
                return true; // RFC 8215 local-use NAT64 (64:ff9b:1::/48)
            }
            if seg[0] == 0x2002 && is_internal_v4(embedded(seg[1], seg[2])) {
                return true;
            }
            let first = seg[0];
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (first & 0xfe00) == 0xfc00 // unique local (fc00::/7)
                || (first & 0xffc0) == 0xfe80 // link local (fe80::/10)
                || (first & 0xffc0) == 0xfec0 // deprecated site-local (fec0::/10)
                || (seg[0] == 0x2001 && seg[1] == 0x0db8) // documentation (2001:db8::/32)
        }
    }
}

fn is_internal_v4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || (o[0] == 100 && (64..128).contains(&o[1])) // CGNAT (100.64.0.0/10)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments (192.0.0.0/24)
        || (o[0] == 192 && o[1] == 0 && o[2] == 2) // TEST-NET-1 (192.0.2.0/24)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // benchmarking (198.18.0.0/15)
        || (o[0] == 198 && o[1] == 51 && o[2] == 100) // TEST-NET-2 (198.51.100.0/24)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113) // TEST-NET-3 (203.0.113.0/24)
        || o[0] >= 240 // reserved (240.0.0.0/4)
        || o[0] == 0
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Decode `%XX` escapes and `+` from a URL query value.
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_origins(origins: &[&str]) -> Settings {
        let mut s = Settings::default();
        s.security.allowed_origins = origins.iter().map(|o| o.to_string()).collect();
        s
    }

    #[test]
    fn default_only_allows_local_pages() {
        let s = Settings::default();
        assert!(s.is_origin_allowed("http://localhost"));
        assert!(s.is_origin_allowed("http://localhost:5173"));
        assert!(s.is_origin_allowed("http://127.0.0.1:8080"));
        assert!(!s.is_origin_allowed("https://example.com"));
        assert!(!s.is_origin_allowed("null"));
        assert!(!s.is_origin_allowed("http://localhost.evil.com"));
        assert!(!s.is_origin_allowed("http://localhost:80.evil.com"));
    }

    #[test]
    fn explicit_wildcard_allows_everything() {
        assert!(with_origins(&["*"]).is_origin_allowed("https://anything.example"));
    }

    #[test]
    fn exact_origin() {
        let s = with_origins(&["https://Example.com"]);
        assert!(s.is_origin_allowed("https://example.com"));
        assert!(!s.is_origin_allowed("https://example.com.evil.io"));
        assert!(!s.is_origin_allowed("http://example.com"));
    }

    #[test]
    fn subdomain_wildcard() {
        let s = with_origins(&["https://*.example.com"]);
        assert!(s.is_origin_allowed("https://app.example.com"));
        assert!(s.is_origin_allowed("https://a.b.example.com"));
        assert!(!s.is_origin_allowed("https://example.com"));
        assert!(!s.is_origin_allowed("http://app.example.com"));
        assert!(!s.is_origin_allowed("https://evil.io/.example.com"));
        assert!(!s.is_origin_allowed("https://evil.io:1.example.com"));
        assert!(!s.is_origin_allowed("https://.example.com"));
    }

    #[test]
    fn schemeless_pattern_matches_host_only() {
        let s = with_origins(&["*.example.com"]);
        assert!(s.is_origin_allowed("https://app.example.com"));
        assert!(s.is_origin_allowed("http://app.example.com"));
        assert!(!s.is_origin_allowed("https://evilexample.com"));
    }

    #[test]
    fn auth_check() {
        let mut s = Settings::default();
        assert!(s.check_auth(None));
        s.security.auth_token = Some("secret".to_string());
        assert!(!s.check_auth(None));
        assert!(!s.check_auth(Some("wrong!")));
        assert!(!s.check_auth(Some("secre")));
        assert!(s.check_auth(Some("secret")));
    }

    #[test]
    fn handshake_validation() {
        let mut s = Settings::default();
        assert_eq!(s.validate_handshake(Some("http://localhost:3000"), None), Ok(()));
        assert_eq!(s.validate_handshake(Some("https://evil.example"), None), Err(403));
        assert_eq!(s.validate_handshake(None, None), Ok(()));

        s.security.auth_token = Some("p@ss word&1".to_string());
        assert_eq!(s.validate_handshake(None, None), Err(401));
        assert_eq!(s.validate_handshake(None, Some("token=nope")), Err(401));
        assert_eq!(
            s.validate_handshake(Some("http://localhost"), Some("a=1&token=p%40ss%20word%261")),
            Ok(())
        );
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b%2Fc"), "a b/c");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%4"), "%4");
    }

    #[test]
    fn url_host_allow_list() {
        let mut s = Settings::default();
        assert!(s.is_url_host_allowed("anything.example"));
        s.security.allowed_url_hosts = Some(vec!["api.example.com".into(), "*.cdn.example.com".into()]);
        assert!(s.is_url_host_allowed("API.example.com"));
        assert!(s.is_url_host_allowed("a.cdn.example.com"));
        assert!(!s.is_url_host_allowed("cdn.example.com"));
        assert!(!s.is_url_host_allowed("evilcdn.example.com"));
        assert!(!s.is_url_host_allowed("example.com"));
    }

    #[test]
    fn internal_hosts_are_recognised() {
        for h in ["localhost", "LOCALHOST.", "127.0.0.1", "10.1.2.3", "192.168.0.5", "172.16.0.1",
                  "169.254.169.254", "100.64.0.1", "0.0.0.0", "192.0.0.1", "192.0.2.1",
                  "198.18.0.1", "198.19.255.254", "198.51.100.1", "203.0.113.1", "240.0.0.1",
                  "[::1]", "::1", "fd00::1", "fe80::1", "fec0::1", "64:ff9b:1::1", "2001:db8::1",
                  "::ffff:127.0.0.1", "::127.0.0.1", "64:ff9b::a9fe:a9fe", "64:ff9b::10.0.0.1",
                  "2002:c0a8:0001::1", "2002:7f00:1::", "printer.local", "db.internal", "app.localhost"] {
            assert!(is_internal_host(h), "{} should be internal", h);
        }
        for h in ["example.com", "8.8.8.8", "172.32.0.1", "100.128.0.1", "2606:4700::1111",
                  "::ffff:8.8.8.8", "64:ff9b::808:808", "2002:808:808::1"] {
            assert!(!is_internal_host(h), "{} should be public", h);
        }
        let mut s = Settings::default();
        assert!(s.is_internal_host("127.0.0.1"));
        s.security.block_private_hosts = false;
        assert!(!s.is_internal_host("127.0.0.1"));
    }

    #[test]
    fn blank_auth_token_is_ignored() {
        let mut s = Settings::default();
        s.security.auth_token = Some("   ".into());
        assert_eq!(s.effective_auth_token(), None);
        s.security.auth_token = Some("".into());
        assert_eq!(s.effective_auth_token(), None);
    }

    #[cfg(unix)]
    #[test]
    fn temp_dir_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let mut s = Settings::default();
        s.printing.temp_directory = Some(cache.clone());
        let resolved = s.temp_dir().unwrap();
        assert_eq!(resolved, cache);
        let mode = std::fs::metadata(&resolved).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn loopback_detection() {
        let mut s = Settings::default();
        assert!(s.is_loopback_only());
        s.server.host = "0.0.0.0".into();
        assert!(!s.is_loopback_only());
        s.server.host = "::1".into();
        assert!(s.is_loopback_only());
    }

    #[test]
    fn old_config_files_still_load() {
        let s: Settings = serde_json::from_str(
            r#"{"server":{"port":9000},"security":{"allowedOrigins":["*"],"httpsOnly":false}}"#,
        )
        .unwrap();
        assert_eq!(s.server.port, 9000);
        assert_eq!(s.server.host, "127.0.0.1");
        assert!(!s.security.https_only);
        assert!(s.is_origin_allowed("https://x.example"));
        assert_eq!(s.security.max_upload_size, 128 * 1024 * 1024);
    }
}
