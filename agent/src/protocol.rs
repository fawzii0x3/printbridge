use serde::{Deserialize, Serialize};
use crate::models::*;

/// Client to agent messages
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ClientMessage {
    /// Request agent status
    GetStatus { id: String },

    /// Request list of printers
    GetPrinters { id: String },

    /// Submit a print job
    Print { id: String, request: PrintRequest },

    /// Submit a raw print job
    PrintRaw { id: String, request: PrintRequest },

    /// Submit a batch of print jobs
    PrintBatch { id: String, request: BatchRequest },

    /// Cancel a job
    CancelJob {
        id: String,
        #[serde(rename = "jobId")]
        job_id: String,
    },

    /// Cancel a batch
    CancelBatch {
        id: String,
        #[serde(rename = "batchId")]
        batch_id: String,
    },

    /// Chunk upload start
    UploadStart {
        id: String,
        #[serde(rename = "uploadId")]
        upload_id: String,
        filename: String,
        #[serde(rename = "totalSize")]
        total_size: u64,
        #[serde(rename = "contentType")]
        content_type: Option<ContentType>,
    },

    /// Chunk upload data
    UploadChunk {
        id: String,
        #[serde(rename = "uploadId")]
        upload_id: String,
        #[serde(rename = "chunkIndex")]
        chunk_index: u32,
        data: String, // Base64 encoded
    },

    /// Chunk upload complete
    UploadComplete {
        id: String,
        #[serde(rename = "uploadId")]
        upload_id: String,
        request: PrintRequest,
    },

    /// Ping for keepalive
    Ping { id: String },
}

/// Agent to client messages
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AgentMessage {
    /// Welcome message on connection
    Welcome {
        version: String,
        /// Wire protocol revision. 2 = jobs and batches push status events.
        protocol: u32,
    },

    /// Response to getStatus
    Status { id: String, status: AgentStatus },

    /// Response to getPrinters
    Printers { id: String, printers: Vec<PrinterInfo> },

    /// Job accepted
    JobAccepted { id: String, job: PrintJob },

    /// Job status update
    JobStatus { id: String, job: PrintJob },

    /// Job completed
    JobCompleted { id: String, job: PrintJob },

    /// Job failed
    JobFailed {
        id: String,
        job: PrintJob,
        error: String,
    },

    /// Batch accepted
    BatchAccepted {
        id: String,
        #[serde(rename = "batchId")]
        batch_id: String,
        total: usize,
    },

    /// Batch progress update
    BatchProgress { id: String, progress: BatchProgress },

    /// Batch completed
    BatchCompleted { id: String, result: BatchResult },

    /// Upload progress
    UploadProgress {
        id: String,
        #[serde(rename = "uploadId")]
        upload_id: String,
        received: u64,
        total: u64,
    },

    /// Pong response
    Pong { id: String },

    /// Generic acknowledgement for requests that have nothing to return
    Ok { id: String },

    /// Error response
    Error {
        id: String,
        code: String,
        message: String,
    },
}

impl AgentMessage {
    pub fn error(id: String, code: &str, message: &str) -> Self {
        Self::Error {
            id,
            code: code.to_string(),
            message: message.to_string(),
        }
    }
}

/// Wire protocol revision announced in the welcome message.
pub const PROTOCOL_VERSION: u32 = 2;

/// Error codes
pub mod error_codes {
    pub const INVALID_REQUEST: &str = "INVALID_REQUEST";
    pub const PRINTER_NOT_FOUND: &str = "PRINTER_NOT_FOUND";
    pub const JOB_NOT_FOUND: &str = "JOB_NOT_FOUND";
    pub const BATCH_NOT_FOUND: &str = "BATCH_NOT_FOUND";
    pub const UPLOAD_FAILED: &str = "UPLOAD_FAILED";
    pub const UNSUPPORTED_FORMAT: &str = "UNSUPPORTED_FORMAT";
    pub const NOT_CANCELLABLE: &str = "NOT_CANCELLABLE";
    pub const INTERNAL_ERROR: &str = "INTERNAL_ERROR";
}
