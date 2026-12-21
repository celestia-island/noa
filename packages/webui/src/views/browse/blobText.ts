// The console's blob-to-text rule, in ONE place: the merge-request change
// view and the snapshot browser both render file content and must answer
// the same way.
//
// A blob is arbitrary bytes. The viewer only shows TEXT, and only a readable
// amount of it: above the cap, with bytes that are not valid UTF-8, or with
// a NUL byte in the decoded text (a BOM-less UTF-16 file decodes as valid
// UTF-8 into NUL-laden mojibake), the answer is the same "binary or too
// large" copy instead of a wall of decoded noise. The server has its own
// transport cap on `blob.get`; this one is the PAGE's, so the console never
// depends on a server constant to stay usable.

import type { BlobGetResult } from "@/bindings";

/** Largest decoded text the viewer renders, in RAW bytes (before base64). */
export const MAX_TEXT_BYTES = 200 * 1024;

export type DecodedBlob = { kind: "text"; text: string } | { kind: "unavailable" };

export function decodeBlobText(blob: BlobGetResult): DecodedBlob {
  // `encoding` is declared on the wire so a future encoding is announced
  // instead of guessed; anything that is not base64 cannot be rendered here.
  if (blob.encoding !== "base64") return { kind: "unavailable" };
  // `size` is the raw byte count BEFORE base64: the number the cap applies
  // to. Checked before decoding, so an oversized blob costs nothing.
  if (typeof blob.size !== "number" || blob.size > MAX_TEXT_BYTES) return { kind: "unavailable" };
  let binary: string;
  try {
    binary = atob(blob.content);
  } catch {
    return { kind: "unavailable" };
  }
  // Belt and braces: the decoded length is checked too, so a wrong/absent
  // `size` cannot smuggle a huge file past the cap.
  if (binary.length > MAX_TEXT_BYTES) return { kind: "unavailable" };
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  try {
    const decoder = new TextDecoder("utf-8", { fatal: true });
    const text = decoder.decode(bytes);
    // Valid UTF-8 is not enough: a BOM-less UTF-16 file passes the fatal
    // decode and reads as a NUL between every character.
    if (text.includes("\0")) return { kind: "unavailable" };
    return { kind: "text", text };
  } catch {
    return { kind: "unavailable" };
  }
}
