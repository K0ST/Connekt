// Shared by the desktop debugger and the mobile browser companion.
// In-progress files and saved downloads each share one page-wide byte limit.
class FileDropStore {
  constructor(maxBytes = 128 * 1024 * 1024, maxItems = 20) {
    this.maxBytes = maxBytes;
    this.maxItems = maxItems;
    this.active = new Map();
    this.buffered = 0;
    this.recent = [];
  }

  begin(id, size, info) {
    const expected = /^\d+$/.test(size) ? Number(size) : null;
    if (expected > this.maxBytes) throw this.limitError();
    if (this.active.has(id)) throw new Error('Duplicate transfer');
    this.active.set(id, { ...info, expected, bytes: 0, parts: [] });
  }

  limitError() {
    return new Error(`Browser file buffer full (limit ${this.maxBytes / 1048576} MiB)`);
  }

  append(id, chunk) {
    const file = this.active.get(id);
    const n = chunk.byteLength;
    if (!n) return;
    if (this.buffered + n > this.maxBytes) throw this.limitError();
    if (file.expected != null && file.bytes + n > file.expected) {
      throw new Error('Received more data than the declared file size');
    }
    // Coalesce tiny writes so the part list cannot grow by one entry per byte.
    if (file.parts.length === 1024) file.parts = [new Blob(file.parts)];
    file.parts.push(chunk);
    file.bytes += n;
    this.buffered += n;
  }

  discard(id) {
    const file = this.active.get(id);
    if (!file) return;
    this.buffered -= file.bytes;
    this.active.delete(id);
  }

  finish(id) {
    const file = this.active.get(id);
    this.discard(id);
    if (file.expected != null && file.expected !== file.bytes) {
      throw new Error(`Incomplete file (received ${file.bytes} of ${file.expected} bytes)`);
    }
    return new Blob(file.parts, { type: file.mime });
  }

  remember(item) {
    this.recent.unshift(item);
    let bytes = 0;
    for (const [i, entry] of this.recent.entries()) {
      if (entry.blobUrl) bytes += entry.bytes;
      if (bytes <= this.maxBytes && i < this.maxItems) continue;
      for (const old of this.recent.splice(i)) {
        if (old.blobUrl) URL.revokeObjectURL(old.blobUrl);
        old.element?.remove();
      }
      break;
    }
  }
}
