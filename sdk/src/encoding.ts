import { PrintBridgeError } from './errors';

/**
 * Base64-encode bytes. Works in slices: spreading a large array into
 * `String.fromCharCode` overflows the call stack.
 */
export function bytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  const slice = 0x8000;
  for (let i = 0; i < bytes.length; i += slice) {
    binary += String.fromCharCode.apply(
      null,
      bytes.subarray(i, i + slice) as unknown as number[]
    );
  }
  return btoa(binary);
}

/** Turn a string of printer commands into bytes. */
export function stringToBytes(text: string, encoding: 'binary' | 'utf8'): Uint8Array {
  if (encoding === 'utf8') {
    return new TextEncoder().encode(text);
  }
  const bytes = new Uint8Array(text.length);
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code > 0xff) {
      throw new PrintBridgeError(
        'INVALID_ARGUMENT',
        `Raw data contains a character outside the single-byte range at index ${i}. ` +
          "Pass encoding: 'utf8' or a Uint8Array."
      );
    }
    bytes[i] = code;
  }
  return bytes;
}
