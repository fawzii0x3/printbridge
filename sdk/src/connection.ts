import { Emitter } from './emitter';
import { PrintBridgeError } from './errors';
import type {
  AgentMessage,
  ClientMessage,
  PrintBridgeOptions,
  WebSocketConstructor,
  WebSocketLike,
} from './types';

const OPEN = 1;

interface ConnectionEvents {
  connected: () => void;
  disconnected: (reason: string) => void;
  reconnecting: (attempt: number) => void;
  error: (error: Error) => void;
  message: (message: AgentMessage) => void;
}

type ResolvedOptions = Required<Omit<PrintBridgeOptions, 'WebSocket'>> & {
  WebSocket?: WebSocketConstructor;
};

function isLoopbackHost(host: string): boolean {
  const normalized = host.trim().toLowerCase().replace(/^\[|\]$/g, '');
  return (
    normalized === '127.0.0.1' ||
    normalized === '::1' ||
    normalized === 'localhost' ||
    normalized.startsWith('127.')
  );
}

/**
 * WebSocket connection manager.
 *
 * Reconnection only starts after a connection that was once established is
 * lost. A first `connect()` that fails simply rejects.
 */
export class Connection extends Emitter<ConnectionEvents> {
  readonly options: ResolvedOptions;
  private ws: WebSocketLike | null = null;
  private connecting: Promise<void> | null = null;
  private reconnectAttempts = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectCycle = false;
  private closedByUser = false;
  /** Ends the current socket's life exactly once, however it ends. */
  private finishSocket: ((reason?: string) => void) | null = null;

  constructor(options: PrintBridgeOptions = {}) {
    super();
    const host = options.host ?? '127.0.0.1';
    this.options = {
      host,
      port: options.port ?? 9718,
      secure: options.secure ?? !isLoopbackHost(host),
      reconnect: options.reconnect ?? true,
      reconnectInterval: options.reconnectInterval ?? 3000,
      maxReconnectAttempts: options.maxReconnectAttempts ?? 10,
      authToken: options.authToken ?? '',
      requestTimeout: options.requestTimeout ?? 30000,
      connectTimeout: options.connectTimeout ?? 10000,
      WebSocket: options.WebSocket,
    };
  }

  /** The agent's address, without the auth token. */
  get url(): string {
    const scheme = this.options.secure ? 'wss' : 'ws';
    const host = this.options.host.includes(':') && !this.options.host.startsWith('[')
      ? `[${this.options.host}]`
      : this.options.host;
    return `${scheme}://${host}:${this.options.port}`;
  }

  /** Connect to the agent. Concurrent calls share one attempt. */
  connect(): Promise<void> {
    if (this.isConnected()) {
      return Promise.resolve();
    }
    this.closedByUser = false;
    if (this.reconnectTimer) {
      // An explicit connect() during the back-off wait tries right away.
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (!this.connecting) {
      const attempt = this.open();
      const done = () => {
        if (this.connecting === attempt) this.connecting = null;
      };
      this.connecting = attempt;
      attempt.then(done, done);
    }
    return this.connecting;
  }

  /** Close the connection and stop reconnecting. */
  disconnect(): void {
    this.closedByUser = true;
    this.reconnectCycle = false;
    this.reconnectAttempts = 0;
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    const ws = this.ws;
    const finish = this.finishSocket;
    try {
      ws?.close(1000, 'Client disconnected');
    } catch {
      // Closing a socket that is already going away is not an error here.
    }
    // Do not depend on the peer completing the close handshake.
    finish?.('Client disconnected');
  }

  isConnected(): boolean {
    return this.ws?.readyState === OPEN;
  }

  /** Send a message. Throws when not connected. */
  send(message: ClientMessage): void {
    if (!this.ws || this.ws.readyState !== OPEN) {
      throw new PrintBridgeError('NOT_CONNECTED', 'Not connected to the PrintBridge agent');
    }
    this.ws.send(JSON.stringify(message));
  }

  private open(): Promise<void> {
    return new Promise<void>((resolve, reject) => {
      const WS: WebSocketConstructor | undefined =
        this.options.WebSocket ??
        (globalThis as { WebSocket?: WebSocketConstructor }).WebSocket;
      if (!WS) {
        reject(
          new PrintBridgeError(
            'CONNECT_FAILED',
            'No WebSocket implementation found. Pass one with the WebSocket option.'
          )
        );
        return;
      }

      let target = this.url;
      if (this.options.authToken) {
        target += `/?token=${encodeURIComponent(this.options.authToken)}`;
      }

      let ws: WebSocketLike;
      try {
        ws = new WS(target);
      } catch (e) {
        reject(
          new PrintBridgeError(
            'CONNECT_FAILED',
            `Could not open a connection to ${this.url}: ${(e as Error).message}`
          )
        );
        this.afterFailedAttempt();
        return;
      }
      this.ws = ws;

      // Everything below is tied to this socket, so a late event from an old
      // socket can never disturb a newer connection.
      let opened = false;
      let finished = false;
      let failure: PrintBridgeError | null = null;

      const finish = (reason?: string) => {
        if (finished) return;
        finished = true;
        clearTimeout(timer);
        ws.onopen = ws.onclose = ws.onerror = ws.onmessage = null;
        if (this.ws === ws) {
          this.ws = null;
          this.finishSocket = null;
        }

        if (!opened) {
          reject(
            failure ??
              new PrintBridgeError(
                'CONNECT_FAILED',
                `Could not connect to the PrintBridge agent at ${this.url}. ` +
                  "Check that it is running and that this page's origin is in its allowedOrigins."
              )
          );
          this.afterFailedAttempt();
          return;
        }

        this.emit('disconnected', reason || 'Connection closed');
        if (!this.closedByUser && this.options.reconnect) {
          this.reconnectCycle = true;
          this.scheduleReconnect();
        }
      };
      this.finishSocket = finish;

      const timer = setTimeout(() => {
        if (opened) return;
        failure = new PrintBridgeError(
          'CONNECT_TIMEOUT',
          `Timed out connecting to the PrintBridge agent at ${this.url}`
        );
        try {
          ws.close();
        } catch {
          // The attempt is abandoned either way.
        }
        // Some runtimes never fire "close" for a socket abandoned while it
        // was still connecting.
        finish();
      }, this.options.connectTimeout);

      ws.onopen = () => {
        opened = true;
        clearTimeout(timer);
        this.reconnectAttempts = 0;
        this.reconnectCycle = false;
        resolve();
        this.emit('connected');
      };

      ws.onmessage = (event: { data: unknown }) => {
        let message: AgentMessage;
        try {
          message = JSON.parse(String(event.data)) as AgentMessage;
        } catch {
          return;
        }
        if (message && typeof message.type === 'string') {
          this.emit('message', message);
        }
      };

      ws.onerror = () => {
        // A close event normally follows; errors on an established
        // connection are still worth surfacing.
        if (opened) {
          this.emit('error', new PrintBridgeError('CONNECTION_ERROR', 'WebSocket error'));
        }
      };

      ws.onclose = (event: { reason?: string }) => finish(event?.reason);
    });
  }

  private afterFailedAttempt(): void {
    if (this.reconnectCycle && !this.closedByUser) {
      this.scheduleReconnect();
    }
  }

  private scheduleReconnect(): void {
    if (this.reconnectTimer) {
      return;
    }
    const max = this.options.maxReconnectAttempts;
    if (max > 0 && this.reconnectAttempts >= max) {
      this.reconnectCycle = false;
      this.reconnectAttempts = 0;
      this.emit(
        'error',
        new PrintBridgeError(
          'RECONNECT_FAILED',
          `Gave up reconnecting to the PrintBridge agent after ${max} attempts`
        )
      );
      return;
    }

    this.reconnectAttempts++;
    this.emit('reconnecting', this.reconnectAttempts);

    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      // A failed attempt schedules the next one from the close handler.
      this.connect().catch(() => undefined);
    }, this.options.reconnectInterval);
  }
}
