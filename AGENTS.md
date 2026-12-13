# AGENTS.md

Guidance for coding agents working in the **PrintBridge** repository.

## Overview

PrintBridge provides silent, batch, and raw printing for web applications through two independent packages that communicate over a local WebSocket (`ws://127.0.0.1:9718`):

- `agent/` — Rust desktop tray application (`printbridge-agent`) that owns local printers, downloads documents, manages chunked uploads, and submits print jobs.
- `sdk/` — Dependency-free TypeScript/JavaScript client library (`@fawzii0x3/printbridge`) published as ESM, CJS, and a browser IIFE bundle.
- `PROTOCOL.md` — Source of truth for wire protocol revision 2.
- `examples/basic/` — Minimal browser test page (serve repo root over localhost, e.g. `npx serve .`, and open `/examples/basic/`).

## Commands

Run commands from the respective package directory. These match `.github/workflows/ci.yml`.

### Agent (`agent/`)

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
```

Run the mock agent (real WebSocket protocol with fake printers, no hardware needed):

```bash
cargo run --example mock_agent -- --allow-http
```

On Linux, building the agent requires: `libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev`.

### SDK (`sdk/`)

Requires [Bun](https://bun.sh/) (1.3+).

```bash
bun install --frozen-lockfile
bun run typecheck
bun test
bun run build
bun run check:package   # runs publint and attw --pack .
```

### End-to-End (SDK against mock agent)

```bash
cd agent && cargo build --locked --example mock_agent
cd ../sdk && PRINTBRIDGE_MOCK_AGENT=../agent/target/debug/examples/mock_agent bun test test/e2e.test.ts
```

### Dependency Audits

```bash
cd agent && cargo audit
cd sdk && bun audit --audit-level=moderate
```

## Architecture

### Agent (`agent/src/`)

- `main.rs` — Runs the `tao` + `tray-icon` event loop on the main thread (required by OS tray APIs) and hosts the WebSocket server on a multi-threaded `tokio` runtime.
- `server/` — `websocket.rs` (handshake, origin/token enforcement, connection loop) and `handler.rs` (dispatches protocol messages, tracks per-connection jobs/batches/uploads).
- `protocol.rs`, `models.rs` — Wire message enums, request/response payloads, job/printer/status models.
- `print/` — `engine.rs` (dispatch), `windows.rs` (SumatraPDF + Win32 raw spooler), `cups.rs` (macOS/Linux `lp`/`lpstat`), `mock.rs` (test/example engine). Note: `windows.rs` is compiled under `#[cfg(any(windows, test))]` so its platform-neutral helpers stay tested on all OSes.
- `download/manager.rs` — HTTP(S) document fetching with redirect validation, host allow-list, size limits, and private/loopback/link-local IP blocking.
- `cache/upload.rs` — Chunked base64 upload assembly and temp-file cleanup.
- `config/settings.rs` — Loads/creates `config.json` from the user config directory.
- `tests/protocol.rs` — Integration and security regression tests against the real server.
- `installer/` — Platform packaging (`windows.nsi`, `macos.sh`, `Info.plist`) and `scripts/smoke.mjs` used by `.github/workflows/release.yml`.

### SDK (`sdk/src/`)

- `client.ts` — `PrintBridge`, `PrintJobHandle`, and `PrintBatchHandle` public API.
- `connection.ts` — WebSocket lifecycle, reconnect backoff, request/response correlation, timeouts.
- `emitter.ts` — Typed event emitter.
- `encoding.ts` — Base64/byte encoding helpers for raw data and chunked uploads.
- `errors.ts` — `PrintBridgeError` and `ClientErrorCode`.
- `types.ts` — Wire and public TypeScript interfaces.
- `index.ts` — Public entrypoint; re-export all public classes and types here.
- `test/` — Unit tests (`client.test.ts`, `connection.test.ts` with `fake-socket.ts`) and live agent tests (`e2e.test.ts`).

## Key Invariants

- **Keep wire protocol in sync:** Any protocol change must update `PROTOCOL.md`, `agent/src/protocol.rs` & `agent/src/models.rs`, `sdk/src/types.ts` & `sdk/src/client.ts`, plus `agent/tests/protocol.rs` and `sdk/test/e2e.test.ts`.
- **Preserve security boundaries:**
  - Enforce `allowedOrigins` at the WebSocket handshake (HTTP 403 on rejection).
  - Never allow non-loopback binding without an `authToken` of at least 16 characters.
  - Only download `http(s)` URLs (never `file://`); preserve `httpsOnly`, `allowedUrlHosts`, and `blockPrivateHosts` checks across redirects and DNS resolution (including IPv6-mapped IPv4 addresses).
  - Store uploads/downloads under generated names inside the cache directory and clean them up after printing.
  - Scope uploads and job/batch cancellation to the connection that created them.
- **Keep the SDK dependency-free:** Do not add runtime `dependencies` to `sdk/package.json`. Always verify packaging with `bun run build && bun run check:package` after changing exports or `tsconfig.json`/`tsup.config.ts`.
- **CI hygiene:** Keep `Cargo.lock` and `sdk/bun.lock` updated when dependencies change (CI uses `--locked` and `bun install --frozen-lockfile`). Pin third-party GitHub Actions in `.github/workflows/` by full commit SHA.

## Code Style

- **Rust:** Format with `cargo fmt`, resolve all `cargo clippy --all-targets -- -D warnings` issues, and keep platform-gated code clean on Windows, macOS, and Linux.
- **TypeScript:** Strict mode (`bun run typecheck`), no unused locals/parameters, explicit JSDoc on public methods.
- **Commits:** Keep changes focused; follow existing repo style and include tests for new behavior or bug fixes.
