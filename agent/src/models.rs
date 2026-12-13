use serde::{Deserialize, Serialize};
use uuid::Uuid;
use jiff::Timestamp;

/// Print job status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    Pending,
    Downloading,
    Printing,
    Completed,
    Failed,
    Cancelled,
}

/// Document content type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentType {
    #[serde(rename = "application/pdf")]
    Pdf,
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/gif")]
    Gif,
    #[serde(rename = "image/bmp")]
    Bmp,
    #[serde(rename = "image/tiff")]
    Tiff,
    #[serde(rename = "application/x-escpos")]
    EscPos,
    #[serde(rename = "application/x-zpl")]
    Zpl,
    #[serde(rename = "application/x-epl")]
    Epl,
    #[serde(rename = "application/octet-stream")]
    Raw,
}

impl ContentType {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_lowercase().as_str() {
            "pdf" => Some(Self::Pdf),
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "gif" => Some(Self::Gif),
            "bmp" => Some(Self::Bmp),
            "tif" | "tiff" => Some(Self::Tiff),
            "zpl" => Some(Self::Zpl),
            "epl" => Some(Self::Epl),
            "escpos" => Some(Self::EscPos),
            _ => None,
        }
    }

    /// Parse a MIME type. Parameters (`; charset=...`) are ignored.
    pub fn from_mime(mime: &str) -> Option<Self> {
        let essence = mime.split(';').next().unwrap_or("").trim().to_lowercase();
        match essence.as_str() {
            "application/pdf" => Some(Self::Pdf),
            "image/png" => Some(Self::Png),
            "image/jpeg" => Some(Self::Jpeg),
            "image/gif" => Some(Self::Gif),
            "image/bmp" => Some(Self::Bmp),
            "image/tiff" => Some(Self::Tiff),
            "application/x-escpos" => Some(Self::EscPos),
            "application/x-zpl" => Some(Self::Zpl),
            "application/x-epl" => Some(Self::Epl),
            "application/octet-stream" => Some(Self::Raw),
            _ => None,
        }
    }

    /// Identify a renderable document from its leading bytes.
    pub fn from_magic(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"%PDF-") {
            Some(Self::Pdf)
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.starts_with(b"BM") && bytes.len() >= 14 {
            Some(Self::Bmp)
        } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
            Some(Self::Tiff)
        } else {
            None
        }
    }

    /// Canonical file extension. Cached files are always stored under this
    /// extension so the print engine can dispatch on it.
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
            Self::EscPos => "escpos",
            Self::Zpl => "zpl",
            Self::Epl => "epl",
            Self::Raw => "bin",
        }
    }

    pub fn mime(&self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Bmp => "image/bmp",
            Self::Tiff => "image/tiff",
            Self::EscPos => "application/x-escpos",
            Self::Zpl => "application/x-zpl",
            Self::Epl => "application/x-epl",
            Self::Raw => "application/octet-stream",
        }
    }

    pub fn is_raw(&self) -> bool {
        matches!(self, Self::EscPos | Self::Zpl | Self::Epl | Self::Raw)
    }

    pub fn is_image(&self) -> bool {
        matches!(self, Self::Png | Self::Jpeg | Self::Gif | Self::Bmp | Self::Tiff)
    }
}

/// Scaling mode for printing
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ScalingMode {
    Fit,
    #[default]
    Shrink,
    None,
}

/// Color mode for printing
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    #[default]
    Color,
    Monochrome,
    Grayscale,
}

/// Duplex mode
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DuplexMode {
    #[default]
    None,
    Long,
    Short,
}

/// Page orientation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Orientation {
    Portrait,
    Landscape,
}

/// Highest number of copies a single job may request.
pub const MAX_COPIES: u32 = 999;

/// Print options
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintOptions {
    #[serde(default)]
    pub scaling: ScalingMode,
    #[serde(default)]
    pub color_mode: ColorMode,
    #[serde(default = "default_copies")]
    pub copies: u32,
    #[serde(default)]
    pub paper_size: Option<String>,
    #[serde(default)]
    pub orientation: Option<Orientation>,
    #[serde(default)]
    pub duplex: DuplexMode,
}

impl PrintOptions {
    /// Reject values that are out of range or that could be smuggled into a
    /// print command line.
    pub fn validate(&self) -> Result<(), String> {
        if self.copies == 0 || self.copies > MAX_COPIES {
            return Err(format!("copies must be between 1 and {}", MAX_COPIES));
        }
        if let Some(paper) = &self.paper_size {
            let ok = !paper.is_empty()
                && paper.len() <= 32
                && paper
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
            if !ok {
                return Err("paperSize may only contain letters, digits, '-', '_' and '.'".into());
            }
        }
        Ok(())
    }
}

fn default_copies() -> u32 {
    1
}

impl Default for PrintOptions {
    fn default() -> Self {
        Self {
            scaling: ScalingMode::default(),
            color_mode: ColorMode::default(),
            copies: 1,
            paper_size: None,
            orientation: None,
            duplex: DuplexMode::default(),
        }
    }
}

/// Print job request from client
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintRequest {
    /// Accepted for backwards compatibility and ignored: job IDs are always
    /// generated by the agent so a client cannot overwrite another job.
    #[serde(default, skip_serializing)]
    pub id: Option<String>,
    /// Document source 1: an http(s) URL the agent downloads.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: Option<std::collections::HashMap<String, String>>,
    /// Document source 2: inline base64 payload (raw printing only).
    #[serde(default)]
    pub data: Option<String>,
    /// Document source 3: a finished chunked upload on this connection.
    #[serde(default)]
    pub upload_id: Option<String>,
    #[serde(default)]
    pub printer: Option<String>,
    #[serde(default)]
    pub content_type: Option<ContentType>,
    #[serde(default)]
    pub options: PrintOptions,
}

/// Print job
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintJob {
    pub id: String,
    pub status: JobStatus,
    pub printer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<ContentType>,
    pub options: PrintOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl PrintJob {
    pub fn new(printer: &str, content_type: Option<ContentType>, options: PrintOptions) -> Self {
        let now = Timestamp::now();
        Self {
            id: Uuid::new_v4().to_string(),
            status: JobStatus::Pending,
            printer: printer.to_string(),
            content_type,
            options,
            error: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn set_status(&mut self, status: JobStatus) {
        self.status = status;
        self.updated_at = Timestamp::now();
    }

    pub fn set_error(&mut self, mut error: String) {
        const MAX_ERROR_BYTES: usize = 1024;
        if error.len() > MAX_ERROR_BYTES {
            let mut end = MAX_ERROR_BYTES;
            while !error.is_char_boundary(end) {
                end -= 1;
            }
            error.truncate(end);
            error.push('…');
        }
        self.error = Some(error);
        self.status = JobStatus::Failed;
        self.updated_at = Timestamp::now();
    }
}

impl JobStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// Printer information
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterInfo {
    pub name: String,
    pub status: PrinterStatus,
    pub is_default: bool,
    pub capabilities: PrinterCapabilities,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrinterStatus {
    Ready,
    Offline,
    Error,
    Busy,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PrinterCapabilities {
    pub color: bool,
    pub duplex: bool,
    pub paper_sizes: Vec<String>,
}

/// Agent status
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    pub version: String,
    pub platform: String,
    pub printer_count: usize,
    pub queue_length: usize,
    pub uptime: u64,
}

/// Batch print request
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchRequest {
    pub id: String,
    pub jobs: Vec<PrintRequest>,
    #[serde(default)]
    pub on_error: BatchErrorMode,
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    #[serde(default = "default_retry_delay")]
    pub retry_delay: u64,
}

fn default_max_retries() -> u32 {
    3
}

fn default_retry_delay() -> u64 {
    1000
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BatchErrorMode {
    #[default]
    Stop,
    Continue,
    Retry,
}

/// Batch progress update
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchProgress {
    pub batch_id: String,
    pub completed: usize,
    pub failed: usize,
    pub total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_job: Option<PrintJob>,
}

/// Batch result
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchResult {
    pub batch_id: String,
    pub completed: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub total: usize,
    pub jobs: Vec<PrintJob>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_rfc3339_utc_on_the_wire() {
        let job = PrintJob::new("P", None, PrintOptions::default());
        let json = serde_json::to_value(&job).unwrap();
        for key in ["createdAt", "updatedAt"] {
            let text = json[key].as_str().unwrap();
            assert!(text.ends_with('Z') && text.contains('T'), "{}: {}", key, text);
            assert_eq!(text.parse::<Timestamp>().unwrap(), job.created_at);
        }
    }

    #[test]
    fn mime_parsing_ignores_parameters_and_case() {
        assert_eq!(ContentType::from_mime("Application/PDF; charset=binary"), Some(ContentType::Pdf));
        assert_eq!(ContentType::from_mime("text/html"), None);
    }

    #[test]
    fn magic_bytes_identify_documents() {
        assert_eq!(ContentType::from_magic(b"%PDF-1.7\n"), Some(ContentType::Pdf));
        assert_eq!(ContentType::from_magic(b"\x89PNG\r\n\x1a\n...."), Some(ContentType::Png));
        assert_eq!(ContentType::from_magic(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(ContentType::Jpeg));
        assert_eq!(ContentType::from_magic(b"<html>"), None);
    }

    #[test]
    fn extension_round_trips_through_from_extension() {
        for ct in [
            ContentType::Pdf, ContentType::Png, ContentType::Jpeg, ContentType::Gif,
            ContentType::Bmp, ContentType::Tiff, ContentType::EscPos, ContentType::Zpl,
            ContentType::Epl,
        ] {
            assert_eq!(ContentType::from_extension(ct.extension()), Some(ct));
        }
    }

    #[test]
    fn content_type_serializes_as_mime() {
        assert_eq!(serde_json::to_string(&ContentType::Zpl).unwrap(), "\"application/x-zpl\"");
    }

    #[test]
    fn options_validation() {
        let mut o = PrintOptions::default();
        assert!(o.validate().is_ok());
        o.copies = 0;
        assert!(o.validate().is_err());
        o.copies = MAX_COPIES + 1;
        assert!(o.validate().is_err());
        o.copies = 2;
        o.paper_size = Some("A4,duplex".into());
        assert!(o.validate().is_err());
        o.paper_size = Some("A4".into());
        assert!(o.validate().is_ok());
    }

    #[test]
    fn request_ignores_client_supplied_id_and_bad_orientation_is_rejected() {
        let r: PrintRequest =
            serde_json::from_str(r#"{"id":"x","url":"https://e.com/a.pdf","options":{"orientation":"landscape"}}"#).unwrap();
        assert_eq!(r.options.orientation, Some(Orientation::Landscape));
        assert_eq!(r.options.copies, 1);
        assert!(serde_json::from_str::<PrintRequest>(r#"{"options":{"orientation":"sideways"}}"#).is_err());
    }
}
