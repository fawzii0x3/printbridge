import type { WebSocketLike } from '../src/types';

/**
 * Scriptable WebSocket stand-in. Each test gets its own class from
 * `fakeSocketClass()` so instances never leak between tests.
 */
export class FakeSocket implements WebSocketLike {
  readyState = 0;
  onopen: ((event: unknown) => void) | null = null;
  onclose: ((event: unknown) => void) | null = null;
  onerror: ((event: unknown) => void) | null = null;
  onmessage: ((event: unknown) => void) | null = null;
  sent: Array<Record<string, any>> = [];
  /** A peer that never answers close(): no close event is delivered. */
  silentClose = false;
  /** Called for every message the client sends. */
  onSend: ((message: Record<string, any>, socket: FakeSocket) => void) | null = null;

  constructor(readonly url: string) {}

  send(data: string): void {
    const message = JSON.parse(data);
    this.sent.push(message);
    this.onSend?.(message, this);
  }

  close(): void {
    if (this.silentClose) {
      this.readyState = 2;
      return;
    }
    this.drop('closed by client');
  }

  // --- test controls -------------------------------------------------

  open(): void {
    this.readyState = 1;
    this.onopen?.({});
  }

  /** The connection attempt fails. */
  refuse(): void {
    this.readyState = 3;
    this.onerror?.({});
    this.onclose?.({ reason: '' });
  }

  /** The connection goes away. */
  drop(reason = 'gone'): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.({ reason });
  }

  receive(message: object): void {
    this.onmessage?.({ data: JSON.stringify(message) });
  }

  lastSent(type?: string): Record<string, any> {
    const matches = type ? this.sent.filter(m => m.type === type) : this.sent;
    const message = matches[matches.length - 1];
    if (!message) throw new Error(`nothing sent${type ? ` of type ${type}` : ''}`);
    return message;
  }
}

export function fakeSocketClass() {
  const sockets: FakeSocket[] = [];
  class Socket extends FakeSocket {
    constructor(url: string) {
      super(url);
      sockets.push(this);
    }
  }
  return {
    Socket,
    sockets,
    get last(): FakeSocket {
      return sockets[sockets.length - 1];
    },
  };
}

export const job = (overrides: Record<string, unknown> = {}) => ({
  id: 'job-1',
  status: 'pending',
  printer: 'Test Printer',
  options: {},
  createdAt: '2026-01-01T00:00:00Z',
  updatedAt: '2026-01-01T00:00:00Z',
  ...overrides,
});

/** Let queued promise callbacks run. */
export const flush = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
};
