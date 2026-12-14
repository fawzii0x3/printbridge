# Changelog

## 2.2.1

Agent release: signed and notarized macOS installer. The SDK and the wire protocol are unchanged, so the SDK stays at 2.1.0.

### Changed

- **macOS signing & notarization:** `PrintBridge.app` and `PrintBridge-Setup.dmg` are now signed with a Developer ID Application certificate (with hardened runtime), notarized via Apple's notary service, and stapled so macOS Gatekeeper opens PrintBridge without a malware warning.

## 2.2.0

Agent release: Windows and macOS installers. The SDK and the wire protocol are unchanged, so the SDK stays at 2.1.0.

### Added

- **Installers:** `PrintBridge-Setup.exe` (Windows, per user, no administrator rights) and `PrintBridge-Setup.dmg` (macOS, universal) replace the bare Windows and macOS binaries. The Windows one includes SumatraPDF, so PDF and image printing work as installed.
- **Start at login:** the agent registers itself for the current user when it runs. This applies to the Linux binary too.
- Pull requests that touch the agent build both installers, install them and connect to the installed agent.

## 2.1.0

Agent release: the desktop agent drops Tauri for a plain tray icon and sheds unused dependencies. The SDK and the wire protocol are unchanged.

### Changed

- **Agent: Tauri replaced by a plain tray icon.** The agent now uses `tray-icon` and `tao` directly instead of Tauri. The settings window is gone: it showed hard-coded values (port, connections, logs, platform), and its tray "Settings" item opened a tab that did not exist. The tray menu now shows the version, the address the agent is really listening on (or why it is not running, for example when another agent already holds the port), "Open Settings Folder" and "Quit PrintBridge". On macOS the agent no longer shows a Dock icon. Together with the dependency cleanup below, this removes 121 crates from `Cargo.lock` and the webview runtime dependency (WebView2 on Windows, WebKitGTK on Linux).
- Linux builds no longer need `libwebkit2gtk-4.1-dev`.
- Removed unused dependencies (`thiserror`), unused crate features (tokio `full`, futures-util defaults, uuid `serde`, Windows `Win32_Security` and `Win32_System_Com`) and dead code from the agent.
- The Windows executable's icon, version information and Common Controls v6 manifest, which `tauri-build` used to embed, are now added by a small build script using `tauri-winres`.

## 2.0.2

Security hardening release across the agent, SDK, UI, and release workflows.

### Security

- **Raw printer passthrough:** untrusted response `Content-Type` headers, `Content-Disposition` filenames, URL paths, and uploaded filenames can no longer switch a normal `print` job to raw printer passthrough (`ZPL`, `EPL`, `ESC/POS`). Raw printing now requires `printRaw` or an explicit raw `contentType` on the print request. On macOS/Linux, CUPS jobs also pass `-o document-format=<mime>` so mislabelled files cannot be auto-sniffed as raw.
- **Downloads & redirects:** disabled `Referer` headers on redirects, followed redirects manually so caller-supplied headers (e.g. `X-API-Key`) are only sent to the original origin, rejected `Host` and hop-by-hop request headers, expanded internal IP blocking to cover additional special-use ranges (`192.0.0.0/24`, `192.0.2.0/24`, `198.18.0.0/15`, `198.51.100.0/24`, `203.0.113.0/24`, `240.0.0.0/4`, `fec0::/10`, `64:ff9b:1::/48`, `2001:db8::/32`), and returned a generic DNS error to clients so internal hostnames cannot be enumerated.
- **Auth & WebSocket hardening:** empty/whitespace `authToken` values are treated as unset, non-loopback binds now require an `authToken` of at least 16 characters (and warn about plaintext `ws://`), WebSocket handshakes time out after 10 seconds, failed auth attempts are rate-limited per IP (HTTP 429), and client-controlled strings in logs (`Origin`, `batchId`, parse errors) are escaped/truncated.
- **Resource & disk limits:** finished uploads close their file descriptors immediately, per-connection and global upload/job/batch limits and a concurrency semaphore were added, global upload byte reservations persist until claimed files are deleted, URLs are capped at 8 KiB, stored job error strings are truncated to 1 KiB, and cache directories/files are created with `0700`/`0600` permissions on Unix.
- **Windows helper lookup:** resolved `mspaint.exe`, `WMIC.exe`, and `powershell.exe` by absolute path under `%SystemRoot%\System32`, removed the `where` fallback in favour of scanning absolute `PATH` entries directly, and preferred `Program Files` SumatraPDF installations ahead of the executable directory.
- **Supply chain & CI:** pinned all GitHub Actions in CI and release workflows to full commit SHAs and removed shared Cargo caching from release builds.

### Added

- **SDK:** added the `secure?: boolean` option to `PrintBridgeOptions` (`wss://` vs `ws://`), defaulting to `false` for loopback hosts and `true` for remote hosts.

### Fixed

- **Job eviction:** prevented the job table from evicting jobs whose task or retry loop is still running, and removed an `.expect()` panic in `run_job`.
- **Agent UI:** updated the connection hint in `agent/ui/index.html` from `ws://localhost:9718` to `ws://127.0.0.1:9718`.

## 2.0.1

The SDK is published to npm as `@fawzii0x3/printbridge@2.0.1`. Agent binaries for this version are built by the release workflow when the `v2.0.1` tag is pushed.

### Security

- **SSRF protection:** the agent no longer downloads from loopback, private, link-local (e.g. `169.254.169.254`), CGNAT or unique-local addresses, `localhost`, `.local` and `.internal` names, also across redirects. Turn off with `security.blockPrivateHosts: false`.
- **DNS rebinding:** host names are resolved by the agent itself and every internal address is dropped, so a public name that points at the local network is refused too. Errors say so ("Internal address is not allowed") instead of a bare "error sending request". IPv6 addresses that embed an internal IPv4 address (IPv4-mapped/-compatible, NAT64 `64:ff9b::/96`, 6to4 `2002::/16`) are refused as well.
- Upgraded `reqwest` 0.11 to 0.12, which removes the vulnerable `rustls 0.21`, `rustls-webpki 0.101`, `h2 0.3` and `webpki-roots 0.25` from the build.
- The settings window now has a strict Content-Security-Policy and no network access.
- Added protocol-level security tests: SSRF, cross-connection upload access, hostile upload IDs and file names, size limits, malformed and oversized messages, batch validation.

- **Tauri 2:** the agent moved from Tauri 1 to Tauri 2. This removes the last two advisories in the dependency tree: `glib` < 0.20 (RUSTSEC-2024-0429, Linux) and `rand` 0.7 (RUSTSEC-2026-0097, build time only). The settings window can only listen to agent events; it has no other permissions.
- Replaced the unmaintained `chrono` (RUSTSEC-2026-0543) with `jiff`. Timestamps on the wire are unchanged (RFC 3339, UTC).
- CI now runs `cargo audit` and `npm audit` on every push.

### Changed

- **Proxies:** while `security.blockPrivateHosts` is on (the default), the agent connects directly and ignores `HTTP_PROXY` / `HTTPS_PROXY`, because a proxy would resolve host names on the agent's behalf and bypass the internal-address check. On a network that only allows web access through a proxy, set `blockPrivateHosts: false`.
- Linux builds need `libwebkit2gtk-4.1-dev` and `libxdo-dev` (was `libwebkit2gtk-4.0-dev`).

### Fixed

- **SDK:** job and batch events that arrived before the caller subscribed were lost. `const job = await bridge.print(...)` followed by `job.on('status', ...)` could miss `downloading`, and even `completed`, when the agent was fast. Handles now keep events nobody has listened to yet and hand them to the first listener.
- **Windows:** images are printed with SumatraPDF when it is available, so copies, paper size, orientation, duplex, colour and scaling apply to images as they do to PDFs. The Paint fallback now prints every requested copy and logs the options it cannot apply.

## 2.0.0

First release of this fork of [CenterfireDigital/PrintBridge](https://github.com/CenterfireDigital/PrintBridge), after a full review of the agent and the SDK. The SDK is published as `@fawzii0x3/printbridge`.

### Breaking

- **Only `localhost` origins may connect by default.** Upstream allowed every website (`"*"`). Add your web app to `security.allowedOrigins`. Existing config files that list `"*"` keep working.
- The agent speaks protocol revision 2 and the SDK requires it. Use the agent and SDK from this repository together.
- The SDK's default host is `127.0.0.1` (was `localhost`), its browser bundle is `dist/index.global.js`, and `print()` / `printBatch()` reject on invalid arguments instead of sending them.
- A failed first `connect()` rejects and no longer keeps retrying in the background. Reconnection starts only after an established connection drops.

### Fixed: things that did not work

- The agent never pushed job or batch events, so `job.on('completed' | 'failed')` never fired and `batch.wait()` hung forever. It now sends `jobStatus`, `jobCompleted`, `jobFailed`, `batchProgress` and `batchCompleted`.
- Printing a `Blob` hung: the SDK waited for replies to `uploadStart` / `uploadChunk` that it did not recognise.
- `printRaw({ data })` always failed with "No document URL provided"; inline data was ignored.
- `cancelJob()` never resolved, and `cancelBatch()` was not implemented.
- A printer that does not exist was accepted (`printer_exists` returned `Ok(false)`, and only errors were checked), as was an empty printer name when there is no default.
- Documents whose URL has no file extension (`/invoices/123`) failed as "unsupported". The type now comes from the `Content-Type` header, the file name, or the file's first bytes.
- Printer status was mapped from the wrong table, so an idle Windows printer showed as "busy". Printer names containing commas were cut off.
- Printer listing depended on `wmic`, which current Windows 11 no longer ships; the PowerShell fallback lost the default-printer flag. Helper processes no longer flash a console window.
- SumatraPDF got `-print-settings` twice when printing several copies, which dropped the settings. Duplex, orientation and paper size were ignored entirely.
- Raw printing truncated data over 4 GB and ignored short writes.
- Batch `retry` created a new job per attempt and miscounted; `maxRetries: 0` and `retryDelay: 0` were silently replaced by the defaults.
- Errors for unparseable requests were sent with id `"unknown"`, so the SDK could not match them.
- Downloaded files were left behind when a print failed, uploaded files were never deleted, and the configured cache cleanup never ran. The job table grew without bound.
- Printing and printer listing blocked the async runtime.
- SDK: requests had no timeout and were not rejected when the connection dropped; `disconnected` fired even for connections that never opened; a late event from an old socket could clear a newer connection; message and batch IDs could collide within one millisecond; encoding large raw payloads overflowed the call stack; `PrintJobHandle` entries were never released.
- SDK packaging: `main` pointed at an IIFE bundle (so `require()` returned nothing), `types` pointed at a file that only covered part of the API, and there was no `exports` map. The package now ships ESM, CommonJS, a browser bundle and matching type declarations.

### Fixed: security

- A web page could print any local file by sending a `file://` URL. Only `http(s)` URLs are accepted now.
- Upload file names and upload IDs, and the `Content-Disposition` name of a download, were joined into the cache path unsanitised, allowing writes outside the cache directory. Files are now stored under generated names.
- Uploads were not bound to a connection, their declared size and chunk order were not enforced, and there was no size limit. All of these are enforced, and downloads have a size limit too.
- Origin patterns were matched by prefix and suffix only. The wildcard can now only stand for host labels or a port. The literal origin `null` is not accepted unless listed.
- The auth token was compared without URL-decoding (tokens with special characters never matched) and not in constant time.
- Redirects could leave HTTPS when `httpsOnly` was set. Redirects are now checked against the same rules as the original URL.
- The agent could be bound to a public interface without a token. It now refuses to start that way.
- Any client could cancel any job, and clients could choose job IDs, overwriting other jobs.
- Request bodies (including `Authorization` headers) were written to the debug log, and download URLs were logged with their query strings.
- `config.json`, which can hold the auth token, is now created with owner-only permissions on Unix.
- The example page inserted printer names with `innerHTML`.

### Added

- macOS and Linux printing through CUPS (experimental).
- `job.wait()`, `job.cancel()`, `batch.cancel()`, `batch.progress`, upload progress callbacks, `PrintBridgeError` with error codes, `requestTimeout`, `connectTimeout`, and a `WebSocket` option for Node.js.
- Blobs inside batches (upstream silently dropped them). The document type of a blob can come from its file name, its MIME type, an explicit `contentType`, or its content.
- `security.allowedUrlHosts`, `security.maxDownloadSize`, `security.maxUploadSize`; `logging.level` is now honoured.
- A mock agent (`cargo run --example mock_agent`) and a mock print engine.
- Protocol tests that run a real client against the real server, and SDK end-to-end tests against a running agent. CI runs them on Windows, Linux and macOS.

### Known limitations

- The Windows print path is compiled and unit-tested in CI but has not been exercised against physical printers as part of this rework.
- The CUPS engine has been checked for printer discovery only.
- The agent still uses Tauri 1. Installers are not signed.
