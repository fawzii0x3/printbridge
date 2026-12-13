use crate::models::ContentType;
use anyhow::{bail, Context, Result};
use base64::Engine;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::fs::{File, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

/// Uploads a single connection may have in progress at once.
const MAX_UPLOADS_PER_CONNECTION: usize = 8;
/// Total uploads (in-progress + finished waiting to be printed) per connection.
const MAX_RETAINED_UPLOADS_PER_CONNECTION: usize = 64;
/// Total retained uploads across all connections.
const MAX_TOTAL_UPLOADS: usize = 256;
/// A connection may hold this many times `max_size` in uploads that have not
/// been submitted for printing yet (the documents of a batch being built).
const PENDING_BYTES_FACTOR: u64 = 8;
/// Global cap across all connections (including claimed files waiting to print).
const GLOBAL_BYTES_FACTOR: u64 = 16;

/// Manages chunked file uploads from the SDK.
///
/// Uploads are scoped to the connection that started them: another client can
/// neither append to nor print somebody else's upload. Files are stored under
/// a server-generated name, so nothing the client sends ends up in a path.
pub struct UploadManager {
    cache_dir: PathBuf,
    max_size: u64,
    uploads: Mutex<HashMap<(u64, String), UploadState>>,
    /// Total bytes reserved on disk across all active, finished, and claimed
    /// uploads until their files are actually deleted.
    reserved_bytes: AtomicU64,
}

struct UploadState {
    file: Option<File>,
    path: PathBuf,
    content_type: Option<ContentType>,
    total_size: u64,
    received: u64,
    next_chunk: u32,
    started: Instant,
}

/// A fully received upload, ready to print.
#[derive(Debug)]
pub struct FinishedUpload {
    pub path: PathBuf,
    pub content_type: Option<ContentType>,
    pub size: u64,
}

fn valid_upload_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl UploadManager {
    pub fn new(cache_dir: PathBuf, max_size: u64) -> Self {
        Self {
            cache_dir,
            max_size,
            uploads: Mutex::new(HashMap::new()),
            reserved_bytes: AtomicU64::new(0),
        }
    }

    /// Release bytes from the global upload budget once a claimed file has been
    /// deleted from disk.
    pub fn release_bytes(&self, bytes: u64) {
        let mut cur = self.reserved_bytes.load(Ordering::SeqCst);
        loop {
            let next = cur.saturating_sub(bytes);
            match self.reserved_bytes.compare_exchange_weak(
                cur,
                next,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    fn try_reserve_bytes(&self, bytes: u64) -> bool {
        let global_limit = self.max_size.saturating_mul(GLOBAL_BYTES_FACTOR);
        let mut cur = self.reserved_bytes.load(Ordering::SeqCst);
        loop {
            let next = cur.saturating_add(bytes);
            if next > global_limit {
                return false;
            }
            match self.reserved_bytes.compare_exchange_weak(
                cur,
                next,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Start a new upload
    pub async fn start_upload(
        &self,
        conn: u64,
        upload_id: &str,
        filename: &str,
        total_size: u64,
        content_type: Option<ContentType>,
    ) -> Result<()> {
        if !valid_upload_id(upload_id) {
            bail!("Invalid upload ID");
        }
        if total_size == 0 {
            bail!("Upload is empty");
        }
        if total_size > self.max_size {
            bail!(
                "Upload of {} bytes exceeds the {} byte limit",
                total_size,
                self.max_size
            );
        }

        // Only the extension of the client's file name is used, and only when
        // it maps to a known renderable document type. Raw types must come from
        // the print request itself, never from an untrusted filename.
        let content_type = content_type.or_else(|| {
            Path::new(filename)
                .extension()
                .and_then(|e| e.to_str())
                .and_then(ContentType::from_extension)
                .filter(|c| !c.is_raw())
        });
        let extension = content_type.map(|c| c.extension()).unwrap_or("upload");
        let path = self
            .cache_dir
            .join(format!("up_{}.{}", uuid::Uuid::new_v4().as_simple(), extension));

        let mut uploads = self.uploads.lock().await;
        let key = (conn, upload_id.to_string());
        if uploads.contains_key(&key) {
            bail!("Upload ID already in use: {}", upload_id);
        }
        if uploads.len() >= MAX_TOTAL_UPLOADS {
            bail!("Too many uploads queued across connections; try again later");
        }
        let mine = || uploads.iter().filter(|((c, _), _)| *c == conn).map(|(_, s)| s);
        if mine().filter(|s| s.received < s.total_size).count() >= MAX_UPLOADS_PER_CONNECTION {
            bail!("Too many uploads in progress");
        }
        if mine().count() >= MAX_RETAINED_UPLOADS_PER_CONNECTION {
            bail!("Too many uploads waiting to be printed; print them first");
        }
        let waiting: u64 = mine().map(|s| s.total_size).sum();
        if waiting.saturating_add(total_size) > self.max_size.saturating_mul(PENDING_BYTES_FACTOR) {
            bail!("Too much uploaded data is waiting to be printed; print it first");
        }
        if !self.try_reserve_bytes(total_size) {
            bail!("Agent upload cache is full; wait for pending jobs to finish");
        }

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let file = match opts.open(&path).await {
            Ok(f) => f,
            Err(e) => {
                self.release_bytes(total_size);
                return Err(e).context("Failed to create upload file");
            }
        };

        uploads.insert(
            key,
            UploadState {
                file: Some(file),
                path,
                content_type,
                total_size,
                received: 0,
                next_chunk: 0,
                started: Instant::now(),
            },
        );

        log::info!("Started upload {} ({} bytes)", upload_id, total_size);
        Ok(())
    }

    /// Receive a chunk. Chunks must arrive in order; an upload that breaks
    /// the rules is aborted and its partial file removed.
    pub async fn receive_chunk(
        &self,
        conn: u64,
        upload_id: &str,
        chunk_index: u32,
        data: &str, // Base64 encoded
    ) -> Result<(u64, u64)> {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(data)
            .context("Invalid base64 data")?;

        let key = (conn, upload_id.to_string());
        let mut uploads = self.uploads.lock().await;
        let state = uploads
            .get_mut(&key)
            .ok_or_else(|| anyhow::anyhow!("Upload not found: {}", upload_id))?;

        let problem = if chunk_index != state.next_chunk {
            Some(format!(
                "Chunk {} out of order (expected {})",
                chunk_index, state.next_chunk
            ))
        } else if decoded.is_empty() {
            Some("Empty chunk".to_string())
        } else if state.received + decoded.len() as u64 > state.total_size {
            Some("Upload exceeds its declared size".to_string())
        } else {
            None
        };

        let write_result = match problem {
            Some(p) => Err(anyhow::anyhow!(p)),
            None => match state.file.as_mut() {
                Some(file) => file
                    .write_all(&decoded)
                    .await
                    .context("Failed to write chunk"),
                None => Err(anyhow::anyhow!("Upload is already complete")),
            },
        };

        if let Err(e) = write_result {
            if let Some(state) = uploads.remove(&key) {
                self.release_bytes(state.total_size);
                discard(state).await;
            }
            return Err(e);
        }

        state.received += decoded.len() as u64;
        state.next_chunk += 1;

        // Flush and close the file descriptor as soon as the last byte arrives
        // so finished uploads waiting in a batch do not hold open descriptors.
        if state.received == state.total_size {
            if let Some(mut file) = state.file.take() {
                if let Err(e) = file.flush().await {
                    if let Some(state) = uploads.remove(&key) {
                        self.release_bytes(state.total_size);
                        discard(state).await;
                    }
                    return Err(e).context("Failed to flush upload file");
                }
            }
        }

        Ok((state.received, state.total_size))
    }

    /// Hand a fully received upload over for printing. The caller owns the
    /// file from here on and must call `release_bytes(finished.size)` after
    /// deleting it.
    pub async fn finish_upload(&self, conn: u64, upload_id: &str) -> Result<FinishedUpload> {
        let key = (conn, upload_id.to_string());
        let mut uploads = self.uploads.lock().await;
        let state = uploads
            .get(&key)
            .ok_or_else(|| anyhow::anyhow!("Upload not found: {}", upload_id))?;

        if state.received != state.total_size {
            bail!(
                "Upload incomplete: received {} of {} bytes",
                state.received,
                state.total_size
            );
        }

        let mut state = uploads.remove(&key).expect("checked above");
        if let Some(mut file) = state.file.take() {
            file.flush().await?;
        }

        log::info!("Completed upload {} ({} bytes)", upload_id, state.received);
        Ok(FinishedUpload {
            path: state.path,
            content_type: state.content_type,
            size: state.total_size,
        })
    }

    /// Cancel an upload
    pub async fn cancel_upload(&self, conn: u64, upload_id: &str) {
        let state = self
            .uploads
            .lock()
            .await
            .remove(&(conn, upload_id.to_string()));
        if let Some(state) = state {
            self.release_bytes(state.total_size);
            discard(state).await;
            log::info!("Cancelled upload {}", upload_id);
        }
    }

    /// Drop every unfinished upload of a closed connection.
    pub async fn cancel_connection(&self, conn: u64) {
        let stale: Vec<UploadState> = {
            let mut uploads = self.uploads.lock().await;
            let keys: Vec<_> = uploads.keys().filter(|(c, _)| *c == conn).cloned().collect();
            keys.into_iter().filter_map(|k| uploads.remove(&k)).collect()
        };
        for state in stale {
            self.release_bytes(state.total_size);
            discard(state).await;
        }
    }

    /// Get upload progress
    pub async fn get_progress(&self, conn: u64, upload_id: &str) -> Option<(u64, u64)> {
        let uploads = self.uploads.lock().await;
        uploads
            .get(&(conn, upload_id.to_string()))
            .map(|s| (s.received, s.total_size))
    }

    /// Abort uploads that have been open longer than `max_age`.
    pub async fn cleanup_stale(&self, max_age: Duration) -> u32 {
        let stale: Vec<UploadState> = {
            let mut uploads = self.uploads.lock().await;
            let keys: Vec<_> = uploads
                .iter()
                .filter(|(_, s)| s.started.elapsed() > max_age)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| uploads.remove(&k)).collect()
        };
        let count = stale.len() as u32;
        for state in stale {
            self.release_bytes(state.total_size);
            discard(state).await;
        }
        count
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }
}

async fn discard(state: UploadState) {
    drop(state.file);
    let _ = tokio::fs::remove_file(&state.path).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn files_in(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    #[tokio::test]
    async fn happy_path_assembles_file() {
        let dir = tempdir().unwrap();
        let m = UploadManager::new(dir.path().to_path_buf(), 1024);
        m.start_upload(1, "u1", "invoice.PDF", 10, None).await.unwrap();
        assert_eq!(m.receive_chunk(1, "u1", 0, &b64(b"%PDF-")).await.unwrap(), (5, 10));
        assert_eq!(m.get_progress(1, "u1").await, Some((5, 10)));
        m.receive_chunk(1, "u1", 1, &b64(b"12345")).await.unwrap();
        let done = m.finish_upload(1, "u1").await.unwrap();
        assert_eq!(done.content_type, Some(ContentType::Pdf));
        assert_eq!(done.path.extension().unwrap(), "pdf");
        assert_eq!(std::fs::read(&done.path).unwrap(), b"%PDF-12345");
        assert!(m.finish_upload(1, "u1").await.is_err());
    }

    #[tokio::test]
    async fn client_names_never_reach_the_file_system() {
        let dir = tempdir().unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir(&cache).unwrap();
        let m = UploadManager::new(cache.clone(), 1024);

        assert!(m.start_upload(1, "../../evil", "a.pdf", 4, None).await.is_err());
        assert!(m.start_upload(1, "a/b", "a.pdf", 4, None).await.is_err());

        m.start_upload(1, "ok", "../../../escape.pdf", 4, None).await.unwrap();
        m.receive_chunk(1, "ok", 0, &b64(b"data")).await.unwrap();
        let done = m.finish_upload(1, "ok").await.unwrap();
        assert_eq!(done.path.parent().unwrap(), cache);
        assert_eq!(files_in(dir.path()), 1, "nothing written outside the cache dir");
    }

    #[tokio::test]
    async fn size_limits_are_enforced() {
        let dir = tempdir().unwrap();
        let m = UploadManager::new(dir.path().to_path_buf(), 8);
        assert!(m.start_upload(1, "big", "a.pdf", 9, None).await.is_err());
        assert!(m.start_upload(1, "empty", "a.pdf", 0, None).await.is_err());

        m.start_upload(1, "u", "a.pdf", 4, None).await.unwrap();
        assert!(m.receive_chunk(1, "u", 0, &b64(b"toolong")).await.is_err());
        assert!(m.get_progress(1, "u").await.is_none(), "overflowing upload is aborted");
        assert_eq!(files_in(dir.path()), 0);
    }

    #[tokio::test]
    async fn chunks_must_be_sequential_and_complete() {
        let dir = tempdir().unwrap();
        let m = UploadManager::new(dir.path().to_path_buf(), 1024);
        m.start_upload(1, "u", "a.pdf", 8, None).await.unwrap();
        assert!(m.receive_chunk(1, "u", 1, &b64(b"abcd")).await.is_err());
        assert_eq!(files_in(dir.path()), 0);

        m.start_upload(1, "v", "a.pdf", 8, None).await.unwrap();
        m.receive_chunk(1, "v", 0, &b64(b"abcd")).await.unwrap();
        assert!(m.finish_upload(1, "v").await.is_err(), "incomplete upload cannot be printed");
        assert!(m.receive_chunk(1, "v", 1, "not base64!").await.is_err());
    }

    #[tokio::test]
    async fn uploads_are_scoped_to_their_connection() {
        let dir = tempdir().unwrap();
        let m = UploadManager::new(dir.path().to_path_buf(), 1024);
        m.start_upload(1, "u", "a.pdf", 4, None).await.unwrap();
        assert!(m.receive_chunk(2, "u", 0, &b64(b"abcd")).await.is_err());
        assert!(m.finish_upload(2, "u").await.is_err());
        assert!(m.start_upload(1, "u", "a.pdf", 4, None).await.is_err(), "duplicate id");
        m.start_upload(2, "u", "a.pdf", 4, None).await.unwrap();

        m.cancel_connection(1).await;
        assert!(m.get_progress(1, "u").await.is_none());
        assert!(m.get_progress(2, "u").await.is_some());
        assert_eq!(files_in(dir.path()), 1);
    }

    #[tokio::test]
    async fn per_connection_upload_cap_and_stale_cleanup() {
        let dir = tempdir().unwrap();
        let m = UploadManager::new(dir.path().to_path_buf(), 1024);
        for i in 0..MAX_UPLOADS_PER_CONNECTION {
            m.start_upload(1, &format!("u{}", i), "a.pdf", 4, None).await.unwrap();
        }
        assert!(m.start_upload(1, "extra", "a.pdf", 4, None).await.is_err());
        // Another connection is not affected.
        m.start_upload(2, "other", "a.pdf", 4, None).await.unwrap();

        // A finished upload waiting to be printed frees its slot.
        m.receive_chunk(1, "u0", 0, &b64(b"abcd")).await.unwrap();
        m.start_upload(1, "extra", "a.pdf", 4, None).await.unwrap();

        assert_eq!(m.cleanup_stale(Duration::from_secs(60)).await, 0);
        assert_eq!(m.cleanup_stale(Duration::ZERO).await, MAX_UPLOADS_PER_CONNECTION as u32 + 2);
        assert_eq!(files_in(dir.path()), 0);
    }

    #[tokio::test]
    async fn many_finished_uploads_can_wait_for_a_batch_up_to_a_byte_budget() {
        let dir = tempdir().unwrap();
        let m = UploadManager::new(dir.path().to_path_buf(), 10);
        // Budget: 8 x 10 bytes. Twenty 4-byte documents fit.
        for i in 0..20 {
            let id = format!("u{}", i);
            m.start_upload(1, &id, "a.pdf", 4, None).await.unwrap();
            m.receive_chunk(1, &id, 0, &b64(b"abcd")).await.unwrap();
        }
        let err = m.start_upload(1, "over", "a.pdf", 4, None).await.unwrap_err();
        assert!(err.to_string().contains("waiting to be printed"));
        // Printing one makes room again once its bytes are released.
        let done = m.finish_upload(1, "u0").await.unwrap();
        m.release_bytes(done.size);
        m.start_upload(1, "over", "a.pdf", 4, None).await.unwrap();
    }

    #[tokio::test]
    async fn raw_filename_extension_is_not_adopted() {
        let dir = tempdir().unwrap();
        let m = UploadManager::new(dir.path().to_path_buf(), 1024);
        m.start_upload(1, "u1", "evil.zpl", 4, None).await.unwrap();
        m.receive_chunk(1, "u1", 0, &b64(b"^XA^")).await.unwrap();
        let done = m.finish_upload(1, "u1").await.unwrap();
        assert_eq!(done.content_type, None);
    }

    #[tokio::test]
    async fn finished_uploads_close_fd_and_respect_global_budget() {
        let dir = tempdir().unwrap();
        let m = UploadManager::new(dir.path().to_path_buf(), 10);
        m.start_upload(1, "u1", "a.pdf", 4, None).await.unwrap();
        m.receive_chunk(1, "u1", 0, &b64(b"abcd")).await.unwrap();
        // File handle should already be closed before finish_upload.
        assert!(m.uploads.lock().await.get(&(1, "u1".into())).unwrap().file.is_none());

        // Claiming an upload keeps its bytes reserved until released.
        let done = m.finish_upload(1, "u1").await.unwrap();
        assert_eq!(m.reserved_bytes.load(Ordering::SeqCst), 4);
        m.release_bytes(done.size);
        assert_eq!(m.reserved_bytes.load(Ordering::SeqCst), 0);
    }
}
