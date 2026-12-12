import { defineConfig } from 'tsup';

export default defineConfig({
  entry: ['src/index.ts'],
  // esm -> dist/index.js, cjs -> dist/index.cjs,
  // iife -> dist/index.global.js (window.PrintBridge, for <script> tags)
  format: ['esm', 'cjs', 'iife'],
  globalName: 'PrintBridge',
  dts: true,
  clean: true,
  minify: true,
  sourcemap: true,
  target: 'es2020',
});
