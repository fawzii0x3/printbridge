/**
 * PrintBridge SDK
 *
 * Silent, batch and raw printing for web applications, through the
 * PrintBridge agent running on the user's machine.
 *
 * @example
 * ```typescript
 * import { PrintBridge } from '@fawzii0x3/printbridge';
 *
 * const bridge = new PrintBridge();
 * await bridge.connect();
 *
 * const job = await bridge.print({
 *   url: 'https://example.com/document.pdf',
 *   printer: 'HP LaserJet',
 * });
 * await job.wait();
 * ```
 */

export { PrintBridge, PrintJobHandle, PrintBatchHandle } from './client';
export { PrintBridgeError } from './errors';
export type { ClientErrorCode } from './errors';

export type {
  PrintBridgeOptions,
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
  PrintBridgeEvents,
  PrintJobEvents,
  PrintBatchEvents,
  PrintBridgeEvent,
  PrintJobEvent,
  PrintBatchEvent,
  WebSocketLike,
  WebSocketConstructor,
} from './types';
