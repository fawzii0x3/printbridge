use crate::config::Settings;
use crate::models::ContentType;
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Client, Url};
use std::net::SocketAddr;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::fs::OpenOptions;
use tokio::io::AsyncWriteExt;

/// Maximum number of HTTP redirects followed for a single download.
const MAX_REDIRECTS: usize = 5;

/// Request headers that callers must not override (routing / hop-by-hop).
const FORBIDDEN_HEADERS: &[&str] = &[
    "host",
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "content-length",
];

fn is_forbidden_header(name: &str) -> bool {
    FORBIDDEN_HEADERS
        .iter()
        .any(|h| name.trim().eq_ignore_ascii_case(h))
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str()
            .zip(b.host_str())
            .map(|(x, y)| x.eq_ignore_ascii_case(y))
            .unwrap_or(false)
        && a.port_or_known_default() == b.port_or_known_default()
}

/// Download manager for fetching documents
pub struct DownloadManager {
    client: Client,
    cache_dir: PathBuf,
    settings: Arc<Settings>,
}

/// A document fetched into the cache directory.
#[derive(Debug)]
pub struct Downloaded {
    pub path: PathBuf,
    pub content_type: Option<ContentType>,
    pub size: u64,
}

/// DNS resolver that drops internal addresses, so a public-looking host name
/// cannot point the agent at the local network (DNS rebinding). It runs for
/// the original request and for every redirect.
struct PublicOnlyResolver;

impl Resolve for PublicOnlyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|a| !crate::config::is_internal_ip(a.ip()))
                .collect();
            if addrs.is_empty() {
                // Log the reason locally, but return a generic lookup error so
                // clients cannot distinguish existing internal DNS names from
                // names that do not exist.
                log::warn!(
                    "Blocked download to {:?}: resolves only to internal addresses",
                    name.as_str()
                );
                let refused: Box<dyn std::error::Error + Send + Sync> =
                    "Could not resolve host".into();
                return Err(refused);
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// Describe a request error with its causes (reqwest's own message is only
/// "error sending request"), without the URL, which can carry tokens.
fn request_error(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut message = e.to_string();
    let mut source = std::error::Error::source(&e);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !message.contains(&text) {
            message.push_str(": ");
            message.push_str(&text);
        }
        source = cause.source();
    }
    message
}

/// Scheme and host rules, applied to the requested URL and to every redirect.
fn check_url(settings: &Settings, url: &Url) -> Result<(), String> {
    match url.scheme() {
        "https" => {}
        "http" if !settings.security.https_only => {}
        "http" => return Err("Only HTTPS URLs are allowed".into()),
        other => return Err(format!("Unsupported URL scheme: {}", other)),
    }
    let host = url.host_str().ok_or("URL has no host")?;
    if settings.is_internal_host(host) {
        return Err(format!("Internal address is not allowed: {}", host));
    }
    if !settings.is_url_host_allowed(host) {
        return Err(format!("Host is not in allowedUrlHosts: {}", host));
    }
    Ok(())
}

/// URL without credentials, query or fragment, safe to write to the log.
fn loggable(url: &Url) -> String {
    let port = url.port().map(|p| format!(":{}", p)).unwrap_or_default();
    format!(
        "{}://{}{}{}",
        url.scheme(),
        url.host_str().unwrap_or(""),
        port,
        url.path()
    )
}

impl DownloadManager {
    pub fn new(cache_dir: PathBuf, settings: Arc<Settings>) -> Result<Self> {
        let mut builder = Client::builder();
        if settings.security.block_private_hosts {
            // Through a proxy, the proxy resolves the target and the check
            // below would never see it, so proxies are not used while
            // internal addresses are blocked.
            builder = builder
                .dns_resolver(Arc::new(PublicOnlyResolver))
                .no_proxy();
        }
        let client = builder
            .user_agent(concat!("PrintBridge/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(300))
            // Never send Referer on redirects (document URLs can carry tokens).
            .referer(false)
            // Redirects are followed manually in `download` so every hop is
            // checked against `check_url` and caller headers are only sent to
            // the original origin.
            .redirect(redirect::Policy::none())
            .build()
            .context("Failed to create HTTP client")?;

        std::fs::create_dir_all(&cache_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&cache_dir, std::fs::Permissions::from_mode(0o700));
        }

        Ok(Self {
            client,
            cache_dir,
            settings,
        })
    }

    /// Download a document into the cache directory.
    ///
    /// The file is stored under a generated name: neither the URL nor a
    /// `Content-Disposition` header can influence where it is written. The
    /// content type comes from `hint`, the response `Content-Type`, the file
    /// name, or the first bytes of the body, in that order.
    pub async fn download(
        &self,
        url: &str,
        headers: Option<&HashMap<String, String>>,
        hint: Option<ContentType>,
    ) -> Result<Downloaded> {
        let initial_url = Url::parse(url).context("Invalid URL")?;
        check_url(&self.settings, &initial_url).map_err(|e| anyhow::anyhow!(e))?;
        let max_size = self.settings.security.max_download_size;

        if let Some(hdrs) = headers {
            for key in hdrs.keys() {
                if is_forbidden_header(key) {
                    bail!("Header {:?} is not allowed in download requests", key);
                }
            }
        }

        log::info!("Downloading: {}", loggable(&initial_url));

        let mut current_url = initial_url.clone();
        let mut redirects = 0usize;
        let response = loop {
            let mut request = self.client.get(current_url.clone());
            // Only send caller-supplied headers (which may carry API keys or
            // tokens) to the original origin, never across cross-origin redirects.
            if same_origin(&initial_url, &current_url) {
                if let Some(hdrs) = headers {
                    for (key, value) in hdrs {
                        request = request.header(key, value);
                    }
                }
            }

            // reqwest errors can embed the full URL, including query-string tokens.
            let response = request
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("Download request failed: {}", request_error(e)))?;

            let status = response.status();
            if status.is_redirection() {
                let Some(location) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                else {
                    break response;
                };
                if redirects >= MAX_REDIRECTS {
                    bail!("Download request failed: too many redirects");
                }
                let next_url = current_url
                    .join(location)
                    .context("Download request failed: invalid redirect URL")?;
                check_url(&self.settings, &next_url)
                    .map_err(|reason| anyhow::anyhow!("Download request failed: redirect refused: {}", reason))?;
                current_url = next_url;
                redirects += 1;
                continue;
            }
            break response;
        };

        let status = response.status();
        if !status.is_success() {
            bail!("Download failed with status: {}", status);
        }
        if let Some(len) = response.content_length() {
            if len > max_size {
                bail!("Document of {} bytes exceeds the {} byte limit", len, max_size);
            }
        }

        // Only the client's request (`hint`) may select raw printer passthrough;
        // response headers and filenames are untrusted and must not enable raw mode.
        let header_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(ContentType::from_mime)
            .filter(|c| !c.is_raw());

        let disposition_name = response
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .and_then(filename_from_disposition);
        let name_type = disposition_name
            .as_deref()
            .or_else(|| current_url.path_segments().and_then(|mut s| s.next_back()))
            .and_then(|name| Path::new(name).extension())
            .and_then(|e| e.to_str())
            .and_then(ContentType::from_extension)
            .filter(|c| !c.is_raw());

        let mut content_type = hint.or(header_type).or(name_type);

        let tmp_path = self
            .cache_dir
            .join(format!("dl_{}.part", uuid::Uuid::new_v4().as_simple()));
        let result = self
            .stream_to_file(response, &tmp_path, max_size, &mut content_type)
            .await;
        let size = match result {
            Ok(size) => size,
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(e);
            }
        };

        let extension = content_type.map(|c| c.extension()).unwrap_or("bin");
        let path = tmp_path.with_extension(extension);
        if let Err(e) = tokio::fs::rename(&tmp_path, &path).await {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(e).context("Failed to store download");
        }

        log::info!("Downloaded {} bytes from {}", size, loggable(&initial_url));
        Ok(Downloaded {
            path,
            content_type,
            size,
        })
    }

    async fn stream_to_file(
        &self,
        response: reqwest::Response,
        path: &Path,
        max_size: u64,
        content_type: &mut Option<ContentType>,
    ) -> Result<u64> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut file = opts
            .open(path)
            .await
            .context("Failed to create download file")?;
        let mut stream = response.bytes_stream();
        let mut total = 0u64;

        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|e| anyhow::anyhow!("Error reading download: {}", e.without_url()))?;
            if total == 0 && content_type.is_none() {
                *content_type = ContentType::from_magic(&chunk);
            }
            total += chunk.len() as u64;
            if total > max_size {
                bail!("Document exceeds the {} byte limit", max_size);
            }
            file.write_all(&chunk)
                .await
                .context("Error writing to file")?;
        }
        file.flush().await?;

        if total == 0 {
            bail!("Downloaded document is empty");
        }
        Ok(total)
    }

    /// Get cache directory
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Clean up old cached files
    pub async fn cleanup(&self, max_age_secs: u64) -> Result<u32> {
        let cutoff = std::time::SystemTime::now()
            .checked_sub(Duration::from_secs(max_age_secs))
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);

        let mut deleted = 0u32;
        let mut entries = tokio::fs::read_dir(&self.cache_dir).await?;

        while let Some(entry) = entries.next_entry().await? {
            let Ok(metadata) = entry.metadata().await else { continue };
            if !metadata.is_file() {
                continue;
            }
            let old = metadata.modified().map(|m| m < cutoff).unwrap_or(false);
            if old && tokio::fs::remove_file(entry.path()).await.is_ok() {
                deleted += 1;
            }
        }

        if deleted > 0 {
            log::info!("Cleaned up {} old cache files", deleted);
        }
        Ok(deleted)
    }

    /// Delete a cached file. Paths outside the cache directory are ignored.
    pub async fn delete(&self, path: &Path) -> Result<()> {
        if path.parent() == Some(self.cache_dir.as_path()) {
            tokio::fs::remove_file(path).await?;
        }
        Ok(())
    }
}

/// Extract the file name from a `Content-Disposition` header. It is only ever
/// used to guess the document type.
fn filename_from_disposition(value: &str) -> Option<String> {
    value.split(';').map(str::trim).find_map(|part| {
        let (key, val) = part.split_once('=')?;
        let key = key.trim().to_ascii_lowercase();
        if key != "filename" && key != "filename*" {
            return None;
        }
        let val = val.trim().trim_matches('"');
        // filename*=UTF-8''name.pdf
        let val = val.rsplit("''").next().unwrap_or(val);
        (!val.is_empty()).then(|| val.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Serve one canned HTTP response per connection; returns the base URL.
    async fn serve(response: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let response = response.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = socket.read(&mut buf).await;
                    let _ = socket.write_all(&response).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        format!("http://{}", addr)
    }

    fn http(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n", status, body.len());
        for (k, v) in headers {
            out.push_str(&format!("{}: {}\r\n", k, v));
        }
        out.push_str("\r\n");
        let mut bytes = out.into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    fn manager(dir: &Path, tweak: impl FnOnce(&mut Settings)) -> DownloadManager {
        let mut settings = Settings::default();
        settings.security.https_only = false;
        settings.security.block_private_hosts = false;
        tweak(&mut settings);
        DownloadManager::new(dir.to_path_buf(), Arc::new(settings)).unwrap()
    }

    fn files_in(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    #[tokio::test]
    async fn rejects_bad_schemes_and_hosts() {
        let dir = tempdir().unwrap();
        let strict = DownloadManager::new(dir.path().to_path_buf(), Arc::new(Settings::default())).unwrap();
        assert!(strict.download("http://example.com/a.pdf", None, None).await.is_err());
        assert!(strict.download("file:///etc/passwd", None, None).await.is_err());
        assert!(strict.download("ftp://example.com/a.pdf", None, None).await.is_err());
        assert!(strict.download("not a url", None, None).await.is_err());

        let limited = manager(dir.path(), |s| {
            s.security.allowed_url_hosts = Some(vec!["docs.example.com".into()]);
        });
        let err = limited.download("http://127.0.0.1:1/a.pdf", None, None).await.unwrap_err();
        assert!(err.to_string().contains("allowedUrlHosts"));
    }

    #[tokio::test]
    async fn internal_addresses_are_refused_by_default() {
        let dir = tempdir().unwrap();
        let mut settings = Settings::default();
        settings.security.https_only = false;
        let m = DownloadManager::new(dir.path().to_path_buf(), Arc::new(settings)).unwrap();
        for url in [
            "http://127.0.0.1:1/a.pdf",
            "http://localhost/a.pdf",
            "http://169.254.169.254/latest/meta-data",
            "http://10.0.0.1/a.pdf",
            "http://[::1]/a.pdf",
        ] {
            let err = m.download(url, None, None).await.unwrap_err();
            assert!(err.to_string().contains("Internal address"), "{}: {}", url, err);
        }
    }

    #[tokio::test]
    async fn resolver_drops_internal_addresses() {
        // "localhost" comes from the hosts file, so no network is needed.
        let name: Name = "localhost".parse().unwrap();
        let err = match PublicOnlyResolver.resolve(name).await {
            Ok(addrs) => panic!("resolved to {:?}", addrs.collect::<Vec<_>>()),
            Err(e) => e,
        };
        assert_eq!(err.to_string(), "Could not resolve host");
    }

    #[tokio::test]
    async fn a_name_resolving_to_an_internal_address_is_refused_without_leaking_dns() {
        // The name check in check_url would stop "localhost" first, so go
        // straight to the client to see that it consults the resolver and
        // returns a generic lookup error without revealing internal DNS names.
        let client = Client::builder()
            .dns_resolver(Arc::new(PublicOnlyResolver))
            .no_proxy()
            .build()
            .unwrap();
        let err = client.get("http://localhost:1/a.pdf").send().await.unwrap_err();
        let message = request_error(err);
        assert!(message.contains("Could not resolve host"), "{}", message);
        assert!(!message.contains("Internal address"), "{}", message);
        assert!(!message.contains("a.pdf"), "{}", message);
    }

    #[tokio::test]
    async fn content_type_comes_from_header_when_url_has_no_extension() {
        let dir = tempdir().unwrap();
        let base = serve(http("200 OK", &[("Content-Type", "application/pdf; charset=binary")], b"%PDF-1.4 hello")).await;
        let d = manager(dir.path(), |_| {})
            .download(&format!("{}/invoices/12345?token=secret", base), None, None)
            .await
            .unwrap();
        assert_eq!(d.content_type, Some(ContentType::Pdf));
        assert_eq!(d.path.extension().unwrap(), "pdf");
        assert_eq!(d.size, 14);
        assert_eq!(std::fs::read(&d.path).unwrap(), b"%PDF-1.4 hello");
    }

    #[tokio::test]
    async fn content_type_is_sniffed_as_a_last_resort() {
        let dir = tempdir().unwrap();
        let base = serve(http("200 OK", &[("Content-Type", "application/octet-stream")], b"\x89PNG\r\n\x1a\n....")).await;
        let d = manager(dir.path(), |_| {}).download(&format!("{}/img", base), None, None).await.unwrap();
        assert_eq!(d.content_type, Some(ContentType::Png));
    }

    #[tokio::test]
    async fn hostile_content_disposition_cannot_escape_the_cache() {
        let root = tempdir().unwrap();
        let cache = root.path().join("cache");
        let base = serve(http(
            "200 OK",
            &[("Content-Disposition", "attachment; filename=\"../../../evil.pdf\"")],
            b"%PDF-1.4",
        ))
        .await;
        let d = manager(&cache, |_| {}).download(&format!("{}/x", base), None, None).await.unwrap();
        assert_eq!(d.path.parent().unwrap(), cache);
        assert_eq!(d.content_type, Some(ContentType::Pdf));
        assert_eq!(files_in(root.path()), 1);
    }

    #[tokio::test]
    async fn size_limit_and_failures_leave_no_files_behind() {
        let dir = tempdir().unwrap();
        let m = manager(dir.path(), |s| s.security.max_download_size = 4);

        let big = serve(http("200 OK", &[], b"0123456789")).await;
        assert!(m.download(&format!("{}/a.pdf", big), None, None).await.is_err());

        let missing = serve(http("404 Not Found", &[], b"nope")).await;
        let err = m.download(&format!("{}/a.pdf", missing), None, None).await.unwrap_err();
        assert!(err.to_string().contains("404"));

        let empty = serve(http("200 OK", &[], b"")).await;
        assert!(m.download(&format!("{}/a.pdf", empty), None, None).await.is_err());

        assert_eq!(files_in(dir.path()), 0);
    }

    #[tokio::test]
    async fn redirects_are_checked_against_the_same_rules() {
        let dir = tempdir().unwrap();
        let target = serve(http("200 OK", &[], b"%PDF-1.4")).await;
        let hop = serve(http("302 Found", &[("Location", &format!("{}/a.pdf", target))], b"")).await;

        let open = manager(dir.path(), |_| {});
        assert!(open.download(&format!("{}/start", hop), None, None).await.is_ok());

        let hop_port = Url::parse(&hop).unwrap().port().unwrap();
        let _ = hop_port;
        // Only "localhost" is allowed, the redirect goes to 127.0.0.1.
        let limited = manager(dir.path(), |s| s.security.allowed_url_hosts = Some(vec!["localhost".into()]));
        let via_localhost = hop.replace("127.0.0.1", "localhost");
        let err = limited.download(&format!("{}/start", via_localhost), None, None).await.unwrap_err();
        assert!(err.to_string().contains("redirect") || err.to_string().contains("failed"), "{}", err);
    }

    #[tokio::test]
    async fn delete_only_touches_cache_files() {
        let root = tempdir().unwrap();
        let cache = root.path().join("cache");
        let m = manager(&cache, |_| {});
        let outside = root.path().join("keep.txt");
        std::fs::write(&outside, "x").unwrap();
        m.delete(&outside).await.unwrap();
        assert!(outside.exists());
        m.delete(&cache.join("..").join("keep.txt")).await.unwrap();
        assert!(outside.exists());

        let inside = cache.join("a.pdf");
        std::fs::write(&inside, "x").unwrap();
        m.delete(&inside).await.unwrap();
        assert!(!inside.exists());
    }

    #[test]
    fn disposition_parsing() {
        assert_eq!(filename_from_disposition("attachment; filename=\"a b.pdf\"").as_deref(), Some("a b.pdf"));
        assert_eq!(filename_from_disposition("attachment; filename*=UTF-8''x.png").as_deref(), Some("x.png"));
        assert_eq!(filename_from_disposition("inline"), None);
    }

    #[test]
    fn log_form_drops_secrets() {
        let url = Url::parse("https://user:pw@example.com/a/b.pdf?token=abc#frag").unwrap();
        assert_eq!(loggable(&url), "https://example.com/a/b.pdf");
        let url = Url::parse("http://127.0.0.1:8080/x?sig=1").unwrap();
        assert_eq!(loggable(&url), "http://127.0.0.1:8080/x");
    }

    #[tokio::test]
    async fn server_cannot_force_raw_content_type() {
        let dir = tempdir().unwrap();
        let m = manager(dir.path(), |_| {});

        let by_header = serve(http("200 OK", &[("Content-Type", "application/x-zpl")], b"^XA^XZ")).await;
        let d = m.download(&format!("{}/label", by_header), None, None).await.unwrap();
        assert_eq!(d.content_type, None);

        let by_name = serve(http("200 OK", &[("Content-Disposition", "attachment; filename=\"a.zpl\"")], b"^XA^XZ")).await;
        let d = m.download(&format!("{}/label.zpl", by_name), None, None).await.unwrap();
        assert_eq!(d.content_type, None);
    }

    #[tokio::test]
    async fn rejects_forbidden_headers() {
        let dir = tempdir().unwrap();
        let base = serve(http("200 OK", &[], b"%PDF-1.4")).await;
        let m = manager(dir.path(), |_| {});
        let mut hdrs = HashMap::new();
        hdrs.insert("Host".to_string(), "evil.example".to_string());
        let err = m.download(&format!("{}/a.pdf", base), Some(&hdrs), None).await.unwrap_err();
        assert!(err.to_string().contains("not allowed"), "{}", err);
    }

    #[tokio::test]
    async fn cross_origin_redirect_strips_custom_headers_and_referer() {
        let dir = tempdir().unwrap();
        let received = Arc::new(std::sync::Mutex::new(String::new()));
        let received_clone = received.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                *received_clone.lock().unwrap() = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                let _ = socket.write_all(&http("200 OK", &[], b"%PDF-1.4")).await;
                let _ = socket.shutdown().await;
            }
        });

        let hop = serve(http(
            "302 Found",
            &[("Location", &format!("http://{}/final.pdf", target_addr))],
            b"",
        ))
        .await;

        let mut hdrs = HashMap::new();
        hdrs.insert("X-API-Key".to_string(), "top-secret-key".to_string());
        let m = manager(dir.path(), |_| {});
        m.download(&format!("{}/start?secret=12345", hop), Some(&hdrs), None)
            .await
            .unwrap();

        let req_text = received.lock().unwrap().clone();
        assert!(!req_text.contains("x-api-key"), "leaked custom header: {}", req_text);
        assert!(!req_text.contains("top-secret-key"), "leaked secret: {}", req_text);
        assert!(!req_text.contains("referer:"), "leaked referer: {}", req_text);
        assert!(!req_text.contains("12345"), "leaked query token: {}", req_text);
    }
}
