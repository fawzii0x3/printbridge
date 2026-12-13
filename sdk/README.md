# @fawzii0x3/printbridge

JavaScript SDK for [PrintBridge](https://github.com/fawzii0x3/printbridge): silent, batch and raw printing from web apps, through a small agent on the user's machine.

- Print by URL (the agent downloads the document), or upload a `Blob`
- Batches with progress, retry and cancellation
- Raw ESC/POS, ZPL and EPL for receipt and label printers
- No dependencies, about 4 KB gzipped, ESM + CommonJS + browser bundle, full TypeScript types

It needs the PrintBridge agent (protocol 2) from the same repository.

```bash
npm install @fawzii0x3/printbridge
```

```javascript
import { PrintBridge } from '@fawzii0x3/printbridge';

const bridge = new PrintBridge();
await bridge.connect();

// One document
const job = await bridge.print({
  url: 'https://api.example.com/invoices/12345.pdf',
  headers: { Authorization: 'Bearer your-token' },
  printer: 'HP LaserJet Pro', // omit for the default printer
  options: { copies: 2 },
});
job.on('status', status => console.log(status));
await job.wait();

// A batch
const batch = await bridge.printBatch(
  ids.map(id => ({ url: `https://api.example.com/invoices/${id}.pdf` })),
  { onError: 'continue', onProgress: p => console.log(p.completed, p.failed, p.total) }
);
const result = await batch.wait();

// A label
await bridge.printRaw({
  data: '^XA^FO50,50^ADN,36,20^FDHello^FS^XZ',
  printer: 'Zebra ZT410',
  contentType: 'application/x-zpl',
});
```

From a `<script>` tag (pin a specific version and add an `integrity` hash in production):

```html
<script src="https://unpkg.com/@fawzii0x3/printbridge@2.0.2/dist/index.global.js" crossorigin="anonymous"></script>
<script>
  const bridge = new PrintBridge.PrintBridge();
</script>
```

Errors are `PrintBridgeError` instances with a `code` (`CONNECT_FAILED`, `PRINTER_NOT_FOUND`, `JOB_FAILED`, `TIMEOUT`, ...).

The agent only accepts pages from `localhost` until you add your app's origin to its `allowedOrigins`. See the [full documentation](https://github.com/fawzii0x3/printbridge#readme) for the SDK guide, agent configuration and the security model.

Using an AI coding agent? Install the PrintBridge skill with `npx skills add fawzii0x3/printbridge`.

MIT licensed. Based on [CenterfireDigital/PrintBridge](https://github.com/CenterfireDigital/PrintBridge).
