/**
 * Spoolr SDK
 *
 * Silent, batch and raw printing for web applications, through the
 * Spoolr agent running on the user's machine.
 *
 * @example
 * ```typescript
 * import { Spoolr } from '@fawzii0x3/spoolr';
 *
 * const spoolr = new Spoolr();
 * await spoolr.connect();
 *
 * const job = await spoolr.print({
 *   url: 'https://example.com/document.pdf',
 *   printer: 'HP LaserJet',
 * });
 * await job.wait();
 * ```
 */

export { Spoolr, PrintJobHandle, PrintBatchHandle } from './client';
export { SpoolrError } from './errors';
export type { ClientErrorCode } from './errors';

export type {
  SpoolrOptions,
  PrintRequest,
  PrintCallOptions,
  RawPrintRequest,
  PrintOptions,
  DocumentContentType,
  RawContentType,
  UploadProgress,
  BatchOptions,
  BatchProgress,
  BatchResult,
  PrintJob,
  JobStatus,
  PrinterInfo,
  PrinterStatus,
  PrinterCapabilities,
  AgentStatus,
  SpoolrEvents,
  PrintJobEvents,
  PrintBatchEvents,
  SpoolrEvent,
  PrintJobEvent,
  PrintBatchEvent,
  WebSocketLike,
  WebSocketConstructor,
} from './types';
