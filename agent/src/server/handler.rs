use crate::cache::UploadManager;
use crate::config::Settings;
use crate::download::DownloadManager;
use crate::models::*;
use crate::print::{create_print_engine, detect_content_type, PrintEngine};
use crate::protocol::{error_codes, AgentMessage, ClientMessage};
use anyhow::Result;
use base64::Engine;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Semaphore;

/// Channel a connection's replies and pushed events are written to.
pub type Outbound = UnboundedSender<AgentMessage>;

/// Largest number of documents in one batch.
pub const MAX_BATCH_SIZE: usize = 5000;
/// Maximum length of a document URL in bytes.
const MAX_URL_LEN: usize = 8192;
/// Finished jobs kept for status lookups before the oldest are dropped.
const MAX_RETAINED_JOBS: usize = 2000;
/// Active (unfinished) single jobs per connection and globally.
const MAX_ACTIVE_JOBS_PER_CONN: usize = 64;
const MAX_ACTIVE_JOBS_GLOBAL: usize = 256;
/// Active batches per connection and globally.
const MAX_ACTIVE_BATCHES_PER_CONN: usize = 8;
const MAX_ACTIVE_BATCHES_GLOBAL: usize = 32;
/// Concurrent download/print executions across all jobs.
const MAX_CONCURRENT_EXECUTIONS: usize = 8;
/// How long a printer listing is reused. Listing shells out on Windows.
const PRINTER_CACHE_TTL: Duration = Duration::from_secs(5);
const MAX_RETRIES: u32 = 10;
const MAX_RETRY_DELAY_MS: u64 = 60_000;

struct JobEntry {
    job: PrintJob,
    conn: u64,
    cancel: Arc<AtomicBool>,
    /// True only once the owning task has finished (including any retries),
    /// so eviction never removes a job whose task is still running.
    done: bool,
}

struct BatchEntry {
    cancel: Arc<AtomicBool>,
}

/// Where a job's bytes come from, resolved and validated at submit time.
enum Source {
    Url {
        url: String,
        headers: Option<HashMap<String, String>>,
    },
    /// Inline payload for raw printing.
    Data(Arc<Vec<u8>>),
    /// A finished upload in the cache directory, with its reserved byte count.
    File {
        path: PathBuf,
        size: u64,
    },
}

/// A validated job, ready to run.
struct Prepared {
    source: Source,
    is_raw: bool,
    content_type: Option<ContentType>,
    printer: Option<String>,
    options: PrintOptions,
}

/// How a batch reacts to failures.
struct BatchPlan {
    on_error: BatchErrorMode,
    attempts: u32,
    retry_delay: Duration,
}

/// Document type from the first bytes of a cached file.
async fn sniff_content_type(path: &Path) -> Option<ContentType> {
    use tokio::io::AsyncReadExt;
    let mut head = [0u8; 16];
    let mut file = tokio::fs::File::open(path).await.ok()?;
    let read = file.read(&mut head).await.ok()?;
    ContentType::from_magic(&head[..read])
}

/// A request-level failure: error code and message for the client.
type Rejection = (&'static str, String);

fn reject(code: &'static str, message: impl Into<String>) -> Rejection {
    (code, message.into())
}

/// Handles incoming WebSocket messages
pub struct MessageHandler {
    inner: Arc<Inner>,
}

struct Inner {
    settings: Arc<Settings>,
    print_engine: Arc<dyn PrintEngine>,
    download_manager: DownloadManager,
    upload_manager: UploadManager,
    jobs: Mutex<HashMap<String, JobEntry>>,
    batches: Mutex<HashMap<(u64, String), BatchEntry>>,
    printer_cache: Mutex<Option<(Instant, Vec<PrinterInfo>)>>,
    execution_slots: Semaphore,
    start_time: Instant,
}

impl MessageHandler {
    pub fn new(settings: Arc<Settings>) -> Result<Self> {
        let print_engine: Arc<dyn PrintEngine> = Arc::from(create_print_engine()?);
        Self::with_engine(settings, print_engine)
    }

    /// Build a handler around a specific print engine (tests, mock agent).
    pub fn with_engine(settings: Arc<Settings>, print_engine: Arc<dyn PrintEngine>) -> Result<Self> {
        let cache_dir = settings.temp_dir()?;
        let download_manager = DownloadManager::new(cache_dir.clone(), settings.clone())?;
        let upload_manager = UploadManager::new(cache_dir, settings.security.max_upload_size);

        Ok(Self {
            inner: Arc::new(Inner {
                settings,
                print_engine,
                download_manager,
                upload_manager,
                jobs: Mutex::new(HashMap::new()),
                batches: Mutex::new(HashMap::new()),
                printer_cache: Mutex::new(None),
                execution_slots: Semaphore::new(MAX_CONCURRENT_EXECUTIONS),
                start_time: Instant::now(),
            }),
        })
    }

    /// Handle one message from connection `conn`. The reply, and every later
    /// event the request produces, is written to `out`.
    pub async fn handle_message(&self, conn: u64, msg: ClientMessage, out: &Outbound) {
        let inner = &self.inner;
        match msg {
            ClientMessage::GetStatus { id } => inner.handle_get_status(id, out).await,
            ClientMessage::GetPrinters { id } => inner.handle_get_printers(id, out).await,
            ClientMessage::Print { id, request } => {
                inner.clone().handle_print(conn, id, request, false, out).await
            }
            ClientMessage::PrintRaw { id, request } => {
                inner.clone().handle_print(conn, id, request, true, out).await
            }
            ClientMessage::PrintBatch { id, request } => {
                inner.clone().handle_print_batch(conn, id, request, out).await
            }
            ClientMessage::CancelJob { id, job_id } => inner.handle_cancel_job(conn, id, job_id, out),
            ClientMessage::CancelBatch { id, batch_id } => {
                inner.handle_cancel_batch(conn, id, batch_id, out)
            }
            ClientMessage::UploadStart {
                id,
                upload_id,
                filename,
                total_size,
                content_type,
            } => {
                let result = inner
                    .upload_manager
                    .start_upload(conn, &upload_id, &filename, total_size, content_type)
                    .await;
                let _ = out.send(match result {
                    Ok(()) => AgentMessage::UploadProgress {
                        id,
                        upload_id,
                        received: 0,
                        total: total_size,
                    },
                    Err(e) => AgentMessage::error(id, error_codes::UPLOAD_FAILED, &e.to_string()),
                });
            }
            ClientMessage::UploadChunk {
                id,
                upload_id,
                chunk_index,
                data,
            } => {
                let result = inner
                    .upload_manager
                    .receive_chunk(conn, &upload_id, chunk_index, &data)
                    .await;
                let _ = out.send(match result {
                    Ok((received, total)) => AgentMessage::UploadProgress {
                        id,
                        upload_id,
                        received,
                        total,
                    },
                    Err(e) => AgentMessage::error(id, error_codes::UPLOAD_FAILED, &e.to_string()),
                });
            }
            ClientMessage::UploadComplete {
                id,
                upload_id,
                mut request,
            } => {
                // Same as `print` with the upload as its source.
                request.url = None;
                request.data = None;
                request.upload_id = Some(upload_id);
                inner.clone().handle_print(conn, id, request, false, out).await
            }
            ClientMessage::Ping { id } => {
                let _ = out.send(AgentMessage::Pong { id });
            }
        }
    }

    /// Release what a closed connection left behind. Jobs and batches that
    /// were already accepted keep printing (they own their documents); only
    /// uploads that were never submitted for printing are discarded.
    pub async fn connection_closed(&self, conn: u64) {
        self.inner.upload_manager.cancel_connection(conn).await;
    }

    /// Remove cache files older than `max_age_secs` and abort stale uploads.
    pub async fn cleanup(&self, max_age_secs: u64) {
        let stale = self
            .inner
            .upload_manager
            .cleanup_stale(Duration::from_secs(max_age_secs))
            .await;
        if stale > 0 {
            log::info!("Aborted {} stale uploads", stale);
        }
        if let Err(e) = self.inner.download_manager.cleanup(max_age_secs).await {
            log::warn!("Cache cleanup failed: {}", e);
        }
    }
}

impl Inner {
    // ------------------------------------------------------------------
    // Printers
    // ------------------------------------------------------------------

    async fn printers(&self) -> Result<Vec<PrinterInfo>> {
        if let Some((at, printers)) = self.printer_cache.lock().unwrap().as_ref() {
            if at.elapsed() < PRINTER_CACHE_TTL {
                return Ok(printers.clone());
            }
        }
        let engine = self.print_engine.clone();
        let printers = tokio::task::spawn_blocking(move || engine.get_printers()).await??;
        *self.printer_cache.lock().unwrap() = Some((Instant::now(), printers.clone()));
        Ok(printers)
    }

    /// Resolve the printer a job goes to, returning its exact name.
    async fn resolve_printer(&self, requested: Option<&str>) -> Result<String, Rejection> {
        let printers = self
            .printers()
            .await
            .map_err(|e| reject(error_codes::INTERNAL_ERROR, format!("Could not list printers: {}", e)))?;

        let wanted = requested
            .map(str::to_string)
            .filter(|p| !p.trim().is_empty())
            .or_else(|| self.settings.printing.default_printer.clone())
            .or_else(|| printers.iter().find(|p| p.is_default).map(|p| p.name.clone()))
            .ok_or_else(|| {
                reject(
                    error_codes::PRINTER_NOT_FOUND,
                    "No printer specified and no default printer is configured",
                )
            })?;

        printers
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&wanted))
            .map(|p| p.name.clone())
            .ok_or_else(|| {
                reject(
                    error_codes::PRINTER_NOT_FOUND,
                    format!("Printer not found: {}", wanted),
                )
            })
    }

    async fn handle_get_status(&self, id: String, out: &Outbound) {
        let printer_count = self.printers().await.map(|p| p.len()).unwrap_or(0);
        let queue_length = self
            .jobs
            .lock()
            .unwrap()
            .values()
            .filter(|e| !e.job.status.is_terminal())
            .count();

        let _ = out.send(AgentMessage::Status {
            id,
            status: AgentStatus {
                version: env!("CARGO_PKG_VERSION").to_string(),
                platform: std::env::consts::OS.to_string(),
                printer_count,
                queue_length,
                uptime: self.start_time.elapsed().as_millis() as u64,
            },
        });
    }

    async fn handle_get_printers(&self, id: String, out: &Outbound) {
        let _ = out.send(match self.printers().await {
            Ok(printers) => AgentMessage::Printers { id, printers },
            Err(e) => AgentMessage::error(id, error_codes::INTERNAL_ERROR, &e.to_string()),
        });
    }

    // ------------------------------------------------------------------
    // Request validation
    // ------------------------------------------------------------------

    /// Check a print request without side effects.
    fn validate(&self, request: &PrintRequest, is_raw: bool) -> Result<(), Rejection> {
        let sources = [
            request.url.is_some(),
            request.data.is_some(),
            request.upload_id.is_some(),
        ]
        .iter()
        .filter(|s| **s)
        .count();
        if sources != 1 {
            return Err(reject(
                error_codes::INVALID_REQUEST,
                "Provide exactly one of url, data or uploadId",
            ));
        }
        request
            .options
            .validate()
            .map_err(|e| reject(error_codes::INVALID_REQUEST, e))?;

        if let Some(url) = &request.url {
            if url.len() > MAX_URL_LEN {
                return Err(reject(
                    error_codes::INVALID_REQUEST,
                    format!("URL exceeds the {} byte limit", MAX_URL_LEN),
                ));
            }
            // file:// and friends would let a web page print any local file.
            let lower = url.trim_start().to_ascii_lowercase();
            if !lower.starts_with("https://") && !lower.starts_with("http://") {
                return Err(reject(
                    error_codes::INVALID_REQUEST,
                    "Only http(s) URLs can be printed",
                ));
            }
            if self.settings.security.https_only && !lower.starts_with("https://") {
                return Err(reject(
                    error_codes::INVALID_REQUEST,
                    "Only HTTPS URLs are allowed",
                ));
            }
        }

        let raw = is_raw || request.content_type.map(|c| c.is_raw()).unwrap_or(false);
        if request.data.is_some() && !raw {
            return Err(reject(
                error_codes::INVALID_REQUEST,
                "Inline data is only supported for raw printing; upload documents instead",
            ));
        }
        Ok(())
    }

    /// Validate a request and take ownership of its source.
    async fn prepare(&self, conn: u64, request: PrintRequest, is_raw: bool) -> Result<Prepared, Rejection> {
        self.validate(&request, is_raw)?;
        let is_raw = is_raw || request.content_type.map(|c| c.is_raw()).unwrap_or(false);
        let mut content_type = request.content_type;

        let source = if let Some(url) = request.url {
            Source::Url {
                url: url.trim().to_string(),
                headers: request.headers,
            }
        } else if let Some(data) = request.data {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data.as_bytes())
                .map_err(|_| reject(error_codes::INVALID_REQUEST, "data is not valid base64"))?;
            if bytes.is_empty() {
                return Err(reject(error_codes::INVALID_REQUEST, "data is empty"));
            }
            Source::Data(Arc::new(bytes))
        } else {
            let upload_id = request.upload_id.unwrap_or_default();
            let upload = self
                .upload_manager
                .finish_upload(conn, &upload_id)
                .await
                .map_err(|e| reject(error_codes::UPLOAD_FAILED, e.to_string()))?;
            let upload_type = upload.content_type.filter(|c| is_raw || !c.is_raw());
            content_type = content_type.or(upload_type);
            if content_type.is_none() {
                content_type = sniff_content_type(&upload.path).await;
            }
            let path = self.with_matching_extension(upload.path, content_type).await;
            Source::File {
                path,
                size: upload.size,
            }
        };

        Ok(Prepared {
            source,
            is_raw,
            content_type,
            printer: request.printer,
            options: request.options,
        })
    }

    // ------------------------------------------------------------------
    // Job store
    // ------------------------------------------------------------------

    fn check_job_capacity(&self, conn: u64) -> Result<(), Rejection> {
        let jobs = self.jobs.lock().unwrap();
        let mut active_global = 0usize;
        let mut active_conn = 0usize;
        for entry in jobs.values() {
            if !entry.done {
                active_global += 1;
                if entry.conn == conn {
                    active_conn += 1;
                }
            }
        }
        if active_conn >= MAX_ACTIVE_JOBS_PER_CONN {
            return Err(reject(
                error_codes::INVALID_REQUEST,
                "Too many active print jobs on this connection",
            ));
        }
        if active_global >= MAX_ACTIVE_JOBS_GLOBAL {
            return Err(reject(
                error_codes::INVALID_REQUEST,
                "Agent job queue is full; try again later",
            ));
        }
        Ok(())
    }

    fn insert_job(&self, job: PrintJob, conn: u64) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut jobs = self.jobs.lock().unwrap();

        if jobs.len() >= MAX_RETAINED_JOBS {
            let mut finished: Vec<(String, jiff::Timestamp)> = jobs
                .iter()
                .filter(|(_, e)| e.done)
                .map(|(id, e)| (id.clone(), e.job.updated_at))
                .collect();
            finished.sort_by_key(|(_, at)| *at);
            for (id, _) in finished.into_iter().take(MAX_RETAINED_JOBS / 4) {
                jobs.remove(&id);
            }
        }

        jobs.insert(
            job.id.clone(),
            JobEntry {
                job,
                conn,
                cancel: cancel.clone(),
                done: false,
            },
        );
        cancel
    }

    fn mark_job_done(&self, job_id: &str) {
        if let Some(entry) = self.jobs.lock().unwrap().get_mut(job_id) {
            entry.done = true;
        }
    }

    /// Apply `change` unless the job already reached a final state (for
    /// example it was cancelled meanwhile). Returns the stored job.
    fn update_job(&self, job_id: &str, change: impl FnOnce(&mut PrintJob)) -> Option<PrintJob> {
        let mut jobs = self.jobs.lock().unwrap();
        let entry = jobs.get_mut(job_id)?;
        if !entry.job.status.is_terminal() {
            change(&mut entry.job);
        }
        Some(entry.job.clone())
    }

    // ------------------------------------------------------------------
    // Single jobs
    // ------------------------------------------------------------------

    async fn handle_print(
        self: Arc<Self>,
        conn: u64,
        id: String,
        request: PrintRequest,
        is_raw: bool,
        out: &Outbound,
    ) {
        if let Err((code, message)) = self.check_job_capacity(conn) {
            let _ = out.send(AgentMessage::error(id, code, &message));
            return;
        }

        let prepared = match self.prepare(conn, request, is_raw).await {
            Ok(p) => p,
            Err((code, message)) => {
                let _ = out.send(AgentMessage::error(id, code, &message));
                return;
            }
        };

        let printer = match self.resolve_printer(prepared.printer.as_deref()).await {
            Ok(p) => p,
            Err((code, message)) => {
                self.discard_source(&prepared.source).await;
                let _ = out.send(AgentMessage::error(id, code, &message));
                return;
            }
        };

        let job = PrintJob::new(&printer, prepared.content_type, prepared.options.clone());
        let job_id = job.id.clone();
        let cancel = self.insert_job(job.clone(), conn);

        // The acceptance must be queued before the task can emit any event.
        let _ = out.send(AgentMessage::JobAccepted {
            id: id.clone(),
            job,
        });

        let out = out.clone();
        tokio::spawn(async move {
            let events = Some((&out, id.as_str()));
            let job = self.run_job(&job_id, &prepared, &cancel, events).await;
            self.mark_job_done(&job_id);
            self.discard_source(&prepared.source).await;

            let message = match job.status {
                JobStatus::Completed => {
                    log::info!("Job {} completed", job.id);
                    AgentMessage::JobCompleted { id, job }
                }
                JobStatus::Failed => {
                    let error = job.error.clone().unwrap_or_else(|| "Print failed".into());
                    log::error!("Job {} failed: {}", job.id, error);
                    AgentMessage::JobFailed { id, job, error }
                }
                // Cancelled: the cancelJob reply already told the client.
                _ => return,
            };
            let _ = out.send(message);
        });
    }

    /// Run one attempt of a job and return its stored state afterwards.
    /// Status changes are pushed to `events` (sender and request id).
    async fn run_job(
        &self,
        job_id: &str,
        prepared: &Prepared,
        cancel: &AtomicBool,
        events: Option<(&Outbound, &str)>,
    ) -> PrintJob {
        let _permit = self.execution_slots.acquire().await;
        let result = self.execute(job_id, prepared, cancel, events).await;
        let job = self.update_job(job_id, |job| match &result {
            Ok(true) => job.set_status(JobStatus::Completed),
            Ok(false) => job.set_status(JobStatus::Cancelled),
            Err(e) => job.set_error(e.to_string()),
        });
        job.unwrap_or_else(|| {
            let mut fallback = PrintJob::new(
                prepared.printer.as_deref().unwrap_or_default(),
                prepared.content_type,
                prepared.options.clone(),
            );
            fallback.id = job_id.to_string();
            match result {
                Ok(true) => fallback.set_status(JobStatus::Completed),
                Ok(false) => fallback.set_status(JobStatus::Cancelled),
                Err(e) => fallback.set_error(e.to_string()),
            }
            fallback
        })
    }

    /// Download (if needed) and print. `Ok(false)` means cancelled.
    async fn execute(
        &self,
        job_id: &str,
        prepared: &Prepared,
        cancel: &AtomicBool,
        events: Option<(&Outbound, &str)>,
    ) -> Result<bool> {
        let notify = |status: JobStatus| {
            let job = self.update_job(job_id, |job| job.set_status(status));
            if let (Some((out, id)), Some(job)) = (events, job) {
                if job.status == status {
                    let _ = out.send(AgentMessage::JobStatus {
                        id: id.to_string(),
                        job,
                    });
                }
            }
        };

        if cancel.load(Ordering::SeqCst) {
            return Ok(false);
        }

        let mut content_type = prepared.content_type;
        let mut downloaded: Option<PathBuf> = None;

        let file: Option<PathBuf> = match &prepared.source {
            Source::Url { url, headers } => {
                notify(JobStatus::Downloading);
                let hint = if prepared.is_raw { None } else { content_type };
                let d = self
                    .download_manager
                    .download(url, headers.as_ref(), hint)
                    .await?;
                content_type = content_type.or(d.content_type);
                downloaded = Some(d.path.clone());
                Some(d.path)
            }
            Source::File { path, .. } => {
                content_type = content_type.or_else(|| {
                    detect_content_type(path).filter(|c| prepared.is_raw || !c.is_raw())
                });
                Some(path.clone())
            }
            Source::Data(_) => None,
        };

        let outcome = self
            .print(job_id, prepared, cancel, content_type, file.as_deref(), &notify)
            .await;

        if let Some(path) = downloaded {
            let _ = self.download_manager.delete(&path).await;
        }
        outcome
    }

    async fn print(
        &self,
        job_id: &str,
        prepared: &Prepared,
        cancel: &AtomicBool,
        content_type: Option<ContentType>,
        file: Option<&Path>,
        notify: &impl Fn(JobStatus),
    ) -> Result<bool> {
        if cancel.load(Ordering::SeqCst) {
            return Ok(false);
        }

        // Only the client's request (`printRaw` or an explicit raw contentType
        // on the request) may select raw printer passthrough.
        let raw = prepared.is_raw;
        if !raw && content_type.map(|c| c.is_raw()).unwrap_or(false) {
            anyhow::bail!(
                "{}: raw content types require printRaw or an explicit raw contentType",
                error_codes::UNSUPPORTED_FORMAT
            );
        }
        if !raw && content_type.is_none() {
            anyhow::bail!(
                "{}: could not determine the document type; set contentType",
                error_codes::UNSUPPORTED_FORMAT
            );
        }

        let printer = self
            .update_job(job_id, |job| job.content_type = content_type)
            .map(|job| job.printer)
            .unwrap_or_default();
        notify(JobStatus::Printing);

        let engine = self.print_engine.clone();
        let options = prepared.options.clone();
        let file = file.map(Path::to_path_buf);
        let data = match &prepared.source {
            Source::Data(bytes) => Some(bytes.clone()),
            _ => None,
        };

        tokio::task::spawn_blocking(move || -> Result<()> {
            if raw {
                match (data, file) {
                    (Some(bytes), _) => engine.print_raw(&bytes, &printer),
                    (None, Some(path)) => engine.print_raw(&std::fs::read(path)?, &printer),
                    (None, None) => anyhow::bail!("Nothing to print"),
                }
            } else {
                let path = file.ok_or_else(|| anyhow::anyhow!("Nothing to print"))?;
                engine.print_document(&path, &printer, &options)
            }
        })
        .await??;

        Ok(true)
    }

    /// Print engines pick the renderer from the file extension, so a cached
    /// file is renamed to the extension of the type it was declared as.
    async fn with_matching_extension(&self, path: PathBuf, content_type: Option<ContentType>) -> PathBuf {
        let Some(content_type) = content_type else {
            return path;
        };
        if detect_content_type(&path) == Some(content_type) {
            return path;
        }
        let renamed = path.with_extension(content_type.extension());
        match tokio::fs::rename(&path, &renamed).await {
            Ok(()) => renamed,
            Err(e) => {
                log::warn!("Could not rename cached upload: {}", e);
                path
            }
        }
    }

    /// Delete an uploaded file once its job (and any retries) are over.
    async fn discard_source(&self, source: &Source) {
        if let Source::File { path, size } = source {
            let _ = self.download_manager.delete(path).await;
            self.upload_manager.release_bytes(*size);
        }
    }

    fn handle_cancel_job(&self, conn: u64, id: String, job_id: String, out: &Outbound) {
        let mut jobs = self.jobs.lock().unwrap();
        let reply = match jobs.get_mut(&job_id) {
            Some(entry) if entry.conn == conn => match entry.job.status {
                JobStatus::Pending | JobStatus::Downloading => {
                    entry.cancel.store(true, Ordering::SeqCst);
                    entry.job.set_status(JobStatus::Cancelled);
                    AgentMessage::JobStatus {
                        id,
                        job: entry.job.clone(),
                    }
                }
                JobStatus::Printing => AgentMessage::error(
                    id,
                    error_codes::NOT_CANCELLABLE,
                    "Job is already printing",
                ),
                _ => AgentMessage::error(
                    id,
                    error_codes::NOT_CANCELLABLE,
                    "Job has already finished",
                ),
            },
            _ => AgentMessage::error(id, error_codes::JOB_NOT_FOUND, "Job not found"),
        };
        let _ = out.send(reply);
    }

    // ------------------------------------------------------------------
    // Batches
    // ------------------------------------------------------------------

    async fn handle_print_batch(
        self: Arc<Self>,
        conn: u64,
        id: String,
        request: BatchRequest,
        out: &Outbound,
    ) {
        let batch_id = request.id.clone();
        let total = request.jobs.len();
        let fail = |code: &'static str, message: String| {
            let _ = out.send(AgentMessage::error(id.clone(), code, &message));
        };

        if batch_id.is_empty()
            || batch_id.len() > 128
            || batch_id.chars().any(|c| c.is_control())
        {
            return fail(error_codes::INVALID_REQUEST, "Invalid batch ID".into());
        }
        if total == 0 {
            return fail(error_codes::INVALID_REQUEST, "Batch has no jobs".into());
        }
        if total > MAX_BATCH_SIZE {
            return fail(
                error_codes::INVALID_REQUEST,
                format!("Batch has {} jobs; the limit is {}", total, MAX_BATCH_SIZE),
            );
        }
        // Validate everything first, so a bad entry rejects the batch before
        // anything is printed or any upload is consumed.
        for (index, job) in request.jobs.iter().enumerate() {
            if let Err((code, message)) = self.validate(job, false) {
                return fail(code, format!("jobs[{}]: {}", index, message));
            }
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let key = (conn, batch_id.clone());
        {
            let mut batches = self.batches.lock().unwrap();
            if batches.contains_key(&key) {
                drop(batches);
                return fail(
                    error_codes::INVALID_REQUEST,
                    format!("Batch ID already in use: {}", batch_id),
                );
            }
            let conn_batches = batches.keys().filter(|(c, _)| *c == conn).count();
            if conn_batches >= MAX_ACTIVE_BATCHES_PER_CONN {
                drop(batches);
                return fail(
                    error_codes::INVALID_REQUEST,
                    "Too many active batches on this connection".into(),
                );
            }
            if batches.len() >= MAX_ACTIVE_BATCHES_GLOBAL {
                drop(batches);
                return fail(
                    error_codes::INVALID_REQUEST,
                    "Too many active batches; try again later".into(),
                );
            }
            batches.insert(key.clone(), BatchEntry { cancel: cancel.clone() });
        }

        // Take ownership of every source now. From here on the batch no
        // longer depends on the connection: its uploads survive a disconnect.
        let mut prepared: Vec<Prepared> = Vec::with_capacity(total);
        for (index, job) in request.jobs.into_iter().enumerate() {
            match self.prepare(conn, job, false).await {
                Ok(p) => prepared.push(p),
                Err((code, message)) => {
                    for p in &prepared {
                        self.discard_source(&p.source).await;
                    }
                    self.batches.lock().unwrap().remove(&key);
                    return fail(code, format!("jobs[{}]: {}", index, message));
                }
            }
        }

        let _ = out.send(AgentMessage::BatchAccepted {
            id: id.clone(),
            batch_id: batch_id.clone(),
            total,
        });

        let plan = BatchPlan {
            on_error: request.on_error,
            attempts: match request.on_error {
                BatchErrorMode::Retry => 1 + request.max_retries.min(MAX_RETRIES),
                _ => 1,
            },
            retry_delay: Duration::from_millis(request.retry_delay.min(MAX_RETRY_DELAY_MS)),
        };

        let out = out.clone();
        tokio::spawn(async move {
            let result = self
                .run_batch(conn, &id, &batch_id, prepared, plan, &cancel, &out)
                .await;
            self.batches.lock().unwrap().remove(&key);
            log::info!(
                "Batch {:?} finished: {} completed, {} failed, {} cancelled of {}",
                result.batch_id,
                result.completed,
                result.failed,
                result.cancelled,
                result.total
            );
            let _ = out.send(AgentMessage::BatchCompleted { id, result });
        });
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_batch(
        &self,
        conn: u64,
        request_id: &str,
        batch_id: &str,
        entries: Vec<Prepared>,
        plan: BatchPlan,
        cancel: &Arc<AtomicBool>,
        out: &Outbound,
    ) -> BatchResult {
        let total = entries.len();
        let mut completed = 0usize;
        let mut failed = 0usize;
        let mut jobs: Vec<PrintJob> = Vec::with_capacity(total);
        let mut stopped = false;

        for prepared in entries {
            let requested_printer = prepared.printer.clone().unwrap_or_default();
            let options = prepared.options.clone();
            let content_type = prepared.content_type;

            if stopped || cancel.load(Ordering::SeqCst) {
                self.discard_source(&prepared.source).await;
                let mut job = PrintJob::new(&requested_printer, content_type, options);
                job.set_status(JobStatus::Cancelled);
                jobs.push(job);
                continue;
            }

            let job = self
                .run_batch_job(conn, prepared, cancel, &plan)
                .await
                .unwrap_or_else(|(_, message)| {
                    let mut job = PrintJob::new(&requested_printer, content_type, options);
                    job.set_error(message);
                    job
                });

            match job.status {
                JobStatus::Completed => completed += 1,
                JobStatus::Failed => {
                    failed += 1;
                    stopped = plan.on_error == BatchErrorMode::Stop;
                }
                _ => {}
            }

            let _ = out.send(AgentMessage::BatchProgress {
                id: request_id.to_string(),
                progress: BatchProgress {
                    batch_id: batch_id.to_string(),
                    completed,
                    failed,
                    total,
                    current_job: Some(job.clone()),
                },
            });
            jobs.push(job);
        }

        let cancelled = jobs
            .iter()
            .filter(|j| j.status == JobStatus::Cancelled)
            .count();
        BatchResult {
            batch_id: batch_id.to_string(),
            completed,
            failed,
            cancelled,
            total,
            jobs,
        }
    }

    /// Run one batch entry, retrying a failed print up to `plan.attempts` times.
    async fn run_batch_job(
        &self,
        conn: u64,
        prepared: Prepared,
        batch_cancel: &Arc<AtomicBool>,
        plan: &BatchPlan,
    ) -> Result<PrintJob, Rejection> {
        let attempts = plan.attempts;
        let retry_delay = plan.retry_delay;
        let printer = match self.resolve_printer(prepared.printer.as_deref()).await {
            Ok(p) => p,
            Err(e) => {
                self.discard_source(&prepared.source).await;
                return Err(e);
            }
        };

        let mut job = PrintJob::new(&printer, prepared.content_type, prepared.options.clone());
        let job_id = job.id.clone();
        let job_cancel = self.insert_job(job.clone(), conn);

        for attempt in 1..=attempts {
            if attempt > 1 {
                tokio::time::sleep(retry_delay).await;
                // Back to pending: a failed job is final for update_job.
                if let Some(entry) = self.jobs.lock().unwrap().get_mut(&job_id) {
                    if entry.job.status == JobStatus::Failed {
                        entry.job.error = None;
                        entry.job.set_status(JobStatus::Pending);
                    }
                }
            }
            if batch_cancel.load(Ordering::SeqCst) {
                job_cancel.store(true, Ordering::SeqCst);
            }
            job = self.run_job(&job_id, &prepared, &job_cancel, None).await;
            if job.status != JobStatus::Failed {
                break;
            }
            if attempt < attempts {
                log::warn!(
                    "Job {} failed (attempt {} of {}), retrying",
                    job_id,
                    attempt,
                    attempts
                );
            }
        }

        self.mark_job_done(&job_id);
        self.discard_source(&prepared.source).await;
        Ok(job)
    }

    fn handle_cancel_batch(&self, conn: u64, id: String, batch_id: String, out: &Outbound) {
        let batches = self.batches.lock().unwrap();
        let _ = out.send(match batches.get(&(conn, batch_id)) {
            Some(entry) => {
                // The document being printed right now finishes; everything
                // after it is reported as cancelled in batchCompleted.
                entry.cancel.store(true, Ordering::SeqCst);
                AgentMessage::Ok { id }
            }
            None => AgentMessage::error(
                id,
                error_codes::BATCH_NOT_FOUND,
                "Batch not found or already finished",
            ),
        });
    }
}
