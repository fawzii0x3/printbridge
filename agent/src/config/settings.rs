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

        Ok(dir)
    }

    /// Load settings from disk
    pub fn load() -> Result<Self> {
        let path = Self::config_path()?;

        if path.exists() {
            let content = fs::read_to_string(&path)?;
            let settings: Settings = serde_json::from_str(&content)?;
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

    /// Check if auth token matches
    pub fn check_auth(&self, token: Option<&str>) -> bool {
        match &self.security.auth_token {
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
        if self.security.auth_token.is_some() {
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
