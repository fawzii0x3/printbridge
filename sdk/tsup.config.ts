import { defineConfig } from 'tsup';

export default defineConfig({
  entry: ['src/index.ts'],
  // esm -> dist/index.js, cjs -> dist/index.cjs,
  // iife -> dist/index.global.js (window.Spoolr, for <script> tags)
  format: ['esm', 'cjs', 'iife'],
  globalName: 'Spoolr',
  dts: true,
  clean: true,
  minify: true,
  sourcemap: true,
  target: 'es2020',
});
