import { ConnektError, DEFAULT_STREAM_CHUNK_SIZE } from "./common.ts";
import {
  collisionFileName,
  validFileName,
  type FilePlatform,
  type FileProgress,
  type IncomingFile as Offer,
  type FileHandler as Handler,
} from "./files.ts";

// WebCrypto.digest accepts only a complete buffer. Keep one SHA-256 block
// and eight state words instead, even for multi-gigabyte files (FIPS 180-4).
const sha256Round = new Uint32Array([
  0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
  0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
  0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
  0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
  0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
  0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
  0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
  0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2,
]);

function ror(x: number, n: number) { return (x >>> n) | (x << (32 - n)); }

class WebFileHash {
  private state = new Uint32Array([0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19]);
  private words = new Uint32Array(64);
  private block = new Uint8Array(64);
  private length = 0;

  private compress(view: DataView, offset: number) {
    const w = this.words;
    for (let i = 0; i < 16; ++i) w[i] = view.getUint32(offset + 4 * i);
    for (let i = 16; i < 64; ++i) {
      const x = w[i - 15], y = w[i - 2];
      w[i] = w[i - 16] + (ror(x, 7) ^ ror(x, 18) ^ (x >>> 3)) + w[i - 7] + (ror(y, 17) ^ ror(y, 19) ^ (y >>> 10));
    }
    let [a, b, c, d, e, f, g, h] = this.state;
    for (let i = 0; i < 64; ++i) {
      const t1 = h + (ror(e, 6) ^ ror(e, 11) ^ ror(e, 25)) + ((e & f) ^ (~e & g)) + sha256Round[i] + w[i];
      const t2 = (ror(a, 2) ^ ror(a, 13) ^ ror(a, 22)) + ((a & b) ^ (a & c) ^ (b & c));
      h = g; g = f; f = e; e = (d + t1) | 0;
      d = c; c = b; b = a; a = (t1 + t2) | 0;
    }
    this.state[0] += a; this.state[1] += b; this.state[2] += c; this.state[3] += d;
    this.state[4] += e; this.state[5] += f; this.state[6] += g; this.state[7] += h;
  }

  update(bytes: Uint8Array) {
    const buffered = this.length % 64;
    this.length += bytes.length;
    let offset = 0;
    if (buffered) {
      offset = Math.min(64 - buffered, bytes.length);
      this.block.set(bytes.subarray(0, offset), buffered);
      if (buffered + offset < 64) return;
      this.compress(new DataView(this.block.buffer), 0);
    }
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    for (; offset + 64 <= bytes.length; offset += 64) this.compress(view, offset);
    this.block.set(bytes.subarray(offset));
  }

  digest() {
    const end = this.length % 64;
    const padding = new Uint8Array(end < 56 ? 64 - end : 128 - end);
    padding[0] = 0x80;
    new DataView(padding.buffer).setBigUint64(padding.length - 8, BigInt(this.length) * 8n);
    this.update(padding);
    return Array.from(this.state, word => word.toString(16).padStart(8, "0")).join("");
  }
}

export type WebFileDestination = Pick<FileSystemFileHandle, "name" | "createWritable"> & Partial<Pick<FileSystemFileHandle, "isSameEntry">>;
export interface FileSaveOptions {
  /** Override the saved file name (must be a safe portable file name). */
  name?: string;
  /** Inclusive byte limit, enforced even if the sender cannot declare a size. */
  maxBytes?: number;
  onProgress?: (event: FileProgress) => void;
}
export interface IncomingFile extends Omit<Offer<unknown>, "saveTo"> {
  /** Save under the origin's private connekt/inbox directory. */
  save(options?: FileSaveOptions): Promise<FileSystemFileHandle>;
  /** Choose a free name in an authorized directory. */
  saveTo(directory: FileSystemDirectoryHandle, options?: FileSaveOptions): Promise<FileSystemFileHandle>;
  /** Replace the selected handle's contents only after verification. */
  saveAs<T extends WebFileDestination>(target: T, options?: Omit<FileSaveOptions, "name">): Promise<T>;
  /** Receive into memory and return a verified Blob (works on Safari, Firefox, iOS, and HTTP LAN). */
  saveAsBlob(options?: Omit<FileSaveOptions, "name">): Promise<Blob>;
}
export type FileHandler = (file: IncomingFile) => unknown;

type WebTarget =
  | { kind: "file"; handle: WebFileDestination }
  | { kind: "private"; handle?: FileSystemFileHandle }
  | { kind: "directory"; directory: FileSystemDirectoryHandle; handle?: FileSystemFileHandle }
  | { kind: "blob"; mime: string; blob?: Blob };

export function webFileHandler(handler: FileHandler): Handler<WebTarget> {
  return ({ saveTo, ...offer }) => {
    const saveOpts = (options?: FileSaveOptions) => ({
      name: options?.name,
      maxBytes: options?.maxBytes,
      onProgress: options?.onProgress,
    });
    const fixedNameOpts = (options?: Omit<FileSaveOptions, "name">) => ({
      maxBytes: options?.maxBytes,
      onProgress: options?.onProgress,
    });
    async function save(target: Extract<WebTarget, { kind: "private" | "directory" }>, options?: FileSaveOptions) {
      await saveTo(target, saveOpts(options));
      return target.handle!;
    }
    return handler({
      ...offer,
      save: options => save({ kind: "private" }, options),
      saveTo: (directory, options) => save({ kind: "directory", directory }, options),
      async saveAs(handle, options) {
        await saveTo({ kind: "file", handle }, fixedNameOpts(options));
        return handle;
      },
      async saveAsBlob(options) {
        const target: Extract<WebTarget, { kind: "blob" }> = {
          kind: "blob",
          mime: offer.mime || "application/octet-stream",
        };
        await saveTo(target, fixedNameOpts(options));
        return target.blob!;
      },
    });
  };
}

async function privateInbox(): Promise<FileSystemDirectoryHandle> {
  const storage = globalThis.navigator?.storage;
  if (!storage?.getDirectory || globalThis.isSecureContext === false) {
    throw new ConnektError("STORAGE_UNSUPPORTED", "Private file storage requires a supported secure context");
  }
  const root = await storage.getDirectory();
  const folder = await root.getDirectoryHandle("connekt", { create: true });
  return folder.getDirectoryHandle("inbox", { create: true });
}

// Directory handles have no create-exclusive operation. Serialize name
// selection across same-origin SDKs, and only lock for the reservation.
let naming = Promise.resolve();
const nameHints = new WeakMap<FileSystemDirectoryHandle, Map<string, number>>();
const privateNameHints = new Map<string, Map<string, number>>();
async function reserveName(directory: FileSystemDirectoryHandle, name: string, exact: boolean): Promise<FileSystemFileHandle> {
  let folderKey: string | undefined;
  try {
    const root = await globalThis.navigator?.storage?.getDirectory?.();
    const parts = await root?.resolve(directory);
    if (parts) folderKey = JSON.stringify(parts);
  } catch { /* An external handle may only expose file access. */ }
  const reserve = async () => {
    if (!directory?.getFileHandle) throw new ConnektError("DESTINATION_UNAVAILABLE", "Expected a directory handle");
    const maxAttempts = exact ? 1 : 10002;
    let hints = folderKey ? privateNameHints.get(folderKey) : nameHints.get(directory);
    if (!hints) {
      hints = new Map();
      if (folderKey) {
        if (privateNameHints.size >= 128) privateNameHints.delete(privateNameHints.keys().next().value!);
        privateNameHints.set(folderKey, hints);
      } else nameHints.set(directory, hints);
    }
    const start = Math.max(1, hints.get(name) ?? 1);
    for (let attempt = 0; attempt < maxAttempts; attempt++) {
      // Reuse the original name if an external application removed it.
      const i = attempt === 0 ? 0 : start + attempt - 1;
      const candidate = i ? collisionFileName(name, i) : name;
      if (!validFileName(candidate)) break;
      try {
        await directory.getFileHandle(candidate);
        continue;
      } catch (error) {
        const kind = (error as Error).name;
        if (kind === "TypeMismatchError") continue;
        if (kind !== "NotFoundError") throw error;
      }
      const handle = await directory.getFileHandle(candidate, { create: true });
      if ((await handle.getFile()).size === 0) {
        if (!exact) {
          if (hints.size >= 256) hints.delete(hints.keys().next().value!);
          hints.set(name, i + 1);
        }
        return handle;
      }
    }
    throw new ConnektError("DESTINATION_UNAVAILABLE", "Cannot reserve file name");
  };
  if (globalThis.navigator?.locks) {
    // For an origin-private directory all tabs can derive the same lock name.
    // External directories without a shared identity use the conservative common lock.
    return navigator.locks.request("connekt:file-name:" + (folderKey ?? "external"), reserve);
  }
  const result = naming.then(reserve);
  naming = result.then(() => {}, () => {});
  return result;
}

async function removeEmpty(directory: FileSystemDirectoryHandle, handle: FileSystemFileHandle) {
  try {
    const current = await directory.getFileHandle(handle.name);
    if (await handle.isSameEntry(current) && (await current.getFile()).size === 0) {
      await directory.removeEntry(handle.name);
    }
  } catch { /* The directory may have been removed or permission revoked. */ }
}

const openWebFiles = new Set<WebFileDestination>();
let activeBlobReads = 0;

async function claimWriter(handle: WebFileDestination) {
  if (openWebFiles.has(handle)) throw new ConnektError("DESTINATION_UNAVAILABLE", "Destination is busy");
  const earlier = [...openWebFiles];
  openWebFiles.add(handle);
  try {
    for (const other of earlier) {
      if (other.name === handle.name && other.isSameEntry && handle.isSameEntry &&
          await handle.isSameEntry(other as FileSystemFileHandle) && openWebFiles.has(other)) {
        throw new ConnektError("DESTINATION_UNAVAILABLE", "Destination is busy");
      }
    }
    const options = { keepExistingData: false, mode: "exclusive" };
    return await handle.createWritable(options);
  } catch (error) {
    openWebFiles.delete(handle);
    throw error;
  }
}

let stagingSweep: Promise<void> | undefined;
const stagePrefix = "connekt:staging:";

function sweepAbandonedParts(directory: FileSystemDirectoryHandle) {
  const entries = directory as FileSystemDirectoryHandle & { values(): AsyncIterable<FileSystemHandle> };
  return stagingSweep ??= (async () => {
    for await (const entry of entries.values()) {
      if (entry.kind !== "file" || !/^v1-[a-f0-9-]{36}\.part$/.test(entry.name)) continue;
      await navigator.locks.request(stagePrefix + entry.name, { ifAvailable: true }, async lock => {
        if (lock) await directory.removeEntry(entry.name).catch(() => {});
      });
    }
  })().catch(() => { stagingSweep = undefined; });
}

// Keep incomplete data under a private staging name until verification. Only the
// publication step needs a name in the user's destination directory.
async function directorySink(target: Extract<WebTarget, {kind: "directory" | "private"}>, name: string, exact: boolean) {
  const directory = target.kind === "private" ? await privateInbox() : target.directory;
  let stageDirectory = directory;
  let managed = false;
  try {
    const root = await globalThis.navigator?.storage?.getDirectory?.();
    // A selected external directory uses its own disk and quota. Older or
    // bridged handles can lack a resolvable identity but still support OPFS staging.
    const external = root && target.kind === "directory" && await root.resolve?.(directory).catch(() => undefined) === null;
    if (root && !external) {
      stageDirectory = await root.getDirectoryHandle("connekt-staging", { create: true });
      managed = !!globalThis.navigator?.locks;
    }
  } catch (error) {
    if (target.kind === "private") throw error;
    // An explicitly authorized directory remains usable without site storage.
  }
  const stageName = (managed ? "v1-" : ".connekt-") + crypto.randomUUID() + ".part";
  let release: (() => void) | undefined;
  if (managed) {
    await sweepAbandonedParts(stageDirectory);
    const held = Promise.withResolvers<void>();
    const done = Promise.withResolvers<void>();
    release = done.resolve;
    void navigator.locks.request(stagePrefix + stageName, () => {
      held.resolve();
      return done.promise;
    }).catch(held.reject);
    await held.promise;
  }
  const removeStage = async () => {
    try { await stageDirectory.removeEntry(stageName).catch(() => {}); }
    finally { release?.(); }
  };
  let stage: FileSystemFileHandle, writer: FileSystemWritableFileStream;
  try {
    stage = await stageDirectory.getFileHandle(stageName, { create: true });
    writer = await stage.createWritable();
  } catch (error) { await removeStage(); throw error; }
  let publication: Promise<string> | undefined;
  async function publish() {
    try {
      await writer.close();
      const source = await stage.getFile();
      const final = await reserveName(directory, name, exact);
      try {
        const out = await claimWriter(final);
        try { await source.stream().pipeTo(out); }
        finally { openWebFiles.delete(final); }
        target.handle = final;
        return final.name;
      } catch (error) {
        await removeEmpty(directory, final);
        throw error;
      }
    } finally { await removeStage(); }
  }
  return {
    write: (bytes: Uint8Array) => writer.write(new Uint8Array(bytes)),
    commit() { return publication ??= publish(); },
    async abort() {
      if (publication) { await publication.catch(() => {}); return; }
      try { await writer.abort(); } finally { await removeStage(); }
    },
  };
}

export const webFiles: FilePlatform<Blob, WebTarget> = {
  hash: () => new WebFileHash(),
  sizeHint(blob) { return blob.size; },
  async source(blob) {
    return {
      name: (blob as File).name ?? "file.bin", size: blob.size, mime: blob.type || undefined,
      async *chunks() {
        for (let i = 0; i < blob.size; i += DEFAULT_STREAM_CHUNK_SIZE) {
          if (activeBlobReads >= 16) throw new ConnektError("QUEUE_FULL", "Too many pending Blob reads");
          activeBlobReads++;
          let bytes: ArrayBuffer;
          try { bytes = await blob.slice(i, i + DEFAULT_STREAM_CHUNK_SIZE).arrayBuffer(); }
          finally { activeBlobReads--; }
          yield new Uint8Array(bytes);
        }
      },
    };
  },
  async sink(target, name, exact) {
    if (target.kind === "blob") {
      const chunks: Uint8Array<ArrayBuffer>[] = [];
      return {
        async write(bytes) {
          const copy = new Uint8Array(bytes.byteLength);
          copy.set(bytes);
          chunks.push(copy);
        },
        async commit() {
          target.blob = new Blob(chunks, { type: target.mime });
          chunks.length = 0;
          return name;
        },
        async abort() {
          chunks.length = 0;
          target.blob = undefined;
        },
      };
    }
    if (target.kind !== "file") return directorySink(target, name, exact);
    const handle = target.handle;
    if (!handle?.createWritable || !validFileName(handle.name)) {
      throw new ConnektError("DESTINATION_UNAVAILABLE", "Invalid destination");
    }
    const writer = await claimWriter(handle);
    let closing: Promise<void> | undefined;
    return {
      write: bytes => writer.write(new Uint8Array(bytes)),
      async commit() {
        try { closing = writer.close(); await closing; return handle.name; }
        finally { openWebFiles.delete(handle); }
      },
      async abort() {
        if (closing) {
          try { await closing; return; } catch { /* close failed */ }
        }
        try { await writer.abort(); }
        finally { openWebFiles.delete(handle); }
      },
    };
  },
};
