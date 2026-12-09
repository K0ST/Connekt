import assert from "node:assert/strict";
import { fork } from "node:child_process";
import { once } from "node:events";
import { createHash, randomBytes } from "node:crypto";
import { mkdtemp, readFile, readdir, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test, { type TestContext } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { ConnektClient, type WebFileDestination } from "../src/client.ts";
import { ConnektError, Payload, Target, textEncoder } from "../src/common.ts";
import { HubControl } from "../src/control.ts";
import { collisionFileName, FileChannel, storageReason, validFileName, type FileProgress, type NativeFileSendArgs } from "../src/files.ts";
import { createNodeFiles, nodeFiles, sidecarPublisher } from "../src/node-files.ts";
import { resumeUpload } from "./fixtures/resumable-upload.mjs";
import { spawnDaemon } from "../src/sidecar.ts";
import { webFileHandler, webFiles } from "../src/web-files.ts";

function sha(data: Uint8Array) { return createHash("sha256").update(data).digest("hex"); }

async function waitUntil(check: () => boolean, timeoutMs = 5000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!check()) {
    if (Date.now() >= deadline) throw new Error("Timed out waiting for condition");
    await delay(10);
  }
}

async function waitFileRegistered(hub: HubControl, channel: string): Promise<void> {
  const wire = `__connekt.file.v1/${channel}`;
  await hub._waitForRegistration(wire, "request");
  await hub._waitForRegistration(wire, "stream");
}

async function setup(t: TestContext) {
  const dir = await mkdtemp(join(tmpdir(), "connekt-files-"));
  const hub = await spawnDaemon({
    binaryPath: fileURLToPath(new URL("../../../server/target/debug/connekt-hub", import.meta.url)),
    transports: ["lan"], enableBonjour: false, enableUdpDiscovery: false,
  });
  const clients = [0, 1].map(() => new ConnektClient({ advanced: { persistIdentity: false, autoReconnect: false } }));
  t.after(async () => {
    clients.forEach(client => client.disconnect());
    await hub.stop();
    await rm(dir, { recursive: true, force: true });
  });
  await Promise.all(clients.map(c => c.connect(hub.ready.device_ws_url)));
  const [a, b] = clients;
  await waitUntil(() => {
    const hubPeers = new Set(hub.client.peers.map(p => p.peer_id));
    const aPeers = new Set(a.peers.map(p => p.peer_id));
    const bPeers = new Set(b.peers.map(p => p.peer_id));
    return hubPeers.has(a.peerId) && hubPeers.has(b.peerId) && aPeers.has(b.peerId) && bPeers.has(a.peerId);
  });
  return { dir, hub: hub.client, url: hub.ready.device_ws_url, a, b };
}

function destination(name: string, slow = 0) {
  const parts: Uint8Array[] = [];
  let saved = false;
  const handle: WebFileDestination = {
    name,
    async createWritable() {
      return {
        async write(chunk: Uint8Array) {
          if (slow) await delay(slow);
          parts.push(chunk);
        },
        async close() { saved = true; },
        async abort() { parts.length = 0; },
      } as unknown as FileSystemWritableFileStream;
    },
  };
  return { handle, content: () => saved ? Buffer.concat(parts) : null };
}

test("a same-size replacement cannot leak its first chunk after the original offer", async t => {
  const dir = await mkdtemp(join(tmpdir(), "connekt-offer-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const path = join(dir, "source");
  await writeFile(path, "public");
  const file = await nodeFiles.source(path);
  await rename(path, path + ".old");
  await writeFile(path, "secret");
  await assert.rejects(file.chunks()[Symbol.asyncIterator]().next(), { code: "FILE_ERROR" });
});

test("managed Hub atomically publishes on a volume without hard links", async t => {
  const dir = await mkdtemp(join(tmpdir(), "connekt-local-publish-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const binary = fileURLToPath(new URL("../../../server/target/debug/connekt-hub", import.meta.url));
  const managed = await spawnDaemon({ binaryPath: binary, transports: ["lan"], enableBonjour: false, enableUdpDiscovery: false });
  t.after(() => managed.stop());
  assert.equal(managed.ready.local_file_publish_v1, true);
  assert.notEqual(managed.client._filePlatform, nodeFiles);
  assert.equal(new HubControl()._filePlatform, nodeFiles);
  const unsupported = async () => { throw Object.assign(new Error("No hard links"), { code: "ENOTSUP" }); };
  const files = createNodeFiles(sidecarPublisher(binary, process.cwd(), process.env), unsupported);
  await writeFile(join(dir,"photo.bin"), "keep");
  const sink = await files.sink(dir, "photo.bin", false);
  await sink.write(Buffer.from("complete"));
  assert.equal(await sink.commit(), "photo (1).bin");
  await sink.abort();
  assert.equal(await readFile(join(dir,"photo.bin"), "utf8"), "keep");
  assert.equal(await readFile(join(dir,"photo (1).bin"), "utf8"), "complete");
  const exact = await files.sink(dir, "race.bin", true);
  await exact.write(Buffer.from("loser"));
  await writeFile(join(dir, "race.bin"), "winner");
  await assert.rejects(exact.commit(), { code: "EEXIST" });
  await exact.abort();
  assert.equal(await readFile(join(dir,"race.bin"), "utf8"), "winner");
  const legacy = await createNodeFiles(undefined, unsupported).sink(dir, "old.bin", true);
  await legacy.write(Buffer.from("old"));
  await assert.rejects(legacy.commit(), { code: "STORAGE_UNSUPPORTED" });
  await legacy.abort();
  assert.deepEqual((await readdir(dir)).sort(), ["photo (1).bin","photo.bin","race.bin"]);
});

test("Web SHA-256 matches Node for segmented input and padding boundaries", () => {
  for (const n of [0, 1, 55, 56, 63, 64, 65, 127, 128, 65535, 65536, 65537, 1000000]) {
    const data = randomBytes(n);
    const hash = webFiles.hash();
    for (let i = 0; i < n; i += 37) hash.update(data.subarray(i, i + 37));
    assert.equal(hash.digest(), sha(data));
  }
});

test("portable names reject reserved devices, control characters and malformed Unicode", () => {
  for (const bad of ["", "\u3000", "trailing.", "trailing ", "prN.pdf", "NUL", "cOn.txt", "AUX",
    "com1", "Lpt9.tar.gz", "a\x00b", "a\x1fb", "a\x7fb", "a\x85b", "a\x9fb", "\ud800",
    "../escape", "x\\y", "C:drive", "\u6587".repeat(85) + "a"]) {
    assert.equal(validFileName(bad), false, JSON.stringify(bad));
  }
  for (const good of ["\u6587".repeat(85), "CONsole.txt", "COM0", "LPT10.dat", "\u{1f4be}.png"]) {
    assert.equal(validFileName(good), true, good);
  }
});

test("file IDs and attempts are nonblank and limited to 256 UTF-8 bytes", { timeout: 15000 }, async t => {
  const { hub, a } = await setup(t);
  const send = a.channel("identity"), wire = a.channel("__connekt.file.v1/identity");
  const maxId = "\u6587".repeat(85) + "a", maxAttempt = "\u{1f4be}".repeat(64);
  let offers = 0;
  hub.channel("identity").onFile(f => { offers++; f.reject("seen"); });
  await waitFileRegistered(hub, "identity");
  const offer = async (id: string, attempt: string) => (await wire.request(JSON.stringify({
    op: "offer", id, attempt, name: "sample", size: 0,
  }))).json<{status: string; reason: string}>();
  for (const bad of ["", "  ", "\u3000", "a".repeat(257), maxId + "b", maxAttempt + "a", "\ud800"]) {
    await assert.rejects(send.sendFile(new Blob([]), { id: bad }), { code: "INVALID_REQUEST" });
    assert.equal((await offer("id", bad)).status, "failed");
    assert.equal((await offer(bad, "attempt")).status, "failed");
  }
  assert.equal(offers, 0);
  assert.equal((await offer(maxId, maxAttempt)).reason, "seen");
  await assert.rejects(send.sendFile(new Blob([]), { id: maxId }), { code: "REJECTED" });
  assert.equal(offers, 2);
});

test("lost receipt retries never create a second copy while the saved ID is cached", { timeout: 15000 }, async t => {
  const { hub, a, b, dir } = await setup(t);
  const wire = a.channel("__connekt.file.v1/receipt");
  const meta = { id: "doc", attempt: "1" };
  let offers = 0;
  hub.channel("receipt").onFile(f => { offers++; return f.saveTo(dir); });
  await waitFileRegistered(hub, "receipt");
  const rpc = async (op: string, fields = {}) => (await wire.request(JSON.stringify({
    op, ...meta, ...fields,
  }))).json<{ status: string; name: string }>();
  assert.equal((await rpc("offer", { name: "a.txt", size: 3 })).status, "accepted");
  const stream = wire.openStream("pc", { ...meta, file: "1" });
  await stream.write("abc");
  stream.close();
  const commit = { size: 3, sha256: sha(Buffer.from("abc")) };
  let result;
  do { await delay(5); result = await rpc("commit", commit); }
  while (result.status === "receiving");
  assert.equal(result.status, "saved");
  assert.equal((await rpc("commit", { ...commit, size: 2 })).status, "failed");
  assert.equal((await rpc("commit", { ...commit, sha256: "0".repeat(64) })).status, "failed");
  assert.deepEqual(await rpc("commit", commit), result);
  const another = new File(["other"], "a.txt");
  await assert.rejects(a.channel("receipt").sendFile(another, { id: "doc" }), { code: "REJECTED" });
  assert.equal(offers, 1);
  assert.deepEqual(await readdir(dir), ["a.txt"]);
  const next = await a.channel("receipt").sendFile(another, { id: "other" });
  assert.equal(next.name, "a (1).txt");
  assert.equal(await readFile(join(dir, "a.txt"), "utf8"), "abc");
  assert.equal(await readFile(join(dir, next.name), "utf8"), "other");
  assert.equal((await b.channel("receipt").sendFile(another, { id: "doc" })).name, "a (2).txt");
  hub.channel("other").onFile(f => f.saveTo(dir));
  await waitFileRegistered(hub, "other");
  assert.equal((await a.channel("other").sendFile(another, { id: "doc" })).name, "a (3).txt");
});

test("real Hub exchanges files both ways, preserving business stream and request handlers", { timeout: 20000 }, async t => {
  const { hub, a, dir } = await setup(t);
  const pc = hub.channel("files"), web = a.channel("files");
  const data = randomBytes(1024 * 1024 + 3);
  await writeFile(join(dir, "sample.bin"), data);
  const sink = destination("chosen.bin");
  web.onFile(file => file.saveAs(sink.handle));
  const sub = pc.onFile(file => file.saveTo(dir));
  assert.throws(() => hub.channel("files").onFile(() => {}), /already registered/);
  pc.onRequest(req => req.payload);
  const normal = Promise.withResolvers<string>();
  pc.onStream(async stream => {
    for await (const chunk of stream) normal.resolve(chunk.text);
  });
  await waitFileRegistered(hub, "files");
  await hub._waitForRegistration("files", "request");
  await hub._waitForRegistration("files", "stream");
  const stages = new Set<string>();
  const [up, down] = await Promise.all([
    web.sendFile(new File([new Uint8Array(data)], "sample.bin"), {
      id: "upload", onProgress: p => stages.add(p.stage),
    }),
    pc.sendFileTo(a.peerId, join(dir, "sample.bin")),
    (async () => {
      assert.equal((await web.request("ping")).text, "ping");
      const stream = web.openStream();
      await stream.write("business");
      stream.close();
      assert.equal(await normal.promise, "business");
    })(),
  ]);
  assert.equal(up.id, "upload");
  assert.equal(up.sha256, sha(data));
  assert.equal(up.name, "sample (1).bin");
  assert.deepEqual(await readFile(join(dir, up.name)), data);
  assert.equal(down.name, "chosen.bin");
  assert.deepEqual(sink.content(), data);
  assert.deepEqual([...stages], ["queued", "sending", "confirming", "saved"]);
  const empty = await web.sendFile(new Blob([]), { name: "empty.bin" });
  assert.equal(empty.sha256, sha(Buffer.alloc(0)));
  sub.cancel();
  await assert.rejects(hub._waitForRegistration("__connekt.file.v1/files", "stream"), { code: "NO_HANDLER" });
  await assert.rejects(web.sendFile(new Blob([])), /handler|NO_HANDLER/i);
});

test("local Node Hub resumes a native upload after restarting the receiver and Hub processes", { timeout: 20000 }, async t => {
  const directory = await mkdtemp(join(tmpdir(), "connekt-restart-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const binary = fileURLToPath(new URL("../../../server/target/debug/connekt-hub", import.meta.url));
  async function startReceiver() {
    const child = fork(new URL("./fixtures/upload-receiver.mjs", import.meta.url), [binary, directory], {
      execArgv: ["--experimental-strip-types"], stdio: ["ignore", "ignore", "inherit", "ipc"],
    });
    const exited = once(child, "exit");
    const stop = async () => {
      if (child.connected) child.disconnect();
      assert.deepEqual(await exited, [0, null]);
    };
    t.after(stop);
    const [ready] = await Promise.race([once(child, "message"), exited.then(() => { throw new Error("Receiver exited before ready"); })]);
    assert.equal(ready.event, "ready");
    return { child, ready, stop };
  }
  const client = new ConnektClient({ advanced: { persistIdentity: false, autoReconnect: false } });
  t.after(() => client.disconnect());
  const first = await startReceiver();
  await client.connect(first.ready.url);
  let saved: Promise<any[]> | undefined;
  const data = await resumeUpload(client, async () => {
    client.disconnect();
    await first.stop();
    const second = await startReceiver();
    assert.notEqual(second.child.pid, first.child.pid);
    assert.notEqual(second.ready.hubPid, first.ready.hubPid);
    saved = once(second.child, "message");
    await client.connect(second.ready.url);
  });
  const [result] = await saved!;
  assert.equal(result.event, "saved");
  assert.equal(result.resumed, 65536);
  assert.equal(result.lan, data.length - 65536);
  assert.equal(result.finalStage, "saved");
  assert.equal(result.covered, data.length);
  assert.equal(result.receipt.sha256, sha(data));
  assert.deepEqual(await readFile(join(directory, "resumed.bin")), data);
});

test("separate recipients, mixed outcomes and a broadcast forwarded by the Hub", { timeout: 20000 }, async t => {
  const { hub, a, b, dir } = await setup(t);
  const pc = hub.channel("fanout"), first = a.channel("fanout"), second = b.channel("fanout");
  const bytes = randomBytes(65536 * 7 + 5);
  const path = join(dir, "source");
  await writeFile(path, bytes);
  const sink = destination("local", 5);
  first.onFile(f => f.reject("declined"));
  second.onFile(f => f.saveAs(sink.handle));
  pc.onFile(f => f.saveTo(dir));
  await waitFileRegistered(hub, "fanout");
  const results = await pc.sendFileTo([a.peerId, b.peerId, a.peerId, "missing"], path);
  assert.deepEqual(results.map(r => r.status), ["rejected", "saved", "failed"]);
  assert.deepEqual(sink.content(), bytes);
  assert.deepEqual((await first.broadcastFile(new Blob([]), { name: "zero" })).map(r => r.status), ["saved", "saved"]);
  await assert.rejects(first.sendFileTo([], new Blob([])), /INVALID_REQUEST/);
  await assert.rejects(first.sendFileTo("*", new Blob([])), /INVALID_REQUEST/);
  await assert.rejects(first.sendFile(new Blob([]), { name: "../escape" }), /INVALID_REQUEST/);
});

test("cancelling a queued or active file cleans up without overwriting existing files", { timeout: 20000 }, async t => {
  const { hub, a, dir } = await setup(t);
  const pc = hub.channel("queue"), web = a.channel("queue");
  const controller = new AbortController();
  const next = new AbortController();
  const file = new File([new Uint8Array(2 ** 20)], "x");
  const accepted = Promise.withResolvers<void>();
  const received = pc.onFile(f => f.saveTo(dir));
  await waitFileRegistered(hub, "queue");
  const task = web.sendFile(file, {
    signal: controller.signal,
    onProgress(p) { if (p.bytes >= 65536) accepted.resolve(); },
  });
  await accepted.promise;
  const queued = web.sendFile(file, { signal: next.signal });
  next.abort();
  await assert.rejects(queued, { code: "CANCELLED" });
  controller.abort();
  await assert.rejects(task, { code: "CANCELLED" });
  await writeFile(join(dir, "x"), "original");
  received.cancel();
  pc.onFile(f => f.saveTo(dir, { name: "x" }));
  // Registration and the next file offer travel over different sockets.
  // An acknowledged request on the control socket puts registration first.
  const ready = a.channel("receiver-ready").onRequest(() => "ready");
  assert.equal((await hub.channel("receiver-ready").requestTo(a.peerId, "")).text, "ready");
  ready.cancel();
  await assert.rejects(web.sendFile(file), { code: "DESTINATION_UNAVAILABLE" });
  assert.equal(await readFile(join(dir, "x"), "utf8"), "original");
  for (let i = 0; i < 100 && (await readdir(dir)).length > 1; ++i) await delay(10);
  assert.deepEqual(await readdir(dir), ["x"]);
});

test("corruption, forged stream metadata, and mismatched commit never publish a partial file", { timeout: 15000 }, async t => {
  const { hub, a, b, dir } = await setup(t);
  const receiver = new FileChannel(hub, "check", {
    ...nodeFiles,
    async sink(...args: Parameters<typeof nodeFiles.sink>) {
      const sink = await nodeFiles.sink(...args);
      return { ...sink, async abort() { await delay(40); await sink.abort(); } };
    },
  });
  receiver.receive(f => f.saveTo(dir, { maxBytes: 3 }));
  await waitFileRegistered(hub, "check");
  const ch = a.channel("__connekt.file.v1/check");
  const meta = { id: "id", attempt: "check-1" };
  const rpc = async (op: string, fields = {}) => (await ch.request(JSON.stringify({ op, ...meta, ...fields }))).json<{status:string}>();
  assert.equal((await rpc("offer", { name: "a", size: 3 })).status, "accepted");
  const spoof = b.channel("__connekt.file.v1/check").openStream("pc", { file: "1", ...meta });
  spoof.close();
  const stream = ch.openStream("pc", { file: "1", ...meta });
  await stream.write("123");
  stream.close();
  let result;
  do { await delay(10); result = await rpc("commit", { size: 3, sha256: "0".repeat(64) }); }
  while (result.status === "receiving");
  assert.equal(result.status, "failed");
  assert.deepEqual(await readdir(dir), []);
  await assert.rejects(a.channel("check").sendFile(new Blob(["abcd"])), { code: "REJECTED" });
});

test("one group recipient can cancel while the other saves the whole file", { timeout: 15000 }, async t => {
  const { hub, a, b, dir } = await setup(t);
  const source = join(dir, "photo");
  const data = randomBytes(1024 * 1024 + 7);
  await writeFile(source, data);
  const blockOne = Promise.withResolvers<void>();
  t.after(() => blockOne.resolve());
  const oneParts: Uint8Array[] = [];
  let oneSaved = false;
  let oneWritten = 0;
  const oneHandle: WebFileDestination = {
    name: "one",
    async createWritable() {
      return {
        async write(chunk: Uint8Array) {
          oneParts.push(chunk);
          oneWritten += chunk.byteLength;
          if (oneWritten >= 65536) await blockOne.promise;
        },
        async close() { oneSaved = true; },
        async abort() { oneParts.length = 0; blockOne.resolve(); },
      } as unknown as FileSystemWritableFileStream;
    },
  };
  const two = destination("two");
  a.channel("photos").onFile(f => f.saveAs(oneHandle));
  b.channel("photos").onFile(f => f.saveAs(two.handle));
  let cancelOne: (() => void) | undefined;
  const result = await hub.channel("photos").sendFileTo([a.peerId, b.peerId], source, {
    onProgress(p) {
      if (p.peerId !== a.peerId) return;
      if (p.stage === "queued") cancelOne = p.cancel;
      if (p.bytes >= 65536 && cancelOne) {
        const stop = cancelOne;
        cancelOne = undefined;
        stop();
      }
    },
  });
  blockOne.resolve();
  assert.deepEqual(result.map(r => r.status), ["cancelled", "saved"]);
  assert.equal(oneSaved, false);
  assert.deepEqual(two.content(), data);
});

test("queued callbacks can cancel one target and a full queue accepts no more work", { timeout: 15000 }, async t => {
  const { hub, a, dir } = await setup(t);
  const path = join(dir, "data");
  await writeFile(path, "abc");
  const source = hub.channel("queue");
  const controller = new AbortController();
  const release = Promise.withResolvers<void>();
  a.channel("queue").onFile(async f => { await release.promise; f.reject(); });
  const sends = Array.from({ length: 65 }, () =>
    assert.rejects(source.sendFileTo(a.peerId, path, { signal: controller.signal }), { code: "CANCELLED" }));
  await assert.rejects(source.sendFileTo(a.peerId, path), { code: "QUEUE_FULL" });
  const [cancelled] = await source.sendFileTo([a.peerId], path, { onProgress: p => p.cancel() });
  assert.equal(cancelled.status, "cancelled");
  controller.abort();
  release.resolve();
  await Promise.all(sends);
});

test("a lost receipt or a stuck close never reports saved or locks the next transfer", { timeout: 15000 }, async t => {
  const { hub, a, dir } = await setup(t);
  const path = join(dir, "unknown");
  await writeFile(path, "abc");
  const closing = Promise.withResolvers<void>();
  const finish = Promise.withResolvers<void>();
  const stuck = {
    name: "delay",
    async createWritable() {
      return {
        async write() {},
        async close() { closing.resolve(); await finish.promise; },
        async abort() {},
      } as unknown as FileSystemWritableFileStream;
    },
  };
  const channel = a.channel("receipt");
  const pc = hub.channel("receipt");
  const listener = channel.onFile(f => f.saveAs(stuck));
  const send = pc.sendFileTo([a.peerId], path, { timeoutMs: 2000 });
  await closing.promise;
  listener.cancel();
  assert.equal((await send)[0].status, "unconfirmed");
  const normal = destination("new");
  channel.onFile(f => f.saveAs(normal.handle));
  assert.equal((await pc.sendFileTo(a.peerId, path)).sha256, sha(Buffer.from("abc")));
  finish.resolve();
  assert.equal(normal.content()?.toString(), "abc");
  assert.equal(await readFile(path, "utf8"), "abc");
});

test("offer metadata is bounded, snapshotted and independent of internal stream fields", { timeout: 15000 }, async t => {
  const { hub, a, b, dir } = await setup(t);
  const path = join(dir, "meta.bin");
  await writeFile(path, "abc");
  const channel = hub.channel("meta");
  const meta = { projectId: "10086", usage: "avatar", note: "\u6765\u81ea\u7535\u8111 \u{1F4F7}", id: "app-id", attempt: "app-attempt", file: "app-file" };
  const expected = { ...meta };
  const seen: unknown[] = [];
  const sinks = [destination("a"), destination("b")];
  for (const [i, client] of [a, b].entries()) {
    client.channel("meta").onFile(async file => {
      assert.notEqual(file.id, meta.id);
      assert.equal(Object.isFrozen(file.meta), true);
      seen.push(file.meta);
      if (file.meta.usage !== "avatar") return file.reject("Not an avatar");
      const handle = await file.saveAs(sinks[i].handle, { maxBytes: 3 });
      assert.equal(handle, sinks[i].handle);
    });
  }
  const sending = channel.broadcastFile(path, {
    meta, onProgress(p) { if (p.stage === "queued") meta.projectId = "changed"; },
  });
  assert.deepEqual((await sending).map(r => r.status), ["saved", "saved"]);
  assert.deepEqual(seen, [expected, expected]);
  for (const sink of sinks) assert.equal(sink.content()?.toString(), "abc");
  await assert.rejects(channel.sendFileTo(a.peerId, path), { code: "REJECTED" });
  assert.deepEqual(seen[2], {});

  const up = a.channel("meta");
  let count = 0;
  channel.onFile(file => {
    count++;
    assert.deepEqual(file.meta, { a: "\u00e9".repeat(4092) });
    return file.saveTo(dir);
  });
  await waitFileRegistered(hub, "meta");
  await up.sendFile(new Blob(["abc"]), { meta: { a: "\u00e9".repeat(4092) } });
  const wire = a.channel("__connekt.file.v1/meta");
  for (const invalid of [true, null, [], { nested: {} }, { numeric: 12 }, { a: "\ud800" }, { "\udc00": "x" }, { a: "\u00e9".repeat(4093) }]) {
    await assert.rejects(up.sendFile(new Blob([]), { meta: invalid as unknown as Record<string, string> }), { code: "INVALID_REQUEST" });
    const response = await wire.request(JSON.stringify({
      op: "offer", id: "test", attempt: crypto.randomUUID(), name: "x", size: 0, meta: invalid,
    }));
    assert(["failed", "rejected"].includes(response.json<{status:string}>().status));
  }
  const large = "\u00e9".repeat(8192);
  await assert.rejects(up.sendFile(new Blob([]), { mime: large }), { code: "INVALID_REQUEST" });
  const denied = await wire.request(JSON.stringify({
    op: "offer", id: "large", attempt: "one", name: "x", mime: large,
  }));
  assert.equal(denied.json<{status:string}>().status, "failed");
  assert.equal(count, 1);
});

test("Web destination errors retain safe codes locally and at the sender", { timeout: 15000 }, async t => {
  const { hub, a, dir } = await setup(t);
  const path = join(dir, "storage.bin");
  await writeFile(path, Buffer.alloc(512 * 1024 + 17));
  const channel = a.channel("storage");
  for (const [failure, code, step] of [
    ["NotAllowedError", "PERMISSION_DENIED", "open"],
    ["QuotaExceededError", "INSUFFICIENT_STORAGE", "write"],
    ["NotFoundError", "DESTINATION_UNAVAILABLE", "close"],
    ["NotSupportedError", "STORAGE_UNSUPPORTED", "open"],
    ["", "STORAGE_UNSUPPORTED", "private"],
  ]) {
    let aborted = false;
    const fail = () => { throw new DOMException("secret-path", failure); };
    const handle = {
      name: "private.bin",
      async createWritable() {
        if (step === "open") fail();
        return {
          async write() { if (step === "write") fail(); },
          async close() { if (step === "close") fail(); },
          async abort() { aborted = true; },
        } as unknown as FileSystemWritableFileStream;
      },
    };
    const local = Promise.withResolvers<unknown>();
    const sub = channel.onFile(async file => {
      try { await (step === "private" ? file.save() : file.saveAs(handle)); local.resolve(null); }
      catch (error) { local.resolve(error); }
    });
    const [result] = await hub.channel("storage").sendFileTo([a.peerId], path);
    assert.equal(result.status, "failed");
    assert.equal(result.error.code, code);
    assert.doesNotMatch(result.error.message, /secret-path/);
    assert.equal((await local.promise as {code:string}).code, code);
    if (step === "write" || step === "close") assert(aborted);
    sub.cancel();
  }
});

test("an early stream cancellation preserves a confirmed file storage error", async () => {
  const commands: string[] = [];
  const wire = {
    async requestTo(_peer: string, data: string) {
      const { op } = JSON.parse(data);
      commands.push(op);
      return Payload.json(op === "offer" ? { status: "accepted", window: 65536 } :
        { status: "failed", reason: "INSUFFICIENT_STORAGE" });
    },
    openStream: () => ({
      async write() { throw new ConnektError("STREAM_CANCELLED", "Stream closed by receiver"); },
      close() {}, abort() {},
    }),
    onRequest() { throw new Error("Sender only"); },
    onStream() { throw new Error("Sender only"); },
  };
  const channel = new FileChannel({ peers: [], channel: () => wire }, "files", webFiles);
  await assert.rejects(channel.send("phone", new Blob(["data"])), { code: "INSUFFICIENT_STORAGE" });
  assert.deepEqual(commands, ["offer", "progress", "cancel"]);
});

test("maxBytes enforces known and streaming sizes and ignores a remote path", { timeout: 15000 }, async t => {
  const { hub, a, dir } = await setup(t);
  const ch = a.channel("__connekt.file.v1/limits");
  const inbox = hub.channel("limits");
  const file = { id: "bounded", attempt: "one" };
  const ask = async (op: string, fields = {}) =>
    (await ch.request(JSON.stringify({ op, ...file, ...fields }))).json<{status:string}>();
  inbox.onFile(f => f.saveTo(dir, { maxBytes: 3 }));
  await waitFileRegistered(hub, "limits");
  assert.equal((await ask("offer", { name: "sample", size: null, meta: { path: "../leak" } })).status, "accepted");
  const s = ch.openStream("pc", { ...file, file: "1" });
  await s.write("1234");
  s.close();
  let done;
  do { await delay(5); done = await ask("progress"); } while (done.status === "receiving");
  assert.equal(done.status, "failed");
  for (let i = 0; i < 100 && (await readdir(dir)).length; ++i) await delay(10);
  assert.deepEqual(await readdir(dir), []);
  const send = a.channel("limits");
  await assert.rejects(send.sendFile(new Blob(["1234"])), { code: "REJECTED" });
  assert.equal((await send.sendFile(new Blob(["123"]))).size, 3);
});

test("receiver onProgress.cancel() during confirming does not abort or corrupt commit", async () => {
  let reqHandler: ((req: { src: string; text: string }) => Promise<string>) | undefined;
  let streamHandler: ((stream: unknown) => Promise<void>) | undefined;
  const wire = {
    requestTo() { throw new Error("Receiver only"); },
    openStream() { throw new Error("Receiver only"); },
    onRequest(h: (req: { src: string; text: string }) => Promise<string>) {
      reqHandler = h;
      return { cancel() {} };
    },
    onStream(h: (stream: unknown) => Promise<void>) {
      streamHandler = h;
      return { cancel() {} };
    },
  };
  let aborted = false;
  let committed = false;
  const finishCommit = Promise.withResolvers<string>();
  const platform = {
    ...webFiles,
    async sink() {
      return {
        async write() {},
        async commit() {
          const name = await finishCommit.promise;
          committed = true;
          return name;
        },
        async abort() { aborted = true; },
      };
    },
  };
  const channel = new FileChannel({ peers: [], channel: () => wire as never }, "confirm-guard", platform as never);
  const stages: string[] = [];
  let savedSendingCancel: (() => void) | undefined;
  let receiptPromise: Promise<{ name: string; size: number; sha256: string }> | undefined;
  const sub = channel.receive(file => {
    receiptPromise = file.saveTo({} as never, {
      onProgress(p) {
        stages.push(p.stage);
        if (p.stage === "sending") savedSendingCancel = p.cancel;
        if (p.stage === "confirming") {
          p.cancel();
          savedSendingCancel?.();
        }
      },
    });
    return receiptPromise;
  });

  const rpc = async (body: Record<string, unknown>) =>
    JSON.parse(await reqHandler!({ src: "peer-1", text: JSON.stringify({ id: "f1", attempt: "a1", ...body }) }));

  const offered = await rpc({ op: "offer", name: "doc.txt", size: 3 });
  assert.equal(offered.status, "accepted");

  const payload = Buffer.from("abc");
  await streamHandler!({
    src: "peer-1",
    meta: { file: "1", id: "f1", attempt: "a1" },
    reject() {},
    cancel() {},
    async *[Symbol.asyncIterator]() {
      yield { size: payload.length, bytes: new Uint8Array(payload) };
    },
  });

  const commitPromise = rpc({ op: "commit", size: 3, sha256: sha(payload) });
  await delay(10);
  // Also invoke previously captured sending cancel while commit is in flight.
  savedSendingCancel?.();
  finishCommit.resolve("doc.txt");

  const committedReply = await commitPromise;
  assert.equal(committedReply.status, "saved");
  assert.equal(committedReply.name, "doc.txt");
  assert.equal(committed, true);
  assert.equal(aborted, false);
  const receipt = await receiptPromise!;
  assert.equal(receipt.name, "doc.txt");
  assert.equal(receipt.sha256, sha(payload));
  assert.deepEqual(stages, ["sending", "sending", "confirming", "saved"]);
  sub.cancel();
});

test("receiver idle timer refreshes upon saveTo acceptance", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let reqHandler: ((req: { src: string; text: string }) => Promise<string>) | undefined;
  let streamHandler: ((stream: unknown) => Promise<void>) | undefined;
  const wire = {
    requestTo() { throw new Error("Receiver only"); },
    openStream() { throw new Error("Receiver only"); },
    onRequest(h: (req: { src: string; text: string }) => Promise<string>) {
      reqHandler = h;
      return { cancel() {} };
    },
    onStream(h: (stream: unknown) => Promise<void>) {
      streamHandler = h;
      return { cancel() {} };
    },
  };
  const platform = {
    ...webFiles,
    async sink() {
      return {
        async write() {},
        async commit() { return "picked.txt"; },
        async abort() {},
      };
    },
  };
  const channel = new FileChannel({ peers: [], channel: () => wire as never }, "idle-refresh", platform as never);
  const pickPath = Promise.withResolvers<void>();
  let receiptPromise: Promise<{ name: string; size: number; sha256: string }> | undefined;
  const sub = channel.receive(async file => {
    await pickPath.promise;
    receiptPromise = file.saveTo({} as never);
    return receiptPromise;
  });

  const rpc = async (body: Record<string, unknown>) =>
    JSON.parse(await reqHandler!({ src: "peer-1", text: JSON.stringify({ id: "f-idle", attempt: "a1", ...body }) }));

  const offerPromise = rpc({ op: "offer", name: "picked.txt", size: 3 });
  // Simulate user taking 25s to pick a save path (within 30s offer window).
  await Promise.resolve();
  t.mock.timers.tick(25_000);
  pickPath.resolve();
  const offered = await offerPromise;
  assert.equal(offered.status, "accepted");

  // Advance another 20s (45s total since offer, but only 20s since saveTo acceptance).
  // Without refreshing the timer on saveTo acceptance, this would have timed out at 30s.
  t.mock.timers.tick(20_000);

  const payload = Buffer.from("xyz");
  await streamHandler!({
    src: "peer-1",
    meta: { file: "1", id: "f-idle", attempt: "a1" },
    reject() {},
    cancel() {},
    async *[Symbol.asyncIterator]() {
      yield { size: payload.length, bytes: new Uint8Array(payload) };
    },
  });

  const saved = await rpc({ op: "commit", size: 3, sha256: sha(payload) });
  assert.equal(saved.status, "saved");
  assert.equal((await receiptPromise!).name, "picked.txt");
  sub.cancel();
});

test("sender preserves explicit cancelled and queue-full replies during commit", async () => {
  for (const [reply, expectedCode] of [
    [{ status: "cancelled", reason: "Receiver cancelled" }, "CANCELLED"],
    [{ status: "failed", reason: "QUEUE_FULL" }, "QUEUE_FULL"],
  ] as const) {
    const wire = {
      async requestTo(_peer: string, data: string) {
        const { op } = JSON.parse(data);
        if (op === "offer") return Payload.json({ status: "accepted", window: 65536 });
        if (op === "commit") return Payload.json(reply);
        return Payload.json({ status: "cancelled" });
      },
      openStream: () => ({
        async write() {},
        close() {},
        abort() {},
      }),
      onRequest() { throw new Error("Sender only"); },
      onStream() { throw new Error("Sender only"); },
    };
    const channel = new FileChannel({ peers: [], channel: () => wire }, "commit-cancel", webFiles);
    await assert.rejects(channel.send("phone", new Blob(["hello"])), { code: expectedCode });
  }

  // Local sender abort during commit still produces CONFIRMATION_UNKNOWN.
  const controller = new AbortController();
  const wire = {
    async requestTo(_peer: string, data: string) {
      const { op } = JSON.parse(data);
      if (op === "offer") return Payload.json({ status: "accepted", window: 65536 });
      if (op === "commit") {
        controller.abort();
        await delay(50);
        return Payload.json({ status: "unknown" });
      }
      return Payload.json({ status: "cancelled" });
    },
    openStream: () => ({
      async write() {},
      close() {},
      abort() {},
    }),
    onRequest() { throw new Error("Sender only"); },
    onStream() { throw new Error("Sender only"); },
  };
  const channel = new FileChannel({ peers: [], channel: () => wire }, "commit-abort", webFiles);
  await assert.rejects(channel.send("phone", new Blob(["hello"]), { signal: controller.signal }), {
    code: "CONFIRMATION_UNKNOWN",
  });
});

test("Web saveAsBlob works without navigator.storage/isSecureContext and verifies SHA-256 and maxBytes", async () => {
  const savedIsSecureContext = Object.getOwnPropertyDescriptor(globalThis, "isSecureContext");
  Object.defineProperty(globalThis, "isSecureContext", { value: false, configurable: true, writable: true });
  try {
    let reqHandler: ((req: { src: string; text: string }) => Promise<string>) | undefined;
    let streamHandler: ((stream: unknown) => Promise<void>) | undefined;
    const wire = {
      requestTo() { throw new Error("Receiver only"); },
      openStream() { throw new Error("Receiver only"); },
      onRequest(h: (req: { src: string; text: string }) => Promise<string>) {
        reqHandler = h;
        return { cancel() {} };
      },
      onStream(h: (stream: unknown) => Promise<void>) {
        streamHandler = h;
        return { cancel() {} };
      },
    };
    const channel = new FileChannel({ peers: [], channel: () => wire as never }, "blob-rx", webFiles);

    // 1. Happy path: receives verified Blob with declared MIME type and progress callbacks.
    const stages: string[] = [];
    let blobPromise: Promise<Blob> | undefined;
    let sub = channel.receive(webFileHandler(file => {
      blobPromise = file.saveAsBlob({
        maxBytes: 1024,
        onProgress: p => stages.push(p.stage),
      });
      return blobPromise;
    }));
    const rpc = async (body: Record<string, unknown>) =>
      JSON.parse(await reqHandler!({ src: "pc", text: JSON.stringify(body) }));
    const data = randomBytes(256);
    assert.equal((await rpc({
      op: "offer", id: "b1", attempt: "a1", name: "photo.png", size: data.length, mime: "image/png",
    })).status, "accepted");
    await streamHandler!({
      src: "pc",
      meta: { file: "1", id: "b1", attempt: "a1" },
      reject() {},
      cancel() {},
      async *[Symbol.asyncIterator]() {
        yield { size: 100, bytes: data.subarray(0, 100) };
        yield { size: data.length - 100, bytes: data.subarray(100) };
      },
    });
    const saved = await rpc({ op: "commit", id: "b1", attempt: "a1", size: data.length, sha256: sha(data) });
    assert.equal(saved.status, "saved");
    assert.equal(saved.name, "photo.png");
    const blob = await blobPromise!;
    assert.equal(blob.type, "image/png");
    assert.deepEqual(new Uint8Array(await blob.arrayBuffer()), new Uint8Array(data));
    assert.equal(stages[0], "sending");
    assert.equal(stages[stages.length - 1], "saved");
    sub.cancel();

    // 2. SHA-256 mismatch rejects saveAsBlob and never resolves a Blob.
    let badHashPromise: Promise<Blob> | undefined;
    sub = channel.receive(webFileHandler(file => {
      badHashPromise = file.saveAsBlob({ maxBytes: 1024 });
      return badHashPromise;
    }));
    assert.equal((await rpc({
      op: "offer", id: "b2", attempt: "a2", name: "corrupt.bin", size: 4,
    })).status, "accepted");
    await streamHandler!({
      src: "pc",
      meta: { file: "1", id: "b2", attempt: "a2" },
      reject() {},
      cancel() {},
      async *[Symbol.asyncIterator]() {
        yield { size: 4, bytes: new Uint8Array([1, 2, 3, 4]) };
      },
    });
    const badCommit = await rpc({ op: "commit", id: "b2", attempt: "a2", size: 4, sha256: "0".repeat(64) });
    assert.equal(badCommit.status, "failed");
    await assert.rejects(badHashPromise!, { code: "FILE_ERROR" });
    sub.cancel();

    // 3. maxBytes rejects oversized offers before any chunks arrive.
    let overLimitPromise: Promise<Blob> | undefined;
    sub = channel.receive(webFileHandler(file => {
      overLimitPromise = file.saveAsBlob({ maxBytes: 3 });
      return overLimitPromise;
    }));
    const rejected = await rpc({ op: "offer", id: "b3", attempt: "a3", name: "big.bin", size: 4 });
    assert.equal(rejected.status, "rejected");
    await assert.rejects(overLimitPromise!, { code: "FILE_ERROR" });
    sub.cancel();
  } finally {
    if (savedIsSecureContext) {
      Object.defineProperty(globalThis, "isSecureContext", savedIsSecureContext);
    } else {
      delete (globalThis as Record<string, unknown>).isSecureContext;
    }
  }
});

test("Node collision rename of a 255-byte filename stays <= 255 UTF-8 bytes and passes validFileName", async t => {
  const dir = await mkdtemp(join(tmpdir(), "connekt-maxname-"));
  t.after(() => rm(dir, { recursive: true, force: true }));

  const cases = [
    "a".repeat(251) + ".txt",
    "a".repeat(255),
    "\u6587".repeat(85),
    "\u{1f4be}".repeat(62) + ".png",
    "x." + "b".repeat(253),
  ];
  for (const original of cases) {
    assert.equal(validFileName(original), true);
    assert(textEncoder.encode(original).length <= 255);
    const renamed1 = collisionFileName(original, 1);
    const renamed9999 = collisionFileName(original, 9999);
    for (const candidate of [renamed1, renamed9999]) {
      assert.equal(validFileName(candidate), true, `invalid candidate: ${candidate}`);
      assert(textEncoder.encode(candidate).length <= 255, `exceeded 255 bytes: ${textEncoder.encode(candidate).length}`);
      assert.notEqual(candidate, original);
    }
  }

  // End-to-end nodeFiles.sink collision rename on disk for a 255-byte filename.
  const maxName = "a".repeat(251) + ".txt";
  await writeFile(join(dir, maxName), "first");
  const sink = await nodeFiles.sink(dir, maxName, false);
  await sink.write(Buffer.from("second"));
  const committed = await sink.commit();
  assert.equal(validFileName(committed), true);
  assert(textEncoder.encode(committed).length <= 255);
  assert.notEqual(committed, maxName);
  assert.equal(await readFile(join(dir, maxName), "utf8"), "first");
  assert.equal(await readFile(join(dir, committed), "utf8"), "second");

  // Exact name pre-check fails before any bytes are written or temp files created.
  await assert.rejects(nodeFiles.sink(dir, maxName, true), { code: "DESTINATION_UNAVAILABLE" });
  const entries = await readdir(dir);
  assert.equal(entries.some(e => e.endsWith(".part")), false);
});

test("JS broadcast() validates invalid meta and options even when 0 peers are online", async () => {
  const wire = {
    requestTo() { throw new Error("Should not send"); },
    openStream() { throw new Error("Should not open stream"); },
    onRequest() { return { cancel() {} }; },
    onStream() { return { cancel() {} }; },
  };
  const channel = new FileChannel({ peers: [], channel: () => wire }, "bcast-validate", webFiles);
  for (const badMeta of [null, [], { nested: {} }, { a: 123 }, { a: "\u00e9".repeat(4093) }]) {
    await assert.rejects(
      channel.broadcast(new Blob(["hi"]), { meta: badMeta as unknown as Record<string, string> }),
      { code: "INVALID_REQUEST" },
    );
  }
  await assert.rejects(channel.broadcast(new Blob(["hi"]), { id: "" }), { code: "INVALID_REQUEST" });
  await assert.rejects(channel.broadcast(new Blob(["hi"]), { timeoutMs: 0 }), { code: "INVALID_REQUEST" });
  await assert.rejects(channel.broadcast(new Blob(["hi"]), { maxBytesPerSec: -1 }), { code: "INVALID_REQUEST" });
  await assert.rejects(channel.broadcast(new Blob(["hi"]), { name: "../escape" }), { code: "INVALID_REQUEST" });
  assert.deepEqual(await channel.broadcast(new Blob(["hi"])), []);
});

test("storageReason() maps ENOSYS and EXDEV to STORAGE_UNSUPPORTED", () => {
  assert.equal(storageReason({ code: "ENOSYS" }, "FILE_ERROR"), "STORAGE_UNSUPPORTED");
  assert.equal(storageReason({ code: "EXDEV" }, "FILE_ERROR"), "STORAGE_UNSUPPORTED");
  assert.equal(storageReason({ code: "ENOTSUP" }, "FILE_ERROR"), "STORAGE_UNSUPPORTED");
  assert.equal(storageReason({ code: "EOPNOTSUPP" }, "FILE_ERROR"), "STORAGE_UNSUPPORTED");
  assert.equal(storageReason({ name: "NotSupportedError" }, "FILE_ERROR"), "STORAGE_UNSUPPORTED");
});

test("Web saveAs requests an exclusive replacement writer and sender resolves Target.PC to lan", async () => {
  let receivedOpts: unknown;
  const handle: WebFileDestination = {
    name: "standard.txt",
    async createWritable(opts) {
      receivedOpts = opts;
      return {
        async write() {},
        async close() {},
        async abort() {},
      } as unknown as FileSystemWritableFileStream;
    },
  };
  const sink = await webFiles.sink({ kind: "file", handle }, "standard.txt", false);
  await sink.write(new Uint8Array([65]));
  await sink.commit();
  assert.deepEqual(receivedOpts, { keepExistingData: false, mode: "exclusive" });

  // Web sender sending to Target.PC resolves path group to "lan" (not "single").
  const seenGroups = new Set<string>();
  const payload = new Uint8Array([1, 2, 3, 4]);
  const wire = {
    async requestTo(_peer: string, data: string) {
      const msg = JSON.parse(data);
      if (msg.op === "offer") return Payload.json({ status: "accepted", window: 65536 });
      if (msg.op === "commit") {
        return Payload.json({ status: "saved", id: msg.id, name: "f.bin", size: msg.size, sha256: msg.sha256 });
      }
      return Payload.json({ status: "receiving", bytes: payload.length });
    },
    openStream: () => ({ async write() {}, close() {}, abort() {} }),
    onRequest() { return { cancel() {} }; },
    onStream() { return { cancel() {} }; },
  };
  const channel = new FileChannel({ peerId: "web:1", peers: [], channel: () => wire }, "pc-group", webFiles);
  await channel.send(Target.PC, new Blob([payload]), {
    name: "f.bin",
    onProgress(p) {
      for (const k of Object.keys(p.byPath)) seenGroups.add(k);
    },
  });
  assert.deepEqual([...seenGroups], ["lan"]);
});

test("FileChannel delegates string paths to native sidecar and falls back on FORBIDDEN", async t => {
  const dir = await mkdtemp(join(tmpdir(), "connekt-native-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const path = join(dir, "sample.bin");
  await writeFile(path, "hello");

  // 1. Native delegation forwards options and progress.
  let capturedArgs: NativeFileSendArgs | undefined;
  const nativeProgress: FileProgress[] = [];
  const nativeChannel = new FileChannel(
    {
      peers: [],
      channel: () => ({
        requestTo() { throw new Error("Should not use JS v1 wire when native succeeds"); },
        openStream() { throw new Error("Should not use JS v1 wire when native succeeds"); },
        onRequest() { return { cancel() {} }; },
        onStream() { return { cancel() {} }; },
      }),
      canSendFileNative: () => true,
      async sendFileNative(args, onProgress) {
        capturedArgs = args;
        onProgress?.({
          peerId: args.dst,
          stage: "sending",
          bytes: 5,
          totalBytes: 5,
          resumedBytes: 2,
          byPath: { usb: { bytes: 3, bytesPerSec: 1000 } },
          segments: [{ start: 0, end: 2, transport: "usb", state: "resumed" }],
          cancel() {},
        });
        return { id: args.id ?? "x", name: "sample.bin", size: 5, sha256: sha(Buffer.from("hello")) };
      },
    },
    "assets",
    nodeFiles,
  );
  const receipt = await nativeChannel.send("phone-1", path, {
    maxBytesPerSec: 500_000,
    onProgress: p => nativeProgress.push(p),
  });
  assert.equal(receipt.size, 5);
  assert.equal(capturedArgs?.ch, "assets");
  assert.equal(capturedArgs?.dst, "phone-1");
  assert.equal(capturedArgs?.maxBytesPerSec, 500_000);
  assert.equal(nativeProgress.some(p => p.resumedBytes === 2 && p.byPath.usb?.bytes === 3), true);

  // 2. FORBIDDEN from native transparently falls back to JS v1 wire.
  let usedJsWire = false;
  const fallbackWire = {
    async requestTo(_peer: string, data: string) {
      usedJsWire = true;
      const msg = JSON.parse(data);
      if (msg.op === "offer") return Payload.json({ status: "accepted", window: 65536 });
      if (msg.op === "commit") {
        return Payload.json({ status: "saved", id: msg.id, name: "sample.bin", size: msg.size, sha256: msg.sha256 });
      }
      return Payload.json({ status: "receiving", bytes: 5 });
    },
    openStream: () => ({ async write() {}, close() {}, abort() {} }),
    onRequest() { return { cancel() {} }; },
    onStream() { return { cancel() {} }; },
  };
  const fallbackChannel = new FileChannel(
    {
      peers: [],
      channel: () => fallbackWire,
      canSendFileNative: () => true,
      async sendFileNative() {
        throw new ConnektError("FORBIDDEN", "Remote control client cannot use file_send");
      },
    },
    "assets",
    nodeFiles,
  );
  const fallbackReceipt = await fallbackChannel.send("phone-1", path);
  assert.equal(usedJsWire, true);
  assert.equal(fallbackReceipt.sha256, sha(Buffer.from("hello")));
});

test("local native receiver negotiates, decides once and releases a pending save on disconnect", async t => {
  const outgoing: Record<string, unknown>[] = [];
  let socket: Socket, support = true;
  class Socket extends EventTarget {
    static OPEN = 1;
    readyState = Socket.OPEN;
    constructor() {
      super();
      socket = this;
      queueMicrotask(() => this.event({ event: "peer_list", peers: [], native_file_receive: support }));
    }
    event(msg: object) { this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(msg) })); }
    send(raw: string) { outgoing.push(JSON.parse(raw)); }
    close() { this.readyState = 3; }
  }
  const original = globalThis.WebSocket;
  globalThis.WebSocket = Socket as unknown as typeof WebSocket;
  t.after(() => { globalThis.WebSocket = original; });
  const hub = new HubControl();
  const saves: Promise<unknown>[] = [], progress: FileProgress[] = [];
  const sub = hub.channel("upload").onFile(file => {
    if (file.id === "decline") return file.reject("Skipped");
    const save = file.saveTo("relative-inbox", { name: "final.bin", maxBytes: 15, onProgress: file.id === "interrupted" ? undefined : p => progress.push(p) });
    saves.push(save);
    return save;
  });
  t.after(() => hub.close());
  const latest = (action: string) => outgoing.filter(msg => msg.action === action).at(-1);
  await hub.connect();
  assert.equal(latest("register_stream")?.native_file_receive, true);
  const offer = { event: "file_offer", ch: "upload", name: "sample.bin", src: "phone", size: 10, meta: {} };
  socket!.event({ ...offer, call_id: "a", id: "first" });
  await delay(0);
  assert.deepEqual(latest("file_decide"), { action: "file_decide", call_id: "a", directory: join(process.cwd(), "relative-inbox"),
    name: "final.bin", max_bytes: 15 });
  socket!.event({ event: "file_receive_progress", call_id: "a", bytes: 8, total_bytes: 10, resumed_bytes: 2,
    stage: "sending", by_path: { usb: { bytes: 4, bytes_per_sec: 20 }, lan: { bytes: 2, bytes_per_sec: 10 } } });
  assert.equal(progress[0].resumedBytes, 2);
  assert.equal(progress[0].byPath.usb.bytesPerSec, 20);
  progress[0].cancel();
  assert.deepEqual(latest("file_receive_cancel"), { action: "file_receive_cancel", call_id: "a" });
  const receipt = { id: "first", name: "final.bin", size: 10, sha256: "0".repeat(64) };
  socket!.event({ event: "file_receive_result", call_id: "a", ok: true, receipt });
  assert.deepEqual(await saves[0], receipt);
  socket!.event({ ...offer, call_id: "b", id: "decline" });
  await delay(0);
  assert.deepEqual(latest("file_decide"), { action: "file_decide", call_id: "b", reason: "Skipped" });
  socket!.event({ ...offer, call_id: "c", id: "interrupted" });
  await delay(0);
  assert.equal(latest("file_decide")?.progress, false);
  hub.close();
  await assert.rejects(saves[1], { code: "PEER_OFFLINE" });
  support = false;
  await hub.connect();
  assert.equal(latest("register_stream")?.native_file_receive, undefined);
  sub.cancel();
  assert.ok(latest("unregister_stream"));
});

test("native file_receive progress.cancel() is idempotent, no-op in confirming/saved/settled, and never throws after WS close", async t => {
  const outgoing: Record<string, unknown>[] = [];
  let socket: Socket;
  let throwOnSend = false;
  class Socket extends EventTarget {
    static OPEN = 1;
    readyState = Socket.OPEN;
    constructor() {
      super();
      socket = this;
      queueMicrotask(() => this.event({ event: "peer_list", peers: [], native_file_receive: true }));
    }
    event(msg: object) { this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(msg) })); }
    send(raw: string) {
      if (throwOnSend) throw new Error("socket write race");
      outgoing.push(JSON.parse(raw));
    }
    close() { this.readyState = 3; }
  }
  const original = globalThis.WebSocket;
  globalThis.WebSocket = Socket as unknown as typeof WebSocket;
  t.after(() => { globalThis.WebSocket = original; });

  const hub = new HubControl();
  t.after(() => hub.close());
  const progressByCall = new Map<string, FileProgress[]>();
  const saves = new Map<string, Promise<unknown>>();
  hub.channel("rx").onFile(file => {
    const list: FileProgress[] = [];
    progressByCall.set(file.id, list);
    const p = file.saveTo("inbox", { onProgress: ev => list.push(ev) });
    saves.set(file.id, p);
    return p;
  });
  await hub.connect();

  const cancelCount = (callId: string) =>
    outgoing.filter(m => m.action === "file_receive_cancel" && m.call_id === callId).length;

  // 1. Retained progress.cancel() is idempotent during sending.
  const baseOffer = { event: "file_offer", ch: "rx", name: "a.bin", src: "phone", size: 10, meta: {} };
  socket!.event({ ...baseOffer, call_id: "c1", id: "id1" });
  await delay(0);
  socket!.event({ event: "file_receive_progress", call_id: "c1", stage: "sending", bytes: 4, total_bytes: 10 });
  const p1 = progressByCall.get("id1")![0];
  p1.cancel();
  p1.cancel();
  assert.equal(cancelCount("c1"), 1);
  socket!.event({ event: "file_receive_result", call_id: "c1", ok: false, err_code: "STREAM_CANCELLED", err_msg: "cancelled" });
  await assert.rejects(saves.get("id1")!, { code: "CANCELLED" });
  // Calling again after settlement is a silent no-op.
  p1.cancel();
  assert.equal(cancelCount("c1"), 1);

  // 2. Retained sending progress.cancel() and confirming/saved cancel() are silent no-ops once confirming/saved.
  socket!.event({ ...baseOffer, call_id: "c2", id: "id2" });
  await delay(0);
  socket!.event({ event: "file_receive_progress", call_id: "c2", stage: "sending", bytes: 10, total_bytes: null });
  socket!.event({ event: "file_receive_progress", call_id: "c2", stage: "confirming", bytes: 10 });
  socket!.event({ event: "file_receive_progress", call_id: "c2", stage: "saved", bytes: 10, total_bytes: 10 });
  const list2 = progressByCall.get("id2")!;
  assert.equal(list2[0].totalBytes, null);
  assert.equal(list2[1].totalBytes, null);
  assert.equal(list2[2].totalBytes, 10);
  for (const ev of list2) ev.cancel();
  assert.equal(cancelCount("c2"), 0);
  const receipt = { id: "id2", name: "a.bin", size: 10, sha256: "f".repeat(64) };
  socket!.event({ event: "file_receive_result", call_id: "c2", ok: true, receipt });
  assert.deepEqual(await saves.get("id2")!, receipt);
  list2[0].cancel();
  assert.equal(cancelCount("c2"), 0);

  // 3. Calling retained progress.cancel() when WS throws or after hub.close() never throws PEER_OFFLINE.
  socket!.event({ ...baseOffer, call_id: "c3", id: "id3" });
  await delay(0);
  socket!.event({ event: "file_receive_progress", call_id: "c3", stage: "sending", bytes: 2, total_bytes: 10 });
  const p3 = progressByCall.get("id3")![0];
  throwOnSend = true;
  assert.doesNotThrow(() => p3.cancel());
  throwOnSend = false;

  socket!.event({ ...baseOffer, call_id: "c4", id: "id4" });
  await delay(0);
  socket!.event({ event: "file_receive_progress", call_id: "c4", stage: "sending", bytes: 2, total_bytes: 10 });
  const p4 = progressByCall.get("id4")![0];
  socket!.readyState = 3;
  assert.doesNotThrow(() => p4.cancel());
  hub.close();
  assert.doesNotThrow(() => p4.cancel());
  await assert.rejects(saves.get("id3")!, { code: "PEER_OFFLINE" });
  await assert.rejects(saves.get("id4")!, { code: "PEER_OFFLINE" });
});

test("native file_receive_result maps error codes consistently and file_progress handles null/omitted total_bytes", async t => {
  let socket: Socket;
  class Socket extends EventTarget {
    static OPEN = 1;
    readyState = Socket.OPEN;
    constructor() {
      super();
      socket = this;
      queueMicrotask(() => this.event({ event: "peer_list", peers: [], native_file_receive: true }));
    }
    event(msg: object) { this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(msg) })); }
    send(_raw: string) {}
    close() { this.readyState = 3; }
  }
  const original = globalThis.WebSocket;
  globalThis.WebSocket = Socket as unknown as typeof WebSocket;
  t.after(() => { globalThis.WebSocket = original; });

  const hub = new HubControl();
  t.after(() => hub.close());
  const saves = new Map<string, Promise<unknown>>();
  hub.channel("rx").onFile(file => {
    const p = file.saveTo("inbox");
    saves.set(file.id, p);
    return p;
  });
  await hub.connect();

  const cases: Array<[string | undefined, string]> = [
    ["STREAM_REJECTED", "REJECTED"],
    ["REJECTED", "REJECTED"],
    ["STREAM_CANCELLED", "CANCELLED"],
    ["CANCELLED", "CANCELLED"],
    ["PERMISSION_DENIED", "PERMISSION_DENIED"],
    [undefined, "FILE_ERROR"],
  ];
  for (let i = 0; i < cases.length; i++) {
    const [wireCode, expectedCode] = cases[i];
    const callId = `err-${i}`;
    const id = `f-${i}`;
    socket!.event({ event: "file_offer", ch: "rx", call_id: callId, id, src: "phone", name: "a.bin", size: 5, meta: {} });
    await delay(0);
    socket!.event({
      event: "file_receive_result",
      call_id: callId,
      ok: false,
      ...(wireCode !== undefined ? { err_code: wireCode } : {}),
      err_msg: "failed",
    });
    await assert.rejects(saves.get(id)!, { code: expectedCode });
  }

  // Verify native file_progress also handles total_bytes: null, omitted, and 0 cleanly.
  const sendProgress: FileProgress[] = [];
  const sendPromise = hub.sendFileNative({ dst: "phone", ch: "rx", path: "a.bin" }, p => sendProgress.push(p));
  // Grab call_id from internal pendingFileSends.
  const callId = [...(hub as unknown as { pendingFileSends: Map<string, unknown> }).pendingFileSends.keys()][0];
  socket!.event({ event: "file_progress", call_id: callId, stage: "sending", bytes: 10, total_bytes: null });
  socket!.event({ event: "file_progress", call_id: callId, stage: "sending", bytes: 20 });
  socket!.event({ event: "file_progress", call_id: callId, stage: "sending", bytes: 0, total_bytes: 0 });
  assert.deepEqual(sendProgress.map(p => p.totalBytes), [null, null, 0]);
  socket!.event({ event: "file_send_result", call_id: callId, ok: false, err_code: "STREAM_REJECTED", err_msg: "no" });
  await assert.rejects(sendPromise, { code: "REJECTED" });
});

test("HubControl.sendFileNative maps wire protocol events, cancel(), and rejects non-loopback URLs", async () => {
  const remote = new HubControl({ baseUrl: "http://192.168.1.50:9527" });
  assert.equal(remote.canSendFileNative(), false);

  const origWebSocket = globalThis.WebSocket;
  const sentFrames: Record<string, unknown>[] = [];
  let activeSocket: MockControlSocket | null = null;

  class MockControlSocket {
    static readonly CONNECTING = 0;
    static readonly OPEN = 1;
    static readonly CLOSING = 2;
    static readonly CLOSED = 3;
    readyState = MockControlSocket.OPEN;
    binaryType = "arraybuffer";
    listeners = new Map<string, Set<(ev: unknown) => void>>();

    constructor(_url: string) {
      activeSocket = this;
      queueMicrotask(() => {
        this.emit("open", {});
        this.emit("message", { data: JSON.stringify({ event: "peer_list", peers: [] }) });
      });
    }
    addEventListener(type: string, fn: (ev: unknown) => void) {
      let set = this.listeners.get(type);
      if (!set) { set = new Set(); this.listeners.set(type, set); }
      set.add(fn);
    }
    emit(type: string, ev: unknown) {
      for (const fn of this.listeners.get(type) ?? []) fn(ev);
    }
    send(data: string) {
      sentFrames.push(JSON.parse(data) as Record<string, unknown>);
    }
    close() {
      this.readyState = MockControlSocket.CLOSED;
    }
  }

  globalThis.WebSocket = MockControlSocket as unknown as typeof WebSocket;
  try {
    const control = new HubControl({ baseUrl: "http://127.0.0.1:9527" });
    await control.connect();
    assert.equal(control.canSendFileNative(), true);

    const progressEvents: FileProgress[] = [];
    const sendPromise = control.sendFileNative(
      {
        dst: "phone-a",
        ch: "photos",
        path: "/tmp/demo.jpg",
        id: "f-native-1",
        name: "demo.jpg",
        mime: "image/jpeg",
        meta: { album: "trip" },
        timeoutMs: 12000,
        maxBytesPerSec: 250000,
      },
      p => progressEvents.push(p),
    );

    const sendReq = sentFrames.find(f => f.action === "file_send");
    assert(sendReq, "expected file_send frame");
    const callId = String(sendReq.call_id);
    assert.equal(sendReq.dst, "phone-a");
    assert.equal(sendReq.ch, "photos");
    assert.equal(sendReq.id, "f-native-1");
    assert.equal(sendReq.name, "demo.jpg");
    assert.equal(sendReq.mime, "image/jpeg");
    assert.deepEqual(sendReq.meta, { album: "trip" });
    assert.equal(sendReq.timeout_ms, 12000);
    assert.equal(sendReq.max_bytes_per_sec, 250000);

    activeSocket!.emit("message", {
      data: JSON.stringify({
        event: "file_progress",
        call_id: callId,
        peer_id: "phone-a",
        stage: "sending",
        bytes: 4096,
        total_bytes: 8192,
        resumed_bytes: 1024,
        by_path: {
          usb: { bytes: 2048, bytes_per_sec: 120000 },
          lan: { bytes: 1024, bytes_per_sec: 60000 },
        },
        segments: [
          { start: 0, end: 1024, transport: "usb", state: "resumed" },
          { start: 1024, end: 3072, transport: "usb", state: "done" },
        ],
      }),
    });

    assert.equal(progressEvents.length, 1);
    assert.equal(progressEvents[0].peerId, "phone-a");
    assert.equal(progressEvents[0].stage, "sending");
    assert.equal(progressEvents[0].bytes, 4096);
    assert.equal(progressEvents[0].totalBytes, 8192);
    assert.equal(progressEvents[0].resumedBytes, 1024);
    assert.deepEqual(progressEvents[0].byPath, {
      usb: { bytes: 2048, bytesPerSec: 120000 },
      lan: { bytes: 1024, bytesPerSec: 60000 },
    });
    assert.equal(progressEvents[0].segments.length, 2);

    // Calling cancel() sends file_cancel with matching call_id.
    progressEvents[0].cancel();
    const cancelReq = sentFrames.find(f => f.action === "file_cancel");
    assert.equal(cancelReq?.call_id, callId);

    // Resolving file_send_result completes the promise.
    activeSocket!.emit("message", {
      data: JSON.stringify({
        event: "file_send_result",
        call_id: callId,
        ok: true,
        receipt: { id: "f-native-1", name: "demo.jpg", size: 8192, sha256: "a".repeat(64) },
      }),
    });
    const receipt = await sendPromise;
    assert.deepEqual(receipt, { id: "f-native-1", name: "demo.jpg", size: 8192, sha256: "a".repeat(64) });
    control.close();
  } finally {
    globalThis.WebSocket = origWebSocket;
  }
});

test("native cancel has a deadline, preserves an unknown result, and ignores unrelated channel conflicts", async () => {
  const hub = new HubControl();
  const frames: Record<string, unknown>[] = [];
  const internals = hub as unknown as { connected: boolean; ws: object; handleServerEvent(msg: object): void; pendingFileSends: Map<string, unknown> };
  internals.connected = true;
  internals.ws = { readyState: WebSocket.OPEN, send(raw: string) { frames.push(JSON.parse(raw)); } };
  const stop = new AbortController();
  const pending = hub.sendFileNative({ dst: "phone", ch: "images", path: "test.bin" }, undefined, stop.signal);
  internals.handleServerEvent({event: "error", err_code: "INVALID_REQUEST", err_msg: "Request channel already registered: file_send", conflicting_requests: ["file_send"]});
  stop.abort();
  await assert.rejects(pending, { code: "CONFIRMATION_UNKNOWN" });
  assert.deepEqual(frames.map(f => f.action), ["file_send", "file_cancel"]);
  assert.equal(internals.pendingFileSends.size, 0);
});

test("a blocked Blob read releases the send slot on abort", async t => {
  const { a, b } = await setup(t);
  b.channel("read").onFile(f => f.saveAsBlob());
  const entered = Promise.withResolvers<void>(), release = Promise.withResolvers<void>();
  class Slow extends Blob {
    override slice(...args: Parameters<Blob["slice"]>) {
      const part = super.slice(...args);
      const read = part.arrayBuffer.bind(part);
      part.arrayBuffer = async () => { entered.resolve(); await release.promise; return read(); };
      return part;
    }
  }
  const stop = new AbortController();
  try {
    const first = a.channel("read").sendFileTo(b.peerId, new Slow(["slow"]), {signal: stop.signal});
    await entered.promise;
    stop.abort();
    await assert.rejects(first, {code: "CANCELLED"});
    const receipt = await a.channel("read").sendFileTo(b.peerId, new Blob(["next"]), {timeoutMs: 1000});
    assert.equal(receipt.size, 4);
  } finally { release.resolve(); }
});

test("rate-limited file sends honor a rate smaller than one stream block", async t => {
  const { a, b } = await setup(t);
  b.channel("paced").onFile(f => f.saveAsBlob());
  const start = performance.now();
  const receipt = await a.channel("paced").sendFileTo(b.peerId, new Blob([new Uint8Array(2048)]), {maxBytesPerSec: 2048});
  assert.equal(receipt.size, 2048);
  assert.ok(performance.now() - start >= 950);
});

test("an opted-in small file can finish during a large file to the same peer", {timeout: 15000}, async t => {
  const { url } = await setup(t);
  const sender = new ConnektClient({advanced: {persistIdentity: false, concurrentSmallFiles: true}});
  const receiver = new ConnektClient({advanced: {persistIdentity: false, concurrentSmallFiles: true}});
  const writing = Promise.withResolvers<void>(), release = Promise.withResolvers<void>();
  t.after(() => { release.resolve(); sender.disconnect(); receiver.disconnect(); });
  await Promise.all([sender.connect(url), receiver.connect(url)]);
  const sink = destination("large.bin");
  const original = sink.handle.createWritable.bind(sink.handle);
  sink.handle.createWritable = async opts => {
    const writer = await original(opts);
    const write = writer.write.bind(writer);
    writer.write = async part => { writing.resolve(); await release.promise; await write(part); };
    return writer;
  };
  receiver.channel("bulk").onFile(f => f.saveAs(sink.handle));
  receiver.channel("small").onFile(f => f.saveAsBlob());
  const big = sender.channel("bulk").sendFileTo(receiver.peerId, new Blob([new Uint8Array(512 * 1024)]), {name: "large.bin"});
  try {
    await writing.promise;
    const small = await sender.channel("small").sendFileTo(receiver.peerId, new Blob([new Uint8Array(65536)]),
      {name: "short.bin", timeoutMs: 200});
    assert.equal(small.size, 65536);
  } finally { release.resolve(); await big; }
});
