import { Connection } from './connection';
import { Emitter } from './emitter';
import { bytesToBase64, stringToBytes } from './encoding';
import { PrintBridgeError } from './errors';
import type {
  AgentMessage,
  AgentStatus,
  BatchOptions,
  BatchProgress,
  BatchResult,
  JobStatus,
  PrintBatchEvents,
  PrintBridgeEvents,
  PrintBridgeOptions,
  PrintCallOptions,
  PrinterInfo,
  PrintJob,
  PrintJobEvents,
  PrintRequest,
  RawPrintRequest,
} from './types';

/** Protocol revision in which the agent started pushing job and batch events. */
const MIN_PROTOCOL = 2;
const UPLOAD_CHUNK_SIZE = 64 * 1024;

let idCounter = 0;
function uniqueId(prefix: string): string {
  const random = Math.random().toString(36).slice(2, 8);
  return `${prefix}_${Date.now().toString(36)}_${(++idCounter).toString(36)}_${random}`;
}

const TERMINAL: readonly JobStatus[] = ['completed', 'failed', 'cancelled'];

/** A settle-once result that hands out promises on demand. */
class Outcome<T> {
  private state: { ok: true; value: T } | { ok: false; error: Error } | null = null;
  private waiters: Array<{ resolve: (value: T) => void; reject: (error: Error) => void }> = [];

  get settled(): boolean {
    return this.state !== null;
  }

  resolve(value: T): void {
    if (this.state) return;
    this.state = { ok: true, value };
    this.waiters.splice(0).forEach(w => w.resolve(value));
  }

  reject(error: Error): void {
    if (this.state) return;
    this.state = { ok: false, error };
    this.waiters.splice(0).forEach(w => w.reject(error));
  }

  /** A promise is only created when asked for, so an unobserved failure
   *  never becomes an unhandled rejection. */
  promise(): Promise<T> {
    if (this.state) {
      return this.state.ok ? Promise.resolve(this.state.value) : Promise.reject(this.state.error);
    }
    return new Promise<T>((resolve, reject) => this.waiters.push({ resolve, reject }));
  }
}

/**
 * Print job handle for tracking individual jobs
 */
export class PrintJobHandle extends Emitter<PrintJobEvents> {
  private _job: PrintJob;
  private outcome = new Outcome<PrintJob>();
  private canceller: (jobId: string) => Promise<void>;

  /** @internal */
  constructor(job: PrintJob, canceller: (jobId: string) => Promise<void>) {
    super(true);
    this._job = job;
    this.canceller = canceller;
  }

  get id(): string {
    return this._job.id;
  }

  get status(): JobStatus {
    return this._job.status;
  }

  /** Latest job state reported by the agent. */
  get job(): PrintJob {
    return this._job;
  }

  /** True once the job is completed, failed or cancelled. */
  get done(): boolean {
    return TERMINAL.includes(this._job.status);
  }

  /**
   * Resolves with the job once it has printed. Rejects with a
   * {@link PrintBridgeError} (`JOB_FAILED`, `JOB_CANCELLED` or
   * `DISCONNECTED`) otherwise.
   */
  wait(): Promise<PrintJob> {
    return this.outcome.promise();
  }

  /** Cancel the job. Only possible before it starts printing. */
  cancel(): Promise<void> {
    return this.canceller(this.id);
  }

  /** @internal */
  _update(job: PrintJob): void {
    if (this.done) return;
    this._job = job;
    this.emit('status', job.status);
    if (job.status === 'completed') {
      this.outcome.resolve(job);
      this.emit('completed');
    } else if (job.status === 'failed') {
      const error = new PrintBridgeError('JOB_FAILED', job.error || 'Print failed');
      this.outcome.reject(error);
      this.emit('failed', error);
    } else if (job.status === 'cancelled') {
      this.outcome.reject(new PrintBridgeError('JOB_CANCELLED', 'Print job was cancelled'));
      this.emit('cancelled');
    }
  }

  /** @internal The connection dropped: the final state will never arrive. */
  _lost(error: Error): void {
    this.outcome.reject(error);
  }
}

/**
 * Batch print handle for tracking batch jobs
 */
export class PrintBatchHandle extends Emitter<PrintBatchEvents> {
  private outcome = new Outcome<BatchResult>();
  private canceller: (batchId: string) => Promise<void>;
  private _progress: BatchProgress;

  readonly id: string;
  /** Number of documents in the batch. */
  readonly total: number;

  /** @internal */
  constructor(id: string, total: number, canceller: (batchId: string) => Promise<void>) {
    super(true);
    this.id = id;
    this.total = total;
    this.canceller = canceller;
    this._progress = { batchId: id, completed: 0, failed: 0, total };
  }

  /** Latest progress reported by the agent. */
  get progress(): BatchProgress {
    return this._progress;
  }

  /** True once the batch has finished (or the connection was lost). */
  get done(): boolean {
    return this.outcome.settled;
  }

  /**
   * Resolves with the result once every job has finished, including when
   * some of them failed: check `result.failed`. Rejects only if the result
   * can no longer arrive (`DISCONNECTED`).
   */
  wait(): Promise<BatchResult> {
    return this.outcome.promise();
  }

  /**
   * Cancel the batch. The document being printed right now finishes; the
   * rest are reported as cancelled in the result.
   */
  cancel(): Promise<void> {
    return this.canceller(this.id);
  }

  /** @internal */
  _onProgress(progress: BatchProgress): void {
    this._progress = progress;
    this.emit('progress', progress);
  }

  /** @internal */
  _onComplete(result: BatchResult): void {
    if (this.outcome.settled) return;
    this.outcome.resolve(result);
    this.emit('completed', result);
  }

  /** @internal */
  _lost(error: Error): void {
    this.outcome.reject(error);
  }
}

interface PendingRequest {
  resolve: (message: AgentMessage) => void;
  reject: (error: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

type WireRequest = Record<string, unknown>;

/**
 * PrintBridge client
 */
export class PrintBridge extends Emitter<PrintBridgeEvents> {
  private connection: Connection;
  private pending = new Map<string, PendingRequest>();
  private jobs = new Map<string, PrintJobHandle>();
  private batches = new Map<string, PrintBatchHandle>();
  private _agentVersion: string | null = null;

  constructor(options: PrintBridgeOptions = {}) {
    super();
    this.connection = new Connection(options);

    this.connection.on('connected', () => this.emit('connected'));
    this.connection.on('reconnecting', attempt => this.emit('reconnecting', attempt));
    this.connection.on('error', error => this.emit('error', error));
    this.connection.on('message', message => this.handleMessage(message));
    this.connection.on('disconnected', reason => {
      this._agentVersion = null;
      this.failEverything(
        new PrintBridgeError('DISCONNECTED', `Connection to the PrintBridge agent was lost: ${reason}`)
      );
      this.emit('disconnected', reason);
    });
  }

  /**
   * Connect to the PrintBridge agent
   */
  connect(): Promise<void> {
    return this.connection.connect();
  }

  /**
   * Disconnect from the agent
   */
  disconnect(): void {
    this.connection.disconnect();
  }

  /**
   * Check if connected
   */
  isConnected(): boolean {
    return this.connection.isConnected();
  }

  /** Version of the connected agent, once it has introduced itself. */
  get agentVersion(): string | null {
    return this._agentVersion;
  }

  /**
   * Get agent status
   */
  async getStatus(): Promise<AgentStatus> {
    const reply = await this.request({ type: 'getStatus' });
    return reply.status as AgentStatus;
  }

  /**
   * Get available printers
   */
  async getPrinters(): Promise<PrinterInfo[]> {
    const reply = await this.request({ type: 'getPrinters' });
    return reply.printers as PrinterInfo[];
  }

  /**
   * Print a document from a URL (downloaded by the agent) or from a Blob
   * (uploaded in chunks). Resolves once the agent has accepted the job; use
   * the returned handle to follow it.
   */
  async print(request: PrintRequest, callOptions: PrintCallOptions = {}): Promise<PrintJobHandle> {
    const wire = await this.toWireRequest(request, callOptions);
    const reply = await this.request({ type: 'print', request: wire });
    return this.jobFromReply(reply);
  }

  /**
   * Print raw data (ESC/POS, ZPL, EPL)
   */
  async printRaw(request: RawPrintRequest): Promise<PrintJobHandle> {
    const hasData = request.data !== undefined && request.data !== null;
    if (hasData === Boolean(request.url)) {
      throw new PrintBridgeError('INVALID_ARGUMENT', 'printRaw needs exactly one of data or url');
    }
    if (!request.printer) {
      throw new PrintBridgeError('INVALID_ARGUMENT', 'printRaw needs a printer');
    }

    let data: string | undefined;
    if (hasData) {
      const bytes =
        typeof request.data === 'string'
          ? stringToBytes(request.data, request.encoding ?? 'binary')
          : (request.data as Uint8Array);
      if (bytes.length === 0) {
        throw new PrintBridgeError('INVALID_ARGUMENT', 'Raw data is empty');
      }
      data = bytesToBase64(bytes);
    }

    const reply = await this.request({
      type: 'printRaw',
      request: {
        url: request.url,
        headers: request.url ? request.headers : undefined,
        data,
        printer: request.printer,
        contentType: request.contentType ?? 'application/octet-stream',
      },
    });
    return this.jobFromReply(reply);
  }

  /**
   * Print a batch of documents, one after the other. Resolves once the agent
   * has accepted the batch.
   */
  async printBatch(
    requests: PrintRequest[],
    options: BatchOptions = {}
  ): Promise<PrintBatchHandle> {
    if (!Array.isArray(requests) || requests.length === 0) {
      throw new PrintBridgeError('INVALID_ARGUMENT', 'printBatch needs at least one document');
    }

    const jobs: WireRequest[] = [];
    for (const request of requests) {
      jobs.push(await this.toWireRequest(request, {}));
    }

    const batchId = uniqueId('batch');
    const handle = new PrintBatchHandle(batchId, requests.length, id => this.cancelBatch(id));
    if (options.onProgress) {
      handle.on('progress', options.onProgress);
    }
    // Registered before sending: progress can follow the acceptance at once.
    this.batches.set(batchId, handle);

    try {
      await this.request({
        type: 'printBatch',
        request: {
          id: batchId,
          jobs,
          onError: options.onError ?? 'stop',
          maxRetries: options.maxRetries ?? 3,
          retryDelay: options.retryDelay ?? 1000,
        },
      });
    } catch (error) {
      this.batches.delete(batchId);
      throw error;
    }
    return handle;
  }

  /**
   * Cancel a print job. Only possible before it starts printing.
   */
  async cancelJob(jobId: string): Promise<void> {
    await this.request({ type: 'cancelJob', jobId });
  }

  /**
   * Cancel a batch
   */
  async cancelBatch(batchId: string): Promise<void> {
    await this.request({ type: 'cancelBatch', batchId });
  }

  // ============================================================================
  // Internal
  // ============================================================================

  /** Validate a request and turn it into its wire form, uploading a blob. */
  private async toWireRequest(request: PrintRequest, callOptions: PrintCallOptions): Promise<WireRequest> {
    if (!request || Boolean(request.url) === Boolean(request.blob)) {
      throw new PrintBridgeError('INVALID_ARGUMENT', 'A print request needs exactly one of url or blob');
    }
    const copies = request.options?.copies;
    if (copies !== undefined && (!Number.isInteger(copies) || copies < 1 || copies > 999)) {
      throw new PrintBridgeError('INVALID_ARGUMENT', 'copies must be a whole number between 1 and 999');
    }

    const common = {
      printer: request.printer,
      contentType: request.contentType,
      options: request.options,
    };
    if (request.blob) {
      const uploadId = await this.uploadBlob(request.blob, callOptions);
      return { uploadId, ...common };
    }
    return { url: request.url, headers: request.headers, ...common };
  }

  private jobFromReply(reply: AgentMessage): PrintJobHandle {
    // handleMessage created the handle while processing the acceptance, so
    // no status event can slip in between, however fast the job finishes.
    return reply.handle as PrintJobHandle;
  }

  private trackJob(job: PrintJob): PrintJobHandle {
    const handle = new PrintJobHandle(job, id => this.cancelJob(id));
    if (!handle.done) {
      this.jobs.set(job.id, handle);
    }
    return handle;
  }

  private request(message: { type: string; [key: string]: unknown }): Promise<AgentMessage> {
    return new Promise((resolve, reject) => {
      const id = uniqueId('msg');
      const timeout = this.connection.options.requestTimeout;
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(
          new PrintBridgeError(
            'TIMEOUT',
            `The PrintBridge agent did not answer "${message.type}" within ${timeout} ms`
          )
        );
      }, timeout);

      this.pending.set(id, { resolve, reject, timer });
      try {
        this.connection.send({ ...message, id });
      } catch (error) {
        clearTimeout(timer);
        this.pending.delete(id);
        reject(error);
      }
    });
  }

  private settle(id: string | undefined, message: AgentMessage, error?: Error): boolean {
    const pending = id ? this.pending.get(id) : undefined;
    if (!pending) return false;
    this.pending.delete(id as string);
    clearTimeout(pending.timer);
    if (error) pending.reject(error);
    else pending.resolve(message);
    return true;
  }

  private updateJob(job: PrintJob | undefined): void {
    if (!job) return;
    const handle = this.jobs.get(job.id);
    if (!handle) return;
    handle._update(job);
    if (handle.done) {
      this.jobs.delete(job.id);
    }
  }

  private handleMessage(message: AgentMessage): void {
    switch (message.type) {
      case 'welcome': {
        this._agentVersion = typeof message.version === 'string' ? message.version : null;
        const protocol = typeof message.protocol === 'number' ? message.protocol : 1;
        if (protocol < MIN_PROTOCOL) {
          this.emit(
            'error',
            new PrintBridgeError(
              'UNSUPPORTED_AGENT',
              `PrintBridge agent ${this._agentVersion ?? '(unknown version)'} is too old for this SDK: ` +
                'it does not report job or batch progress. Please update the agent.'
            )
          );
        }
        break;
      }

      case 'jobAccepted': {
        const handle = this.trackJob(message.job as PrintJob);
        this.settle(message.id, { ...message, handle });
        break;
      }

      case 'jobStatus':
      case 'jobCompleted':
        this.updateJob(message.job as PrintJob | undefined);
        // A jobStatus is also the reply to cancelJob.
        this.settle(message.id, message);
        break;

      case 'jobFailed': {
        const job = message.job as PrintJob | undefined;
        if (job) {
          this.updateJob({
            ...job,
            status: 'failed',
            error: (message.error as string | undefined) ?? job.error,
          });
        }
        break;
      }

      case 'batchProgress': {
        const progress = message.progress as BatchProgress | undefined;
        if (progress) this.batches.get(progress.batchId)?._onProgress(progress);
        break;
      }

      case 'batchCompleted': {
        const result = message.result as BatchResult | undefined;
        if (!result) break;
        const handle = this.batches.get(result.batchId);
        this.batches.delete(result.batchId);
        handle?._onComplete(result);
        break;
      }

      case 'error': {
        const code = typeof message.code === 'string' ? message.code : 'INTERNAL_ERROR';
        const text = typeof message.message === 'string' ? message.message : 'Unknown error';
        const error = new PrintBridgeError(code, text);
        if (!this.settle(message.id, message, error)) {
          this.emit('error', error);
        }
        break;
      }

      default:
        // status, printers, batchAccepted, uploadProgress, pong, ok, and
        // anything a newer agent adds: plain replies matched by id.
        this.settle(message.id, message);
    }
  }

  /** The connection is gone: nothing that was in flight can complete. */
  private failEverything(error: PrintBridgeError): void {
    const pending = Array.from(this.pending.values());
    this.pending.clear();
    for (const request of pending) {
      clearTimeout(request.timer);
      request.reject(error);
    }
    const jobs = Array.from(this.jobs.values());
    this.jobs.clear();
    jobs.forEach(job => job._lost(error));
    const batches = Array.from(this.batches.values());
    this.batches.clear();
    batches.forEach(batch => batch._lost(error));
  }

  private async uploadBlob(blob: Blob, callOptions: PrintCallOptions): Promise<string> {
    if (blob.size === 0) {
      throw new PrintBridgeError('INVALID_ARGUMENT', 'The blob to print is empty');
    }
    const uploadId = uniqueId('upload');
    const knownTypes = ['application/pdf', 'image/png', 'image/jpeg', 'image/gif', 'image/bmp', 'image/tiff'];

    await this.request({
      type: 'uploadStart',
      uploadId,
      filename: (blob as File).name || 'upload',
      totalSize: blob.size,
      contentType: knownTypes.includes(blob.type) ? blob.type : undefined,
    });

    let chunkIndex = 0;
    for (let start = 0; start < blob.size; start += UPLOAD_CHUNK_SIZE) {
      const chunk = blob.slice(start, start + UPLOAD_CHUNK_SIZE);
      const bytes = new Uint8Array(await chunk.arrayBuffer());
      const reply = await this.request({
        type: 'uploadChunk',
        uploadId,
        chunkIndex: chunkIndex++,
        data: bytesToBase64(bytes),
      });
      callOptions.onUploadProgress?.({
        received: typeof reply.received === 'number' ? reply.received : start + bytes.length,
        total: blob.size,
      });
    }

    return uploadId;
  }
}
