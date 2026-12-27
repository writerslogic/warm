// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

/** The engine caps a document's metadata, as UTF-8 JSON, at 64 KiB. This leaves room for the fields beside a part. */
const MAX_BYTES = 56 * 1024
const MAX_CHARS = 48 * 1024

/** Whether `text` fits in one document's metadata once JSON has escaped it. */
export function fits(text: string, chars = MAX_CHARS): boolean {
  return text.length <= chars && Buffer.byteLength(JSON.stringify(text)) <= MAX_BYTES
}

/** Splits `text` into pieces that each fit in one document's metadata. */
export function split(text: string): string[] {
  const parts: string[] = []
  for (let start = 0; start < text.length; ) {
    let end = Math.min(start + MAX_CHARS, text.length)
    while (!fits(text.slice(start, end))) end = start + ((end - start) >> 1)
    // A surrogate pair cut in two does not survive UTF-8.
    if (end < text.length && (text.charCodeAt(end - 1) & 0xfc00) === 0xd800) end--
    parts.push(text.slice(start, end))
    start = end
  }
  return parts
}
