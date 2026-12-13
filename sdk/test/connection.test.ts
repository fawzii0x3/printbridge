import { afterEach, beforeEach, describe, expect, it, vi } from 'bun:test';
import { Connection } from '../src/connection';
import { PrintBridgeError } from '../src/errors';
import { fakeSocketClass, flush } from './fake-socket';

describe('Connection', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('connects to 127.0.0.1:9718 by default and encodes the auth token', async () => {
    const fake = fakeSocketClass();
    const plain = new Connection({ WebSocket: fake.Socket });
    const connecting = plain.connect();
    expect(fake.last.url).toBe('ws://127.0.0.1:9718');
    fake.last.open();
    await connecting;
    expect(plain.isConnected()).toBe(true);

    const withToken = new Connection({ WebSocket: fake.Socket, host: 'example.test', port: 1234, authToken: 'a b&c' });
    void withToken.connect().catch(() => undefined);
    expect(fake.last.url).toBe('wss://example.test:1234/?token=a%20b%26c');
    expect(withToken.url).not.toContain('token');

    const explicitInsecure = new Connection({ WebSocket: fake.Socket, host: 'example.test', port: 1234, secure: false });
    expect(explicitInsecure.url).toBe('ws://example.test:1234');

    const explicitSecureLocal = new Connection({ WebSocket: fake.Socket, host: '127.0.0.1', port: 9718, secure: true });
    expect(explicitSecureLocal.url).toBe('wss://127.0.0.1:9718');

    const ipv6Loopback = new Connection({ WebSocket: fake.Socket, host: '::1', port: 9718 });
    expect(ipv6Loopback.url).toBe('ws://[::1]:9718');
  });

  it('shares one attempt between concurrent connect() calls', async () => {
    const fake = fakeSocketClass();
    const connection = new Connection({ WebSocket: fake.Socket });
    const a = connection.connect();
    const b = connection.connect();
    expect(fake.sockets).toHaveLength(1);
    fake.last.open();
    await Promise.all([a, b]);
    await connection.connect();
    expect(fake.sockets).toHaveLength(1);
  });

  it('rejects a failed first connect and does not start reconnecting', async () => {
    const fake = fakeSocketClass();
    const connection = new Connection({ WebSocket: fake.Socket });
    const events: string[] = [];
    connection.on('disconnected', () => events.push('disconnected'));
    connection.on('reconnecting', () => events.push('reconnecting'));

    const connecting = connection.connect();
    fake.last.refuse();
    await expect(connecting).rejects.toMatchObject({ code: 'CONNECT_FAILED' });
    await expect(connecting).rejects.toBeInstanceOf(PrintBridgeError);

    vi.advanceTimersByTime(60000);
    expect(events).toEqual([]);
    expect(fake.sockets).toHaveLength(1);
  });

  it('times out a connection that never opens', async () => {
    const fake = fakeSocketClass();
    const connection = new Connection({ WebSocket: fake.Socket, connectTimeout: 500 });
    const connecting = connection.connect();
    vi.advanceTimersByTime(500);
    await expect(connecting).rejects.toMatchObject({ code: 'CONNECT_TIMEOUT' });
  });

  it('reports a missing WebSocket implementation', async () => {
    const original = (globalThis as any).WebSocket;
    (globalThis as any).WebSocket = undefined;
    try {
      await expect(new Connection().connect()).rejects.toMatchObject({ code: 'CONNECT_FAILED' });
    } finally {
      (globalThis as any).WebSocket = original;
    }
  });

  it('reconnects after an established connection drops, until it succeeds', async () => {
    const fake = fakeSocketClass();
    const connection = new Connection({ WebSocket: fake.Socket, reconnectInterval: 1000 });
    const attempts: number[] = [];
    const reasons: string[] = [];
    let connected = 0;
    connection.on('reconnecting', n => attempts.push(n));
    connection.on('disconnected', r => reasons.push(r));
    connection.on('connected', () => connected++);

    const connecting = connection.connect();
    fake.last.open();
    await connecting;

    fake.last.drop('agent restarted');
    expect(reasons).toEqual(['agent restarted']);
    expect(attempts).toEqual([1]);

    vi.advanceTimersByTime(1000);
    expect(fake.sockets).toHaveLength(2);
    fake.last.refuse();
    vi.advanceTimersByTime(0);
    await flush();
    expect(attempts).toEqual([1, 2]);
    expect(reasons).toHaveLength(1);

    vi.advanceTimersByTime(1000);
    expect(fake.sockets).toHaveLength(3);
    fake.last.open();
    expect(connected).toBe(2);
    expect(connection.isConnected()).toBe(true);

    // The attempt counter starts over after a successful reconnect.
    fake.last.drop();
    expect(attempts).toEqual([1, 2, 1]);
  });

  it('gives up after maxReconnectAttempts and reports it', async () => {
    const fake = fakeSocketClass();
    const connection = new Connection({ WebSocket: fake.Socket, reconnectInterval: 10, maxReconnectAttempts: 2 });
    const errors: PrintBridgeError[] = [];
    connection.on('error', e => errors.push(e as PrintBridgeError));

    const connecting = connection.connect();
    fake.last.open();
    await connecting;
    fake.last.drop();

    for (let i = 0; i < 2; i++) {
      vi.advanceTimersByTime(10);
      fake.last.refuse();
      vi.advanceTimersByTime(0);
    await flush();
    }
    expect(errors.map(e => e.code)).toEqual(['RECONNECT_FAILED']);
    vi.advanceTimersByTime(1000);
    expect(fake.sockets).toHaveLength(3);
  });

  it('does not reconnect after disconnect() or when reconnect is off', async () => {
    const fake = fakeSocketClass();
    const connection = new Connection({ WebSocket: fake.Socket, reconnectInterval: 10 });
    let disconnected = 0;
    connection.on('disconnected', () => disconnected++);
    let connecting = connection.connect();
    fake.last.open();
    await connecting;

    connection.disconnect();
    expect(disconnected).toBe(1);
    expect(connection.isConnected()).toBe(false);
    vi.advanceTimersByTime(1000);
    expect(fake.sockets).toHaveLength(1);

    const noRetry = new Connection({ WebSocket: fake.Socket, reconnect: false });
    connecting = noRetry.connect();
    fake.last.open();
    await connecting;
    fake.last.drop();
    vi.advanceTimersByTime(60000);
    expect(fake.sockets).toHaveLength(2);
  });

  it('ignores late events from a socket that was replaced', async () => {
    const fake = fakeSocketClass();
    const connection = new Connection({ WebSocket: fake.Socket, reconnectInterval: 10 });
    let connecting = connection.connect();
    const first = fake.last;
    first.open();
    await connecting;

    connection.disconnect();
    connecting = connection.connect();
    fake.last.open();
    await connecting;

    // Handlers were detached when the first socket closed.
    expect(first.onclose).toBeNull();
    expect(connection.isConnected()).toBe(true);
  });

  it('does not wait for the peer to finish closing', async () => {
    const fake = fakeSocketClass();

    // disconnect(): reported at once even if no close event ever arrives.
    const connection = new Connection({ WebSocket: fake.Socket });
    const reasons: string[] = [];
    connection.on('disconnected', r => reasons.push(r));
    const connecting = connection.connect();
    fake.last.silentClose = true;
    fake.last.open();
    await connecting;
    connection.disconnect();
    expect(reasons).toEqual(['Client disconnected']);
    expect(connection.isConnected()).toBe(false);
    connection.disconnect();
    expect(reasons).toHaveLength(1);

    // Connect timeout: rejects even if the abandoned socket stays silent.
    const slow = new Connection({ WebSocket: fake.Socket, connectTimeout: 300 });
    const attempt = slow.connect();
    fake.last.silentClose = true;
    vi.advanceTimersByTime(300);
    await expect(attempt).rejects.toMatchObject({ code: 'CONNECT_TIMEOUT' });
  });

  it('throws NOT_CONNECTED when sending while offline and drops malformed frames', async () => {
    const fake = fakeSocketClass();
    const connection = new Connection({ WebSocket: fake.Socket });
    expect(() => connection.send({ type: 'ping', id: '1' })).toThrowError(/Not connected/);

    const messages: unknown[] = [];
    connection.on('message', m => messages.push(m));
    const connecting = connection.connect();
    fake.last.open();
    await connecting;
    fake.last.onmessage?.({ data: 'not json' });
    fake.last.onmessage?.({ data: '"a string"' });
    fake.last.receive({ type: 'pong', id: '1' });
    expect(messages).toEqual([{ type: 'pong', id: '1' }]);
  });
});
