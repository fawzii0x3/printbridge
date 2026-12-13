---
name: printbridge
description: >
  Integrate silent, batch, and raw (ESC/POS, ZPL, EPL) printing into web and Node.js applications using the @fawzii0x3/printbridge SDK and PrintBridge local agent. Use when installing or configuring @fawzii0x3/printbridge, printing PDFs/images/Blobs/URLs, running print batches, sending raw receipt or label printer commands, handling PrintBridgeError codes, or troubleshooting local agent connections and config.json security settings.
---

# PrintBridge (`@fawzii0x3/printbridge`)

PrintBridge enables silent, batch, and raw printing from web apps (and Node.js) through a lightweight local agent over WebSocket (`ws://127.0.0.1:9718`, protocol revision 2).

## Installation & Runtime Setup

```bash
npm install @fawzii0x3/printbridge
```

Or via CDN (pin a specific version and add an `integrity` hash in production; exposes a global `PrintBridge` namespace):

```html
<script src="https://unpkg.com/@fawzii0x3/printbridge@2.0.2/dist/index.global.js" crossorigin="anonymous"></script>
<script>
  const bridge = new PrintBridge.PrintBridge();
</script>
```

- **Browsers & Node.js 22+:** uses the built-in `WebSocket`.
- **Node.js 18–21:** pass a `WebSocket` implementation (e.g. `ws`):
  ```ts
  import WebSocket from 'ws';
  import { PrintBridge } from '@fawzii0x3/printbridge';

  const bridge = new PrintBridge({ WebSocket });
  ```
- Keep the default `host: '127.0.0.1'`. Do not switch to `'localhost'`, because the agent listens on IPv4 loopback and `localhost` may resolve to IPv6 `::1`.

## Client Lifecycle & Connection

Reuse a single `PrintBridge` instance across your app instead of creating one per print job.

```ts
import { PrintBridge, PrintBridgeError } from '@fawzii0x3/printbridge';

const bridge = new PrintBridge({
  host: '127.0.0.1',         // default
  port: 9718,                // default
  secure: undefined,         // default: false for loopback, true (wss://) for remote hosts
  authToken: undefined,      // required if agent security.authToken is set
  reconnect: true,           // auto-reconnect after an established connection drops
  reconnectInterval: 3000,   // ms
  maxReconnectAttempts: 10,  // 0 = infinite
  requestTimeout: 30000,     // ms
  connectTimeout: 10000,     // ms
});

bridge.on('connected', () => {});
bridge.on('disconnected', reason => {});
bridge.on('reconnecting', attempt => {});
bridge.on('error', err => {});

await bridge.connect();
```

Key connection behaviors:
- Initial `connect()` simply rejects if the agent is unreachable; auto-reconnect only starts after a previously established connection drops.
- When the connection drops, in-flight requests and pending `wait()` calls reject with `PrintBridgeError` (`code: 'DISCONNECTED'`), while jobs already accepted by the agent continue printing.
- Inspect state with `bridge.isConnected()` and `bridge.agentVersion`; close cleanly with `bridge.disconnect()`.

## Discovering Printers & Agent Status

```ts
const printers = await bridge.getPrinters();
// PrinterInfo[]: { name, status: 'ready'|'offline'|'error'|'busy', isDefault, capabilities: { color, duplex, paperSizes } }

const status = await bridge.getStatus();
// AgentStatus: { version, platform, printerCount, queueLength, uptime }
```

## Printing Documents (URL or Blob)

Provide **exactly one** of `url` or `blob` in `PrintRequest`.

### Print from URL (preferred — browser never downloads the file)

```ts
const job = await bridge.print({
  url: 'https://api.example.com/invoices/12345.pdf',
  headers: { Authorization: 'Bearer token' },
  printer: 'HP LaserJet Pro', // omit to use the default printer
  contentType: 'application/pdf', // optional hint
  options: {
    copies: 2,              // integer 1-999
    scaling: 'shrink',      // 'fit' | 'shrink' | 'none'
    colorMode: 'monochrome',// 'color' | 'monochrome' | 'grayscale'
    duplex: 'long',         // 'none' | 'long' | 'short'
    orientation: 'portrait',// 'portrait' | 'landscape'
    paperSize: 'A4',        // e.g. 'letter', 'A4'
  },
});

job.on('status', status => {
  // 'pending' | 'downloading' | 'printing' | 'completed' | 'failed' | 'cancelled'
});
job.on('completed', () => {});
job.on('failed', err => {});
job.on('cancelled', () => {});

const finalJob = await job.wait(); // resolves on completion; rejects with JOB_FAILED, JOB_CANCELLED, or DISCONNECTED
```

### Print from a Browser `Blob` or `File`

Blobs are uploaded in 64 KB chunks (must be non-empty):

```ts
const job = await bridge.print(
  { blob: file, printer: 'HP LaserJet Pro', options: { copies: 1 } },
  { onUploadProgress: ({ received, total }) => console.log(received / total) }
);
await job.wait();
```

### Cancelling a Job

```ts
await job.cancel(); // or bridge.cancelJob(job.id)
```

Cancellation is only possible while the job is `pending` or `downloading` (otherwise the agent returns `NOT_CANCELLABLE`). `PrintJobHandle` replays missed events to the first listener attached for each event.

Supported rendered `contentType` values: `application/pdf`, `image/png`, `image/jpeg`, `image/gif`, `image/bmp`, `image/tiff`.

## Batch Printing

```ts
const batch = await bridge.printBatch(
  invoiceIds.map(id => ({
    url: `https://api.example.com/invoices/${id}.pdf`,
    headers: { Authorization: 'Bearer token' },
  })),
  {
    onError: 'continue', // 'stop' (default) | 'continue' | 'retry'
    maxRetries: 3,       // retries per document when onError === 'retry'
    retryDelay: 1000,    // ms between retries
    onProgress: ({ completed, failed, total, currentJob }) => {
      console.log(`${completed + failed}/${total}`);
    },
  }
);

const result = await batch.wait();
if (result.failed > 0) {
  const failedJobs = result.jobs.filter(j => j.status === 'failed');
  // handle per-job errors (job.error)
}

// To cancel remaining documents (the currently printing document finishes):
await batch.cancel(); // or bridge.cancelBatch(batch.id)
```

**Important:** `batch.wait()` resolves even when some or all documents fail; always check `result.failed` and `result.cancelled`. It only rejects on `DISCONNECTED`.

## Raw Printing (ESC/POS, ZPL, EPL)

```ts
const job = await bridge.printRaw({
  data: '^XA^FO50,50^ADN,36,20^FDHello^FS^XZ', // string or Uint8Array (or use `url` + optional `headers`)
  printer: 'Zebra ZT410',                     // REQUIRED for printRaw
  contentType: 'application/x-zpl',           // 'application/x-escpos' | 'application/x-zpl' | 'application/x-epl' | 'application/octet-stream'
  encoding: 'binary',                         // 'binary' (default) | 'utf8'
});
await job.wait();
```

Rules for `printRaw`:
- Provide **exactly one** of `data` or `url`.
- `printer` is **required** (cannot be omitted).
- String `data` uses `encoding: 'binary'` by default (1 byte per char; throws `INVALID_ARGUMENT` if any char is `> U+00FF`). Pass `encoding: 'utf8'` (e.g., ZPL with `^CI28`) or a `Uint8Array` for UTF-8 text or raw ESC/POS byte sequences.

## Error Handling

Every error thrown or emitted by the SDK is a `PrintBridgeError` with a machine-readable `code`:

```ts
import { PrintBridgeError } from '@fawzii0x3/printbridge';

try {
  await job.wait();
} catch (err) {
  if (err instanceof PrintBridgeError) {
    switch (err.code) {
      case 'CONNECT_FAILED':
      case 'CONNECT_TIMEOUT':
        // Agent not running, or origin/token rejected
        break;
      case 'PRINTER_NOT_FOUND':
        // Prompt user to pick an available printer from getPrinters()
        break;
      case 'JOB_FAILED':
        // Printing or download failed; inspect err.message
        break;
      default:
        console.error(err.code, err.message);
    }
  }
}
```

| Code | Source | Meaning |
|------|--------|---------|
| `CONNECT_FAILED`, `CONNECT_TIMEOUT` | SDK | Agent not running, or rejected page origin/token |
| `NOT_CONNECTED`, `DISCONNECTED`, `CONNECTION_ERROR`, `RECONNECT_FAILED` | SDK | Socket not open, dropped mid-flight, or exhausted reconnects |
| `TIMEOUT` | SDK | No response within `requestTimeout` |
| `INVALID_ARGUMENT` | SDK | Invalid call arguments (e.g. missing/both `url` & `blob`, empty data, `copies` out of `1..999`) |
| `JOB_FAILED`, `JOB_CANCELLED` | SDK | Returned by `job.wait()` when a job fails or is cancelled |
| `UNSUPPORTED_AGENT` | SDK | Agent protocol < 2 (emitted on `bridge.on('error')`) |
| `INVALID_REQUEST`, `PRINTER_NOT_FOUND`, `UPLOAD_FAILED`, `JOB_NOT_FOUND`, `BATCH_NOT_FOUND`, `NOT_CANCELLABLE`, `INTERNAL_ERROR` | Agent | Agent rejected the request |

## Agent Configuration & Troubleshooting

Agent `config.json` path:
- **Windows:** `%APPDATA%\PrintBridge\config.json`
- **macOS:** `~/Library/Application Support/PrintBridge/config.json`
- **Linux:** `~/.config/PrintBridge/config.json`

Common configuration issues:
1. **Browser gets `CONNECT_FAILED` (HTTP 403):** Add the web app's origin to `security.allowedOrigins` (defaults to localhost only), e.g. `["http://localhost:*", "https://app.example.com"]`.
2. **Download fails on HTTP or internal/LAN URL:** By default `security.httpsOnly` is `true` and `security.blockPrivateHosts` is `true` (blocks loopback/private/link-local IPs and ignores `HTTP(S)_PROXY`). For local dev or internal servers, adjust those settings (or use `blob` upload).
3. **`file://` URLs fail:** The agent intentionally forbids `file://` URLs; upload local files as a `Blob` instead.
4. **Testing without a physical printer:** Run the mock agent from the PrintBridge repo:
   ```bash
   cd agent && cargo run --example mock_agent -- --allow-http
   ```

## Common Pitfalls to Avoid

- Do not pass both `url` and `blob` to `print()`, or both `data` and `url` to `printRaw()`.
- Do not omit `printer` in `printRaw()`.
- Do not assume `batch.wait()` throws when jobs fail — always check `result.failed`.
- Do not pass non-Latin-1 strings to `printRaw()` without `encoding: 'utf8'` or a `Uint8Array`.
- Do not instantiate a new `PrintBridge` per job; connect once and reuse the client.
