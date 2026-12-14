# Spoolr

**Silent, batch, and raw printing for web applications.**

A web page cannot print without a dialog, pick a printer, or talk directly to a receipt or label printer. **Spoolr** closes that gap with two lightweight pieces:

- **Agent** (`spoolr-agent`) — a tiny native Rust tray application on the user's machine that owns local printers, downloads documents, and spools jobs.
- **SDK** (`@fawzii0x3/spoolr`) — a zero-dependency TypeScript/JavaScript library (~4 KB gzipped) your web app uses to talk to the agent over a local WebSocket.

```
┌─────────────────┐   WebSocket    ┌─────────────────┐
│  Your web app   │◀──────────────▶│     Spoolr      │───▶ Printer
│  + JS SDK       │ 127.0.0.1:9718 │     agent       │
└─────────────────┘                └─────────────────┘
```

Your app sends a document URL; the agent downloads and prints it. The browser never holds the document in memory, so printing a hundred invoices costs the page nothing.

> **Origin:** Spoolr is a reviewed, hardened, and reworked fork of [CenterfireDigital/PrintBridge](https://github.com/CenterfireDigital/PrintBridge) (MIT). See [what changed](#what-changed-from-upstream) and the [changelog](CHANGELOG.md).

## Highlights

- **Silent PDF & image printing** — print by URL (with custom auth headers) or chunked browser `Blob` upload.
- **Batch printing** — queue multiple documents with progress callbacks, retry policies, and cancellation.
- **Raw thermal & label printing** — send ESC/POS, ZPL, EPL, or arbitrary byte streams straight to the spooler.
- **Security-first defaults** — origin allow-list (`HTTP 403` on unknown origins), loopback-only binding, HTTPS-only downloads, private/loopback IP blocking, and per-connection job/upload isolation.
- **One-click installers** — signed & notarized macOS `.dmg` and per-user Windows `.exe` (no admin rights required, starts at login).
- **Zero-dependency SDK** — ships ESM, CommonJS, browser IIFE bundle, and full TypeScript types.

## Quick start

### 1. Install the agent

Download and open the installer from the [latest release](https://github.com/fawzii0x3/spoolr/releases/latest):

- **Windows:** [`Spoolr-Setup.exe`](https://github.com/fawzii0x3/spoolr/releases/latest/download/Spoolr-Setup.exe)
- **macOS:** [`Spoolr-Setup.dmg`](https://github.com/fawzii0x3/spoolr/releases/latest/download/Spoolr-Setup.dmg) — open it, drag **Spoolr** to Applications, and launch it from there.

It needs no administrator rights and no terminal, and after the first run the agent starts automatically when you sign in. The macOS installer is signed and notarized; the Windows installer is not signed with a paid certificate (choose **More info → Run anyway**). On Linux, run the binary from the release or build from source (see [Development](#development)).

No printer at hand, or just trying the SDK? Run the mock agent, which speaks the real protocol with fake printers:

```bash
cd agent
cargo run --example mock_agent -- --allow-http
```

### 2. Add the SDK

```bash
npm install @fawzii0x3/spoolr
```

Or load it from a CDN (pin a specific version and add a Subresource Integrity `integrity` hash in production), which exposes a global `Spoolr` namespace:

```html
<script src="https://unpkg.com/@fawzii0x3/spoolr@2.1.0/dist/index.global.js" crossorigin="anonymous"></script>
<script>
  const spoolr = new Spoolr.Spoolr();
</script>
```

### 3. Allow your web app's origin

Out of the box the agent only accepts pages served from `localhost`. Add your app's origin to the agent's `config.json` (see [Agent configuration](#agent-configuration)):

```json
{ "security": { "allowedOrigins": ["https://app.example.com"] } }
```

### 4. Print

```javascript
import { Spoolr } from '@fawzii0x3/spoolr';

const spoolr = new Spoolr();
await spoolr.connect();

const job = await spoolr.print({
  url: 'https://api.example.com/invoices/12345.pdf',
  headers: { Authorization: 'Bearer your-token' },
  printer: 'HP LaserJet Pro', // omit for the default printer
  options: { copies: 2, duplex: 'long' },
});

job.on('status', status => console.log(status)); // downloading, printing, completed
await job.wait(); // resolves when printed, rejects if it failed
```

## SDK guide

### Batches

```javascript
const batch = await spoolr.printBatch(
  invoiceIds.map(id => ({ url: `https://api.example.com/invoices/${id}.pdf` })),
  {
    onError: 'continue', // 'stop' (default) | 'continue' | 'retry'
    maxRetries: 3, // for 'retry': extra attempts per document
    retryDelay: 1000,
    onProgress: ({ completed, failed, total }) => console.log(`${completed + failed}/${total}`),
  }
);

const result = await batch.wait();
console.log(result.completed, result.failed, result.cancelled, result.jobs);

await batch.cancel(); // the document on the printer finishes, the rest are cancelled
```

`batch.wait()` resolves even when some documents failed, so check `result.failed`.

### Files from the browser

```javascript
const file = document.querySelector('input[type=file]').files[0];
const job = await spoolr.print({ blob: file }, { onUploadProgress: p => console.log(p.received / p.total) });
```

Blobs are sent in 64 KB chunks, so a large file does not block the connection.

### Raw printing (ESC/POS, ZPL, EPL)

```javascript
await spoolr.printRaw({
  data: '^XA^FO50,50^ADN,36,20^FDHello^FS^XZ', // string or Uint8Array
  printer: 'Zebra ZT410',
  contentType: 'application/x-zpl',
});
```

A string is sent one byte per character. For text outside Latin-1 pass `encoding: 'utf8'` or a `Uint8Array`.

### Printers and status

```javascript
const printers = await spoolr.getPrinters(); // [{ name, status, isDefault, capabilities }]
const status = await spoolr.getStatus(); // { version, platform, printerCount, queueLength, uptime }
```

### Errors and connection handling

Everything the SDK throws is a `SpoolrError` with a `code`:

| Code | Meaning |
|------|---------|
| `CONNECT_FAILED`, `CONNECT_TIMEOUT` | The agent is not running, or it refused this page's origin or token |
| `NOT_CONNECTED`, `DISCONNECTED`, `TIMEOUT` | No connection, connection lost mid-request, or no answer in `requestTimeout` |
| `INVALID_ARGUMENT` | The SDK rejected the call before sending it |
| `INVALID_REQUEST`, `PRINTER_NOT_FOUND`, `UPLOAD_FAILED`, `JOB_NOT_FOUND`, `BATCH_NOT_FOUND`, `NOT_CANCELLABLE` | The agent rejected the request |
| `JOB_FAILED`, `JOB_CANCELLED` | From `job.wait()` |

```javascript
const spoolr = new Spoolr({
  host: '127.0.0.1', // default
  port: 9718, // default
  secure: undefined, // default: false for loopback, true (wss://) for remote hosts
  authToken: undefined, // must match the agent's security.authToken
  reconnect: true, // reconnect after an established connection drops
  reconnectInterval: 3000,
  maxReconnectAttempts: 10, // 0 = keep trying
  requestTimeout: 30000,
  connectTimeout: 10000,
});

spoolr.on('disconnected', reason => {});
spoolr.on('reconnecting', attempt => {});
spoolr.on('connected', () => {});
spoolr.on('error', error => {});
```

When the connection drops, requests in flight and pending `wait()` calls reject with `DISCONNECTED`. Jobs the agent had already accepted keep printing.

Node.js 22+ works out of the box. On older versions pass a WebSocket class: `new Spoolr({ WebSocket: require('ws') })`.

## AI agent skill

This repository includes an [Agent Skill](skills/spoolr/SKILL.md) that teaches AI coding agents (Claude Code, Codex, Cursor, Antigravity, Gemini CLI, OpenCode, and other Agent Skills-compatible tools) how to integrate `@fawzii0x3/spoolr`, handle `SpoolrError` codes, and configure the local agent.

Install it with the [Skills CLI](https://skills.sh):

```bash
npx skills add fawzii0x3/spoolr
```

Or copy [skills/spoolr](skills/spoolr/SKILL.md) into your project's skills directory (for example `.agents/skills/spoolr/` or `.claude/skills/spoolr/`).

## Agent configuration

The agent reads `config.json` from the user's config directory (`%APPDATA%\Spoolr` on Windows, `~/Library/Application Support/Spoolr` on macOS, `~/.config/Spoolr` on Linux) and creates it on first start.

```json
{
  "server": { "host": "127.0.0.1", "port": 9718 },
  "security": {
    "allowedOrigins": ["http://localhost:*", "https://app.example.com", "https://*.example.com"],
    "authToken": null,
    "httpsOnly": true,
    "allowedUrlHosts": null,
    "blockPrivateHosts": true,
    "maxDownloadSize": 268435456,
    "maxUploadSize": 134217728
  },
  "printing": { "defaultPrinter": null, "tempDirectory": null, "cleanupInterval": 3600, "maxCacheAge": 86400 },
  "logging": { "level": "info" }
}
```

| Setting | What it does |
|---------|--------------|
| `allowedOrigins` | Web origins that may connect. Exact origins, one `*` for subdomains or a port, or `"*"` for any site (not recommended). |
| `authToken` | If set, clients must pass it as `authToken`. Required (minimum 16 characters) to listen on anything but loopback. |
| `httpsOnly` | Only download documents over HTTPS, redirects included. |
| `blockPrivateHosts` | Refuse downloads from `localhost`, loopback, private, link-local (cloud metadata), and other internal addresses, including via redirects and host names that resolve to such addresses. While on, the agent connects directly and ignores `HTTP(S)_PROXY`. Default `true`; set `false` only to print from an internal server or through a proxy. |
| `allowedUrlHosts` | Restrict downloads to these hosts (`"api.example.com"`, `"*.example.com"`). `null` allows any host. |

### Security model

The agent prints whatever an allowed web app asks it to and downloads the URLs that app names, so the origin allow-list is the security boundary:

- only listed origins can connect; everything else gets HTTP 403 at the WebSocket handshake;
- the agent listens on loopback only, and refuses to start on another interface without a strong `authToken` (at least 16 characters). Because the agent speaks plaintext `ws://`, any non-loopback deployment must sit behind a TLS-terminating reverse proxy (`wss://`) so tokens, documents, and download headers are never sent in cleartext;
- clients can only print `http(s)` URLs, never local files;
- downloads and uploads are stored under generated names and deleted after printing;
- a client can cancel only its own jobs and use only its own uploads.

A program on the same machine that is not a browser can connect without an `Origin` header. It could reach the print spooler directly anyway; set `authToken` if you want to shut that door too.

## Platform support

| Platform | Engine | Status |
|----------|--------|--------|
| Windows 10/11 | SumatraPDF for PDF and images (Paint as a fallback for images, without print options), Win32 spooler for raw | Primary target. Built and unit-tested in CI. The Windows installer includes SumatraPDF. |
| macOS, Linux | CUPS (`lp`, `lpstat`) for PDF, images, and raw | Supported, signed & notarized macOS universal `.dmg`. |

Rendered documents: PDF, PNG, JPEG, GIF, BMP, TIFF. Raw: ESC/POS, ZPL, EPL, or any byte stream.

## Development

Prerequisites: Rust (stable), [Bun](https://bun.sh/) (1.3+). On Linux also `libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev`.

```bash
# Agent
cd agent
cargo test --locked             # unit tests + protocol tests against the real server
cargo build --release

# SDK
cd sdk
bun install --frozen-lockfile
bun test
bun run build

# SDK against a real agent process
cd agent && cargo build --locked --example mock_agent
cd ../sdk && SPOOLR_MOCK_AGENT=../agent/target/debug/examples/mock_agent bun test
```

`examples/basic` is a small test page. Serve the repository root from localhost (`npx serve .`) and open `/examples/basic/`.

The wire protocol is documented in [PROTOCOL.md](PROTOCOL.md).

## What changed from upstream

The upstream project ([CenterfireDigital/PrintBridge](https://github.com/CenterfireDigital/PrintBridge)) had a working skeleton but did not work end to end. The headline fixes:

- **Jobs and batches now report back.** The agent only ever sent one reply per request, so `job.on('completed')` never fired and `batch.wait()` never resolved. It now pushes status, progress, and completion events.
- **Blob printing, raw data printing, and cancellation work.** They hung or always failed before.
- **Lightweight native tray app.** Replaced the Tauri/WebView shell with a plain `tao` + `tray-icon` agent and one-click installers for Windows and macOS.
- **Security:** web pages could print local files via `file://` URLs, upload names could write outside the cache directory, any website could connect, and a nonexistent printer was accepted.
- **SDK packaging:** `require()` and TypeScript types were broken; the package now ships ESM, CommonJS, a browser bundle, and verified types.
- **New:** macOS/Linux printing through CUPS, batch cancellation, request timeouts, typed errors, a mock agent, an AI agent skill, and end-to-end tests.

The full list is in the [changelog](CHANGELOG.md).

## License

MIT, see [LICENSE](LICENSE). Original work © 2024 PrintBridge Contributors.
