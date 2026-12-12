/**
 * Error codes raised by the SDK itself. Requests the agent rejects carry the
 * agent's code instead (`INVALID_REQUEST`, `PRINTER_NOT_FOUND`,
 * `UPLOAD_FAILED`, `JOB_NOT_FOUND`, `BATCH_NOT_FOUND`, `NOT_CANCELLABLE`,
 * `INTERNAL_ERROR`, ...).
 */
export type ClientErrorCode =
  | 'NOT_CONNECTED'
  | 'CONNECT_FAILED'
  | 'CONNECT_TIMEOUT'
  | 'CONNECTION_ERROR'
  | 'DISCONNECTED'
  | 'TIMEOUT'
  | 'INVALID_ARGUMENT'
  | 'JOB_FAILED'
  | 'JOB_CANCELLED'
  | 'RECONNECT_FAILED'
  | 'UNSUPPORTED_AGENT';

/** Every error the SDK throws or emits. */
export class PrintBridgeError extends Error {
  /** Machine-readable reason: a {@link ClientErrorCode} or an agent error code. */
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = 'PrintBridgeError';
    this.code = code;
    Object.setPrototypeOf(this, new.target.prototype);
  }
}
