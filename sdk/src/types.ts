/**
 * PrintBridge SDK Types
 */

// ============================================================================
// Configuration
// ============================================================================

/** The subset of the WebSocket API the SDK relies on. */
export interface WebSocketLike {
  readonly readyState: number;
  onopen: ((event: any) => void) | null;
  onclose: ((event: any) => void) | null;
  onerror: ((event: any) => void) | null;
  onmessage: ((event: any) => void) | null;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

export type WebSocketConstructor = new (url: string) => WebSocketLike;

export interface PrintBridgeOptions {
  /**
   * Host to connect to (default: '127.0.0.1'). The agent listens on IPv4
   * loopback only, and 'localhost' can resolve to IPv6 first.
   */
  host?: string;
  /** Port to connect to (default: 9718) */
  port?: number;
  /**
   * Use `wss://` instead of `ws://`. Defaults to `false` for loopback hosts
   * (`127.0.0.1`, `::1`, `localhost`) and `true` for all other hosts so auth
   * tokens and documents are not sent over plaintext networks by accident.
   */
  secure?: boolean;
  /** Auto-reconnect on disconnect (default: true) */
  reconnect?: boolean;
  /** Reconnect interval in ms (default: 3000) */
  reconnectInterval?: number;
  /** Max reconnect attempts (default: 10, 0 for infinite) */
  maxReconnectAttempts?: number;
  /** Optional auth token */
  authToken?: string;
  /** How long to wait for the agent to answer a request, in ms (default: 30000) */
  requestTimeout?: number;
  /** How long to wait for the connection to open, in ms (default: 10000) */
  connectTimeout?: number;
  /**
   * WebSocket implementation. Defaults to the global one (browsers,
   * Node.js 22+). Pass the `ws` package's class on older Node.js versions.
   */
  WebSocket?: WebSocketConstructor;
}

// ============================================================================
// Print Requests
// ============================================================================

export interface PrintRequest {
  /** URL the agent downloads the document from. Provide `url` or `blob`. */
  url?: string;
  /** Headers to send with URL request (e.g., Authorization) */
  headers?: Record<string, string>;
  /** Blob or File to print (for client-side files). Uploaded in chunks. */
  blob?: Blob;
  /** Target printer name (default: system default) */
  printer?: string;
  /**
   * Document type. Only needed when the agent cannot tell from the
   * response's Content-Type, the file name or the file's first bytes.
   */
  contentType?: DocumentContentType;
  /** Print options */
  options?: PrintOptions;
}

export type DocumentContentType =
  | 'application/pdf'
  | 'image/png'
  | 'image/jpeg'
  | 'image/gif'
  | 'image/bmp'
  | 'image/tiff';

export type RawContentType =
  | 'application/x-escpos'
  | 'application/x-zpl'
  | 'application/x-epl'
  | 'application/octet-stream';

export interface PrintCallOptions {
  /** Called as a blob is uploaded to the agent. */
  onUploadProgress?: (progress: UploadProgress) => void;
}

export interface UploadProgress {
  /** Bytes the agent has received */
  received: number;
  /** Total bytes */
  total: number;
}

export interface PrintOptions {
  /** Scaling mode */
  scaling?: 'fit' | 'shrink' | 'none';
  /** Color mode */
  colorMode?: 'color' | 'monochrome' | 'grayscale';
  /** Number of copies (1-999) */
  copies?: number;
  /** Paper size (e.g., 'letter', 'a4') */
  paperSize?: string;
  /** Orientation */
  orientation?: 'portrait' | 'landscape';
  /** Duplex mode */
  duplex?: 'none' | 'long' | 'short';
}

export interface RawPrintRequest {
  /** Raw data to send. Provide `data` or `url`. */
  data?: Uint8Array | string;
  /**
   * How string `data` becomes bytes (default: 'binary').
   * - 'binary': one byte per character; every character must be <= U+00FF.
   * - 'utf8': UTF-8, for example ZPL with `^CI28`.
   */
  encoding?: 'binary' | 'utf8';
  /** URL to fetch raw data from */
  url?: string;
  /** Headers for URL request */
  headers?: Record<string, string>;
  /** Target printer name (required) */
  printer: string;
  /** Content type */
  contentType: RawContentType;
}

// ============================================================================
// Batch Printing
// ============================================================================

export interface BatchOptions {
  /** Error handling mode */
  onError?: 'stop' | 'continue' | 'retry';
  /** Max retries per job for 'retry' mode (default: 3, 0 disables retrying) */
  maxRetries?: number;
  /** Retry delay in ms (default: 1000) */
  retryDelay?: number;
  /** Progress callback */
  onProgress?: (progress: BatchProgress) => void;
}

export interface BatchProgress {
  /** Batch ID */
  batchId: string;
  /** Number of completed jobs */
  completed: number;
  /** Number of failed jobs */
  failed: number;
  /** Total number of jobs */
  total: number;
  /** The job that just finished */
  currentJob?: PrintJob;
}

export interface BatchResult {
  /** Batch ID */
  batchId: string;
  /** Number of completed jobs */
  completed: number;
  /** Number of failed jobs */
  failed: number;
  /** Number of cancelled jobs */
  cancelled: number;
  /** Total number of jobs */
  total: number;
  /** All jobs with their final status */
  jobs: PrintJob[];
}

// ============================================================================
// Jobs
// ============================================================================

export type JobStatus = 'pending' | 'downloading' | 'printing' | 'completed' | 'failed' | 'cancelled';

export interface PrintJob {
  /** Unique job ID */
  id: string;
  /** Current status */
  status: JobStatus;
  /** Target printer */
  printer: string;
  /** Content type, once known */
  contentType?: string;
  /** Print options */
  options: PrintOptions;
  /** Error message if failed */
  error?: string;
  /** Creation timestamp */
  createdAt: string;
  /** Last update timestamp */
  updatedAt: string;
}

// ============================================================================
// Printers
// ============================================================================

export type PrinterStatus = 'ready' | 'offline' | 'error' | 'busy';

export interface PrinterInfo {
  /** Printer name */
  name: string;
  /** Current status */
  status: PrinterStatus;
  /** Whether this is the default printer */
  isDefault: boolean;
  /** Printer capabilities */
  capabilities: PrinterCapabilities;
}

export interface PrinterCapabilities {
  /** Supports color printing */
  color: boolean;
  /** Supports duplex printing */
  duplex: boolean;
  /** Supported paper sizes */
  paperSizes: string[];
}

// ============================================================================
// Agent Status
// ============================================================================

export interface AgentStatus {
  /** Agent version */
  version: string;
  /** Platform (windows, macos, linux) */
  platform: string;
  /** Number of available printers */
  printerCount: number;
  /** Number of jobs in queue */
  queueLength: number;
  /** Uptime in milliseconds */
  uptime: number;
}

// ============================================================================
// Events
// ============================================================================

export interface PrintBridgeEvents {
  connected: () => void;
  disconnected: (reason: string) => void;
  reconnecting: (attempt: number) => void;
  error: (error: Error) => void;
}

export interface PrintJobEvents {
  /** Every status change, including the final one */
  status: (status: JobStatus) => void;
  completed: () => void;
  failed: (error: Error) => void;
  cancelled: () => void;
}

export interface PrintBatchEvents {
  progress: (progress: BatchProgress) => void;
  completed: (result: BatchResult) => void;
}

export type PrintBridgeEvent = keyof PrintBridgeEvents;
export type PrintJobEvent = keyof PrintJobEvents;
export type PrintBatchEvent = keyof PrintBatchEvents;

// ============================================================================
// Protocol Messages (Internal)
// ============================================================================

export interface ClientMessage {
  type: string;
  id: string;
  [key: string]: unknown;
}

export interface AgentMessage {
  type: string;
  id?: string;
  [key: string]: unknown;
}
