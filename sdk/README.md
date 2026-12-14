# @fawzii0x3/spoolr

JavaScript SDK for [Spoolr](https://github.com/fawzii0x3/spoolr): silent, batch, and raw printing from web apps through a lightweight local agent.

- Print by URL (the agent downloads the document) or upload a `Blob`
- Batches with progress, retry, and cancellation
- Raw ESC/POS, ZPL, and EPL for receipt and label printers
- Zero runtime dependencies, ~4 KB gzipped, ESM + CommonJS + browser bundle, full TypeScript types

Requires the Spoolr agent (protocol 2) from the same repository.

```bash
npm install @fawzii0x3/spoolr
```

```javascript
import { Spoolr } from '@fawzii0x3/spoolr';

const spoolr = new Spoolr();
await spoolr.connect();

// One document
const job = await spoolr.print({
  url: 'https://api.example.com/invoices/12345.pdf',
  headers: { Authorization: 'Bearer your-token' },
  printer: 'HP LaserJet Pro', // omit for the default printer
  options: { copies: 2 },
});
job.on('status', status => console.log(status));
await job.wait();

// A batch
const batch = await spoolr.printBatch(
  ids.map(id => ({ url: `https://api.example.com/invoices/${id}.pdf` })),
  { onError: 'continue', onProgress: p => console.log(p.completed, p.failed, p.total) }
);
const result = await batch.wait();

// A label
await spoolr.printRaw({
  data: '^XA^FO50,50^ADN,36,20^FDHello^FS^XZ',
  printer: 'Zebra ZT410',
  contentType: 'application/x-zpl',
});
```

From a `<script>` tag (pin a specific version and add an `integrity` hash in production):

```html
<script src="https://unpkg.com/@fawzii0x3/spoolr@2.1.0/dist/index.global.js" crossorigin="anonymous"></script>
<script>
  const spoolr = new Spoolr.Spoolr();
</script>
```

Errors are `SpoolrError` instances with a `code` (`CONNECT_FAILED`, `PRINTER_NOT_FOUND`, `JOB_FAILED`, `TIMEOUT`, ...).

The agent only accepts pages from `localhost` until you add your app's origin to its `allowedOrigins`. See the [full documentation](https://github.com/fawzii0x3/spoolr#readme) for the SDK guide, agent configuration, and security model.

Using an AI coding agent? Install the Spoolr skill with `npx skills add fawzii0x3/spoolr`.

MIT licensed. Based on [CenterfireDigital/PrintBridge](https://github.com/CenterfireDigital/PrintBridge).
