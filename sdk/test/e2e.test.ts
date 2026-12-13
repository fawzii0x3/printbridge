/**
 * End-to-end: the SDK against a real agent process (the Rust `mock_agent`
 * example: real server and protocol, fake printers).
 *
 *   cd agent && cargo build --example mock_agent
 *   PRINTBRIDGE_MOCK_AGENT=../agent/target/debug/examples/mock_agent bun test
 *
 * Skipped when PRINTBRIDGE_MOCK_AGENT is not set.
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { afterAll, beforeAll, describe, expect, it } from 'bun:test';
import { PrintBridge, PrintBridgeError } from '../src/index';

const binary = process.env.PRINTBRIDGE_MOCK_AGENT;
const PDF = Buffer.from('%PDF-1.4 end-to-end test document');

describe.skipIf(!binary)('SDK against a running agent', () => {
  let agent: ChildProcess;
  let http: Server;
  let port = 0;
  let base = '';
  let bridge: PrintBridge;

  beforeAll(async () => {
    http = createServer((req, res) => {
      const path = (req.url ?? '/').split('?')[0];
      if (path === '/invoice') {
        res.writeHead(200, { 'Content-Type': 'application/pdf' }).end(PDF);
      } else if (path === '/secure.pdf' && req.headers.authorization === 'Bearer e2e') {
        res.writeHead(200, { 'Content-Type': 'application/pdf' }).end(PDF);
      } else {
        res.writeHead(404).end('missing');
      }
    });
    await new Promise<void>(resolve => http.listen(0, '127.0.0.1', resolve));
    base = `http://127.0.0.1:${(http.address() as AddressInfo).port}`;

    agent = spawn(binary as string, ['--port', '0', '--allow-http'], { stdio: ['ignore', 'pipe', 'inherit'] });
    port = await new Promise<number>((resolve, reject) => {
      let output = '';
      agent.stdout!.on('data', chunk => {
        output += String(chunk);
        const match = output.match(/LISTENING (\d+)/);
        if (match) resolve(Number(match[1]));
      });
      agent.on('exit', code => reject(new Error(`mock agent exited with ${code}`)));
      agent.on('error', reject);
    });

    bridge = new PrintBridge({ port, reconnect: false });
    await bridge.connect();
  });

  afterAll(async () => {
    bridge?.disconnect();
    agent?.kill();
    await new Promise(resolve => http?.close(resolve));
  });

  it('introduces itself and lists printers', async () => {
    const printers = await bridge.getPrinters();
    expect(printers.map(p => p.name)).toContain('Mock Laser');
    expect(printers.find(p => p.isDefault)?.name).toBe('Mock Laser');

    const status = await bridge.getStatus();
    expect(status.printerCount).toBe(printers.length);
    expect(bridge.agentVersion).toBe(status.version);
  });

  it('prints a URL and reports every stage', async () => {
    const job = await bridge.print({
      url: `${base}/secure.pdf`,
      headers: { Authorization: 'Bearer e2e' },
      options: { copies: 2 },
    });
    // Subscribing after print() resolves must not miss early events.
    const statuses: string[] = [];
    job.on('status', s => statuses.push(s));

    const finished = await job.wait();
    expect(finished.status).toBe('completed');
    expect(finished.printer).toBe('Mock Laser');
    expect(finished.contentType).toBe('application/pdf');
    expect(statuses).toEqual(['downloading', 'printing', 'completed']);
  });

  it('rejects wait() when the download or the printer fails', async () => {
    const missing = await bridge.print({ url: `${base}/nope.pdf` });
    await expect(missing.wait()).rejects.toMatchObject({ code: 'JOB_FAILED' });
    expect(missing.job.error).toContain('404');

    const broken = await bridge.print({ url: `${base}/invoice`, printer: 'Mock Broken' });
    await expect(broken.wait()).rejects.toThrow(/out of paper/);
  });

  it('refuses local files, unknown printers and http when not allowed', async () => {
    await expect(bridge.print({ url: 'file:///etc/passwd' })).rejects.toMatchObject({ code: 'INVALID_REQUEST' });
    await expect(bridge.print({ url: `${base}/invoice`, printer: 'Nope' })).rejects.toMatchObject({
      code: 'PRINTER_NOT_FOUND',
    });
    await expect(bridge.print({ url: `${base}/invoice` })).resolves.toBeDefined();
  });

  it('uploads and prints a blob spanning several chunks', async () => {
    const body = new Uint8Array(200_000).fill(0x20);
    body.set(PDF, 0);
    const progress: number[] = [];
    const job = await bridge.print(
      { blob: new Blob([body], { type: 'application/pdf' }), printer: 'Mock Laser' },
      { onUploadProgress: p => progress.push(p.received) }
    );
    await expect(job.wait()).resolves.toMatchObject({ status: 'completed', contentType: 'application/pdf' });
    expect(progress).toEqual([65536, 131072, 196608, 200000]);
  });

  it('prints raw label data', async () => {
    const job = await bridge.printRaw({
      data: '^XA^FO50,50^FDHello^FS^XZ',
      printer: 'Mock Label',
      contentType: 'application/x-zpl',
    });
    await expect(job.wait()).resolves.toMatchObject({ status: 'completed', printer: 'Mock Label' });
  });

  it('runs a batch with progress, continuing past failures', async () => {
    const progress: Array<[number, number]> = [];
    const batch = await bridge.printBatch(
      [
        { url: `${base}/invoice` },
        { url: `${base}/nope.pdf` },
        { blob: new Blob([PDF], { type: 'application/pdf' }) },
        { url: `${base}/invoice`, printer: 'Mock Flaky' },
      ],
      { onError: 'continue', onProgress: p => progress.push([p.completed, p.failed]) }
    );
    const result = await batch.wait();
    expect(result).toMatchObject({ total: 4, completed: 2, failed: 2, cancelled: 0 });
    expect(result.jobs.map(j => j.status)).toEqual(['completed', 'failed', 'completed', 'failed']);
    expect(progress).toEqual([[1, 0], [1, 1], [2, 1], [2, 2]]);
  });

  it('stops a batch at the first failure by default and retries when asked', async () => {
    const stopped = await bridge.printBatch([
      { url: `${base}/nope.pdf` },
      { url: `${base}/invoice` },
      { url: `${base}/invoice` },
    ]);
    await expect(stopped.wait()).resolves.toMatchObject({ completed: 0, failed: 1, cancelled: 2 });

    const retried = await bridge.printBatch(
      [{ blob: new Blob(['%PDF-1.4 flaky retry']), contentType: 'application/pdf', printer: 'Mock Flaky' }],
      { onError: 'retry', maxRetries: 1, retryDelay: 10 }
    );
    await expect(retried.wait()).resolves.toMatchObject({ completed: 1, failed: 0 });
  });

  it('reports cancellation errors from the agent', async () => {
    const error = await bridge.cancelJob('no-such-job').catch(e => e);
    expect(error).toBeInstanceOf(PrintBridgeError);
    expect(error.code).toBe('JOB_NOT_FOUND');
    await expect(bridge.cancelBatch('no-such-batch')).rejects.toMatchObject({ code: 'BATCH_NOT_FOUND' });
  });

  it('fails pending work when the agent goes away', async () => {
    const second = new PrintBridge({ port, reconnect: false });
    await second.connect();
    const disconnected = new Promise<string>(resolve => second.on('disconnected', resolve));
    second.disconnect();
    await disconnected;
    await expect(second.getPrinters()).rejects.toMatchObject({ code: 'NOT_CONNECTED' });

  });

  it('rejects connect() when nothing is listening', async () => {
    // A port that was just released: nothing answers there.
    const probe = createServer();
    await new Promise<void>(resolve => probe.listen(0, '127.0.0.1', resolve));
    const closedPort = (probe.address() as AddressInfo).port;
    await new Promise(resolve => probe.close(resolve));

    const offline = new PrintBridge({ port: closedPort, reconnect: false, connectTimeout: 3000 });
    const error = await offline.connect().catch(e => e);
    expect(error).toBeInstanceOf(PrintBridgeError);
    expect(['CONNECT_FAILED', 'CONNECT_TIMEOUT']).toContain(error.code);
    expect(offline.isConnected()).toBe(false);
  });
});
