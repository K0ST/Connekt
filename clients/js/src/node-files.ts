import { createHash, randomUUID } from "node:crypto";
import type { BigIntStats, Stats } from "node:fs";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { link, lstat, mkdir, open, realpath, stat, unlink } from "node:fs/promises";
import { basename, join } from "node:path";
import { ConnektError, DEFAULT_STREAM_CHUNK_SIZE } from "./common.ts";
import { collisionFileName, validFileName, type FilePlatform } from "./files.ts";

type LocalPublish = (source: string, target: string, info: BigIntStats) => Promise<void>;

const execute = promisify(execFile);

export function sidecarPublisher(binary: string, cwd: string, env: NodeJS.ProcessEnv): LocalPublish {
  return async (source, target, info) => {
    const { stdout } = await execute(binary, ["--publish-node-temp", source, target,
      String(info.size), String(info.dev), String(info.ino)], { cwd, env, maxBuffer: 4096 });
    const code = stdout.trim();
    if (code !== "OK") throw Object.assign(new Error("Could not publish verified file"), { code });
  };
}

export function createNodeFiles(publish?: LocalPublish, hardLink = link): FilePlatform<string, string> {
  return {
    hash() {
      const hash = createHash("sha256");
      return { update: chunk => hash.update(chunk), digest: () => hash.digest("hex") };
    },
    async source(path) {
      const info = await stat(path);
      if (!info.isFile()) throw new ConnektError("INVALID_REQUEST", "Expected a regular file");
      const check = (current: Stats) => {
        if (!current.isFile() || current.dev !== info.dev || current.ino !== info.ino ||
            current.size !== info.size || current.mtimeMs !== info.mtimeMs) {
          throw new ConnektError("FILE_ERROR", "File changed during transfer");
        }
      };
      return {
        size: info.size, name: basename(path),
        async *chunks() {
          const handle = await open(path, "r");
          try {
            // An offer can stay open while the user chooses a destination. Never
            // send a replacement file that took the original source's name.
            check(await handle.stat());
            yield* handle.createReadStream({ highWaterMark: DEFAULT_STREAM_CHUNK_SIZE });
            check(await stat(path));
          } finally { await handle.close(); }
        },
      };
    },
    async sink(directory, name, exact) {
      await mkdir(directory, { recursive: true });
      const root = await realpath(directory);
      if (exact) {
        const target = join(root, name);
        let exists = false;
        try {
          await lstat(target);
          exists = true;
        } catch (err) {
          if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
        }
        if (exists) {
          throw new ConnektError("DESTINATION_UNAVAILABLE", "Target file already exists");
        }
      }
      const tmp = join(root, ".connekt-" + randomUUID() + ".part");
      const file = await open(tmp, "wx", 0o600);
      let closed = false;
      let published = false;
      const identity = await file.stat({ bigint: true });
      const removeOwnedTemp = async () => {
        const current = await lstat(tmp, { bigint: true }).catch(() => undefined);
        if (current?.isFile() && current.dev === identity.dev && current.ino === identity.ino) {
          await unlink(tmp).catch(() => {});
        }
      };
      const closeTemp = async () => {
        if (closed) return;
        closed = true;
        await file.close();
      };
      return {
        async write(bytes) {
          let offset = 0;
          while (offset < bytes.length) {
            const { bytesWritten } = await file.write(bytes, offset, bytes.length - offset);
            if (!bytesWritten) throw new Error("File write stalled");
            offset += bytesWritten;
          }
        },
        async commit() {
          await file.sync();
          const complete = await file.stat({ bigint: true });
          await closeTemp();
          let useNative = false;
          const maxAttempts = exact ? 1 : 10000;
          for (let n = 0; n < maxAttempts; n++) {
            const local = n ? collisionFileName(name, n) : name;
            if (!validFileName(local)) continue;
            const target = join(root, local);
            try {
              // Publishing must never expose a partial file or replace an existing entry.
              if (useNative) {
                // Most collisions can be skipped without spawning a helper.
                const existing = await lstat(target).catch((error: NodeJS.ErrnoException) => {
                  if (error.code !== "ENOENT") throw error;
                });
                if (existing) throw Object.assign(new Error("Target exists"), { code: "EEXIST" });
              } else {
                try {
                  await hardLink(tmp, target);
                } catch (error) {
                  const code = (error as NodeJS.ErrnoException).code;
                  if (!code || !["EXDEV", "ENOSYS", "ENOTSUP", "EOPNOTSUPP", "EPERM", "EACCES"].includes(code)) throw error;
                  if (!publish) {
                    if (code === "EPERM" || code === "EACCES") throw error;
                    throw new ConnektError("STORAGE_UNSUPPORTED", "This destination cannot publish files atomically");
                  }
                  useNative = true;
                }
              }
              if (useNative && publish) await publish(tmp, target, complete);
            } catch (error) {
              if (!exact && (error as NodeJS.ErrnoException).code === "EEXIST") continue;
              throw error;
            }
            published = true;
            if (!useNative) await removeOwnedTemp();
            return local;
          }
          throw new ConnektError("DESTINATION_UNAVAILABLE", exact ? "Target file already exists" : "Too many conflicting file names");
        },
        async abort() {
          try { await closeTemp(); } finally { if (!published) await removeOwnedTemp(); }
        },
      };
    },
  };
}

export const nodeFiles = createNodeFiles();
