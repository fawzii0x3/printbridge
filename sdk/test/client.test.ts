import { afterEach, beforeEach, describe, expect, it, vi } from 'bun:test';
import { PrintBridge, PrintBridgeError } from '../src/index';
import { bytesToBase64, stringToBytes } from '../src/encoding';
import { FakeSocket, fakeSocketClass, flush, job } from './fake-socket';

async function connected(options: Record<string, unknown> = {}) {
  const fake = fakeSocketClass();
  const bridge = new PrintBridge({ WebSocket: fake.Socket, ...options });
  const connecting = bridge.connect();
  fake.last.open();
  await connecting;
  const socket = fake.last;
  socket.receive({ type: 'welcome', version: '2.0.0', protocol: 2 });
  return { bridge, socket, fake };
}

/** Answer every request of `type` with what `reply` returns. */
function respond(socket: FakeSocket, type: string, reply: (message: Record<string, any>) => object) {
  const previous = socket.onSend;
  socket.onSend = (message, s) => {
    previous?.(message, s);
    if (message.type === type) s.receive({ id: message.id, ...reply(message) });
  };
}

describe('PrintBridge', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('exposes the agent version and flags agents that cannot push events', async () => {
    const { bridge } = await connected();
    expect(bridge.agentVersion).toBe('2.0.0');

    const fake = fakeSocketClass();
    const old = new PrintBridge({ WebSocket: fake.Socket });
    const errors: PrintBridgeError[] = [];
    old.on('error', e => errors.push(e as PrintBridgeError));
    const connecting = old.connect();
    fake.last.open();
    await connecting;
    fake.last.receive({ type: 'welcome', version: '1.0.0' });
    expect(errors.map(e => e.code)).toEqual(['UNSUPPORTED_AGENT']);
  });

  it('getStatus and getPrinters resolve with the reply payload', async () => {
    const { bridge, socket } = await connected();
    respond(socket, 'getStatus', () => ({ type: 'status', status: { version: '2.0.0', printerCount: 2 } }));
    respond(socket, 'getPrinters', () => ({ type: 'printers', printers: [{ name: 'A' }] }));
    await expect(bridge.getStatus()).resolves.toMatchObject({ printerCount: 2 });
    await expect(bridge.getPrinters()).resolves.toMatchObject([{ name: 'A' }]);
  });

  it('uses a unique id for every request', async () => {
    const { bridge, socket } = await connected();
    respond(socket, 'getStatus', () => ({ type: 'status', status: {} }));
    await Promise.all(Array.from({ length: 50 }, () => bridge.getStatus()));
    expect(new Set(socket.sent.map(m => m.id)).size).toBe(50);
  });

  it('rejects with the agent error code', async () => {
    const { bridge, socket } = await connected();
    respond(socket, 'print', () => ({ type: 'error', code: 'PRINTER_NOT_FOUND', message: 'Printer not found: X' }));
    const failure = bridge.print({ url: 'https://example.com/a.pdf', printer: 'X' });
    await expect(failure).rejects.toBeInstanceOf(PrintBridgeError);
    await expect(failure).rejects.toMatchObject({ code: 'PRINTER_NOT_FOUND', message: 'Printer not found: X' });
  });

  it('emits errors that belong to no request', async () => {
    const { bridge, socket } = await connected();
    const errors: PrintBridgeError[] = [];
    bridge.on('error', e => errors.push(e as PrintBridgeError));
    socket.receive({ type: 'error', id: 'unknown', code: 'INVALID_REQUEST', message: 'bad' });
    expect(errors.map(e => e.code)).toEqual(['INVALID_REQUEST']);
  });

  it('times out a request the agent never answers', async () => {
    const { bridge } = await connected({ requestTimeout: 1000 });
    const request = bridge.getPrinters();
    vi.advanceTimersByTime(1000);
    await expect(request).rejects.toMatchObject({ code: 'TIMEOUT' });
  });

  it('rejects requests made while disconnected', async () => {
    const fake = fakeSocketClass();
    const bridge = new PrintBridge({ WebSocket: fake.Socket });
    await expect(bridge.getPrinters()).rejects.toMatchObject({ code: 'NOT_CONNECTED' });
  });

  describe('print', () => {
    it('sends the request and follows the job through to completion', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'print', () => ({ type: 'jobAccepted', job: job() }));

      const handle = await bridge.print({
        url: 'https://example.com/a.pdf',
        headers: { Authorization: 'Bearer t' },
        printer: 'Test Printer',
        options: { copies: 2, duplex: 'long' },
      });
      const sent = socket.lastSent('print');
      expect(sent.request).toEqual({
        url: 'https://example.com/a.pdf',
        headers: { Authorization: 'Bearer t' },
        printer: 'Test Printer',
        options: { copies: 2, duplex: 'long' },
      });
      expect(handle.id).toBe('job-1');
      expect(handle.status).toBe('pending');

      const statuses: string[] = [];
      let completed = 0;
      handle.on('status', s => statuses.push(s));
      handle.on('completed', () => completed++);
      const finished = handle.wait();

      socket.receive({ type: 'jobStatus', id: sent.id, job: job({ status: 'downloading' }) });
      socket.receive({ type: 'jobStatus', id: sent.id, job: job({ status: 'printing' }) });
      socket.receive({ type: 'jobCompleted', id: sent.id, job: job({ status: 'completed' }) });

      await expect(finished).resolves.toMatchObject({ status: 'completed' });
      expect(statuses).toEqual(['downloading', 'printing', 'completed']);
      expect(completed).toBe(1);
      expect(handle.done).toBe(true);
      await expect(handle.wait()).resolves.toMatchObject({ id: 'job-1' });

      // Nothing after the final state reaches the handle.
      socket.receive({ type: 'jobStatus', id: sent.id, job: job({ status: 'printing' }) });
      expect(handle.status).toBe('completed');
    });

    it('does not miss events that arrive right behind the acceptance', async () => {
      const { bridge, socket } = await connected();
      socket.onSend = (message, s) => {
        s.receive({ type: 'jobAccepted', id: message.id, job: job() });
        s.receive({ type: 'jobCompleted', id: message.id, job: job({ status: 'completed' }) });
      };
      const handle = await bridge.print({ url: 'https://example.com/a.pdf' });
      expect(handle.status).toBe('completed');
      await expect(handle.wait()).resolves.toMatchObject({ status: 'completed' });
    });

    it('hands events that came before anyone listened to the first listener', async () => {
      const { bridge, socket } = await connected();
      socket.onSend = (message, s) => {
        s.receive({ type: 'jobAccepted', id: message.id, job: job() });
        s.receive({ type: 'jobStatus', id: message.id, job: job({ status: 'downloading' }) });
        s.receive({ type: 'jobStatus', id: message.id, job: job({ status: 'printing' }) });
      };
      const handle = await bridge.print({ url: 'https://example.com/a.pdf' });

      const statuses: string[] = [];
      handle.on('status', s => statuses.push(s));
      expect(statuses).toEqual(['downloading', 'printing']);

      // Later listeners only see what happens from then on.
      const late: string[] = [];
      handle.on('status', s => late.push(s));
      socket.receive({ type: 'jobCompleted', id: 'x', job: job({ status: 'completed' }) });
      expect(statuses).toEqual(['downloading', 'printing', 'completed']);
      expect(late).toEqual(['completed']);

      // A completion listener added after the fact still hears about it, once.
      let completed = 0;
      handle.once('completed', () => completed++);
      handle.on('completed', () => completed++);
      expect(completed).toBe(1);
    });

    it('reports a failed job through the event and wait()', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'print', () => ({ type: 'jobAccepted', job: job() }));
      const handle = await bridge.print({ url: 'https://example.com/a.pdf' });
      const failures: Error[] = [];
      handle.on('failed', e => failures.push(e));
      const finished = handle.wait();

      socket.receive({ type: 'jobFailed', id: 'x', job: job({ status: 'failed' }), error: 'Out of paper' });
      await expect(finished).rejects.toMatchObject({ code: 'JOB_FAILED', message: 'Out of paper' });
      expect(failures).toHaveLength(1);
      expect(handle.job.error).toBe('Out of paper');
    });

    it('a failure nobody waits for is not an unhandled rejection', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'print', () => ({ type: 'jobAccepted', job: job() }));
      const unhandled = vi.fn();
      process.on('unhandledRejection', unhandled);
      try {
        const handle = await bridge.print({ url: 'https://example.com/a.pdf' });
        socket.receive({ type: 'jobFailed', id: 'x', job: job({ status: 'failed' }), error: 'boom' });
        await flush();
        vi.useRealTimers();
        await new Promise(resolve => setTimeout(resolve, 20));
        expect(unhandled).not.toHaveBeenCalled();
        await expect(handle.wait()).rejects.toMatchObject({ code: 'JOB_FAILED' });
      } finally {
        process.off('unhandledRejection', unhandled);
      }
    });

    it('cancels through the handle and resolves on the agent reply', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'print', () => ({ type: 'jobAccepted', job: job() }));
      respond(socket, 'cancelJob', m => ({ type: 'jobStatus', job: job({ id: m.jobId, status: 'cancelled' }) }));

      const handle = await bridge.print({ url: 'https://example.com/a.pdf' });
      let cancelled = 0;
      handle.on('cancelled', () => cancelled++);
      const finished = handle.wait();

      await handle.cancel();
      expect(socket.lastSent('cancelJob').jobId).toBe('job-1');
      expect(handle.status).toBe('cancelled');
      expect(cancelled).toBe(1);
      await expect(finished).rejects.toMatchObject({ code: 'JOB_CANCELLED' });
    });

    it('validates arguments before sending anything', async () => {
      const { bridge, socket } = await connected();
      await expect(bridge.print({})).rejects.toMatchObject({ code: 'INVALID_ARGUMENT' });
      await expect(bridge.print({ url: 'https://e.com/a.pdf', blob: new Blob(['x']) })).rejects.toMatchObject({
        code: 'INVALID_ARGUMENT',
      });
      await expect(bridge.print({ url: 'https://e.com/a.pdf', options: { copies: 0 } })).rejects.toMatchObject({
        code: 'INVALID_ARGUMENT',
      });
      await expect(bridge.print({ blob: new Blob([]) })).rejects.toMatchObject({ code: 'INVALID_ARGUMENT' });
      expect(socket.sent).toHaveLength(0);
    });

    it('uploads a blob in ordered chunks, then prints it', async () => {
      const { bridge, socket } = await connected();
      const size = 64 * 1024 * 2 + 10;
      const bytes = new Uint8Array(size).map((_, i) => i % 251);
      let received = 0;
      respond(socket, 'uploadStart', m => ({ type: 'uploadProgress', uploadId: m.uploadId, received: 0, total: size }));
      respond(socket, 'uploadChunk', m => {
        received += atob(m.data).length;
        return { type: 'uploadProgress', uploadId: m.uploadId, received, total: size };
      });
      respond(socket, 'print', () => ({ type: 'jobAccepted', job: job() }));

      const progress: number[] = [];
      const blob = new File([bytes], 'invoice.pdf', { type: 'application/pdf' });
      const handle = await bridge.print(
        { blob, printer: 'P' },
        { onUploadProgress: p => progress.push(p.received) }
      );

      const start = socket.lastSent('uploadStart');
      expect(start).toMatchObject({ filename: 'invoice.pdf', totalSize: size, contentType: 'application/pdf' });
      expect(start.uploadId).toMatch(/^[A-Za-z0-9_-]{1,64}$/);

      const chunks = socket.sent.filter(m => m.type === 'uploadChunk');
      expect(chunks.map(c => c.chunkIndex)).toEqual([0, 1, 2]);
      const reassembled = chunks.map(c => atob(c.data)).join('');
      expect(reassembled.length).toBe(size);
      expect(reassembled.charCodeAt(70000)).toBe(70000 % 251);
      expect(progress).toEqual([65536, 131072, size]);

      expect(socket.lastSent('print').request).toEqual({ uploadId: start.uploadId, printer: 'P' });
      expect(handle.id).toBe('job-1');
    });

    it('stops uploading when the agent rejects a chunk', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'uploadStart', () => ({ type: 'uploadProgress', received: 0, total: 3 }));
      respond(socket, 'uploadChunk', () => ({ type: 'error', code: 'UPLOAD_FAILED', message: 'too big' }));
      await expect(bridge.print({ blob: new Blob(['abc']) })).rejects.toMatchObject({ code: 'UPLOAD_FAILED' });
      expect(socket.sent.some(m => m.type === 'print')).toBe(false);
    });
  });

  describe('printRaw', () => {
    it('encodes strings and bytes as base64', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'printRaw', () => ({ type: 'jobAccepted', job: job() }));

      await bridge.printRaw({ data: '^XA^XZ', printer: 'Zebra', contentType: 'application/x-zpl' });
      expect(socket.lastSent('printRaw').request).toEqual({
        data: btoa('^XA^XZ'),
        printer: 'Zebra',
        contentType: 'application/x-zpl',
      });

      await bridge.printRaw({ data: new Uint8Array([0x1b, 0x40, 0xff]), printer: 'Epson', contentType: 'application/x-escpos' });
      expect(atob(socket.lastSent('printRaw').request.data)).toBe('\x1b\x40\xff');

      await bridge.printRaw({ data: 'Grüße €', encoding: 'utf8', printer: 'Zebra', contentType: 'application/x-zpl' });
      const utf8 = Uint8Array.from(atob(socket.lastSent('printRaw').request.data), c => c.charCodeAt(0));
      expect(new TextDecoder().decode(utf8)).toBe('Grüße €');
    });

    it('rejects text that does not fit one byte per character, with a hint', async () => {
      const { bridge } = await connected();
      await expect(
        bridge.printRaw({ data: 'Total: 5 €', printer: 'Epson', contentType: 'application/x-escpos' })
      ).rejects.toThrow(/utf8/);
    });

    it('requires a printer and exactly one source', async () => {
      const { bridge } = await connected();
      const base = { printer: 'P', contentType: 'application/x-zpl' as const };
      await expect(bridge.printRaw({ ...base })).rejects.toMatchObject({ code: 'INVALID_ARGUMENT' });
      await expect(bridge.printRaw({ ...base, data: 'x', url: 'https://e.com/l.zpl' })).rejects.toMatchObject({
        code: 'INVALID_ARGUMENT',
      });
      await expect(bridge.printRaw({ ...base, data: '' })).rejects.toMatchObject({ code: 'INVALID_ARGUMENT' });
      await expect(bridge.printRaw({ ...base, printer: '', data: 'x' })).rejects.toMatchObject({
        code: 'INVALID_ARGUMENT',
      });
    });

    it('handles payloads far larger than the argument limit of fromCharCode', () => {
      const big = new Uint8Array(1_000_000).fill(65);
      const encoded = bytesToBase64(big);
      expect(atob(encoded).length).toBe(1_000_000);
      expect(Array.from(stringToBytes('A\xff', 'binary'))).toEqual([65, 255]);
    });
  });

  describe('printBatch', () => {
    const docs = [{ url: 'https://example.com/1.pdf' }, { url: 'https://example.com/2.pdf', printer: 'B' }];

    it('waits for acceptance, reports progress and resolves wait() with the result', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'printBatch', m => ({ type: 'batchAccepted', batchId: m.request.id, total: 2 }));

      const seen: number[] = [];
      const handle = await bridge.printBatch(docs, { onError: 'continue', onProgress: p => seen.push(p.completed) });
      const sent = socket.lastSent('printBatch');
      expect(sent.request).toMatchObject({ onError: 'continue', maxRetries: 3, retryDelay: 1000 });
      expect(sent.request.jobs).toEqual([
        { url: 'https://example.com/1.pdf' },
        { url: 'https://example.com/2.pdf', printer: 'B' },
      ]);
      expect(handle.id).toBe(sent.request.id);
      expect(handle.total).toBe(2);

      const finished = handle.wait();
      socket.receive({ type: 'batchProgress', id: sent.id, progress: { batchId: handle.id, completed: 1, failed: 0, total: 2 } });
      expect(handle.progress.completed).toBe(1);
      const result = { batchId: handle.id, completed: 1, failed: 1, cancelled: 0, total: 2, jobs: [] };
      socket.receive({ type: 'batchCompleted', id: sent.id, result });

      await expect(finished).resolves.toEqual(result);
      expect(seen).toEqual([1]);
      expect(handle.done).toBe(true);
      await expect(handle.wait()).resolves.toEqual(result);
    });

    it('keeps maxRetries: 0 and retryDelay: 0 instead of replacing them with defaults', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'printBatch', m => ({ type: 'batchAccepted', batchId: m.request.id, total: 2 }));
      await bridge.printBatch(docs, { onError: 'retry', maxRetries: 0, retryDelay: 0 });
      expect(socket.lastSent('printBatch').request).toMatchObject({ maxRetries: 0, retryDelay: 0 });
    });

    it('gives every batch its own id, even within the same millisecond', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'printBatch', m => ({ type: 'batchAccepted', batchId: m.request.id, total: 2 }));
      const [a, b] = await Promise.all([bridge.printBatch(docs), bridge.printBatch(docs)]);
      expect(a.id).not.toBe(b.id);
    });

    it('rejects when the agent refuses the batch', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'printBatch', () => ({ type: 'error', code: 'INVALID_REQUEST', message: 'jobs[1]: bad' }));
      await expect(bridge.printBatch(docs)).rejects.toMatchObject({ code: 'INVALID_REQUEST' });
      await expect(bridge.printBatch([])).rejects.toMatchObject({ code: 'INVALID_ARGUMENT' });
    });

    it('uploads blobs and references them from the batch', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'uploadStart', () => ({ type: 'uploadProgress', received: 0, total: 3 }));
      respond(socket, 'uploadChunk', () => ({ type: 'uploadProgress', received: 3, total: 3 }));
      respond(socket, 'printBatch', m => ({ type: 'batchAccepted', batchId: m.request.id, total: 2 }));

      await bridge.printBatch([{ blob: new Blob(['abc']) }, { url: 'https://example.com/2.pdf' }]);
      const jobs = socket.lastSent('printBatch').request.jobs;
      expect(jobs[0].uploadId).toBe(socket.lastSent('uploadStart').uploadId);
      expect(jobs[0].blob).toBeUndefined();
      expect(jobs[1].url).toBe('https://example.com/2.pdf');
    });

    it('cancels through the handle', async () => {
      const { bridge, socket } = await connected();
      respond(socket, 'printBatch', m => ({ type: 'batchAccepted', batchId: m.request.id, total: 2 }));
      respond(socket, 'cancelBatch', () => ({ type: 'ok' }));
      const handle = await bridge.printBatch(docs);
      await handle.cancel();
      expect(socket.lastSent('cancelBatch').batchId).toBe(handle.id);
    });
  });

  describe('when the connection drops', () => {
    it('rejects pending requests, job waits and batch waits instead of hanging', async () => {
      const { bridge, socket } = await connected({ reconnect: false });
      respond(socket, 'print', () => ({ type: 'jobAccepted', job: job() }));
      respond(socket, 'printBatch', m => ({ type: 'batchAccepted', batchId: m.request.id, total: 1 }));

      const jobHandle = await bridge.print({ url: 'https://example.com/a.pdf' });
      const batchHandle = await bridge.printBatch([{ url: 'https://example.com/a.pdf' }]);
      const pending = bridge.getPrinters().catch(e => e);
      const jobWait = jobHandle.wait().catch(e => e);
      const batchWait = batchHandle.wait().catch(e => e);
      const reasons: string[] = [];
      bridge.on('disconnected', r => reasons.push(r));

      socket.drop('agent quit');
      const [pendingErr, jobErr, batchErr] = await Promise.all([pending, jobWait, batchWait]);
      expect(pendingErr).toMatchObject({ code: 'DISCONNECTED' });
      expect(jobErr).toMatchObject({ code: 'DISCONNECTED' });
      expect(batchErr).toMatchObject({ code: 'DISCONNECTED' });

      expect(reasons).toEqual(['agent quit']);
      expect(bridge.isConnected()).toBe(false);
      expect(bridge.agentVersion).toBeNull();
      await expect(bridge.getPrinters()).rejects.toMatchObject({ code: 'NOT_CONNECTED' });
    });

    it('works again after reconnecting', async () => {
      const { bridge, socket, fake } = await connected({ reconnectInterval: 100 });
      socket.drop();
      vi.advanceTimersByTime(100);
      fake.last.open();
      expect(bridge.isConnected()).toBe(true);
      respond(fake.last, 'getPrinters', () => ({ type: 'printers', printers: [] }));
      await expect(bridge.getPrinters()).resolves.toEqual([]);
    });
  });

  it('a throwing listener does not break other listeners or the client', async () => {
    const { bridge, socket } = await connected();
    respond(socket, 'print', () => ({ type: 'jobAccepted', job: job() }));
    const handle = await bridge.print({ url: 'https://example.com/a.pdf' });
    const logged = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    let reached = false;
    handle.on('completed', () => {
      throw new Error('listener bug');
    });
    handle.on('completed', () => {
      reached = true;
    });
    socket.receive({ type: 'jobCompleted', id: 'x', job: job({ status: 'completed' }) });
    expect(reached).toBe(true);
    expect(logged).toHaveBeenCalled();
    logged.mockRestore();
  });
});
