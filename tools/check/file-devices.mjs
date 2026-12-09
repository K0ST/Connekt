// Two USB phones, or one selected USB + Wi-Fi fixture with --links. No global Wi-Fi,
// ADB or USB switch. Only the fixture's registered transports are toggled.
import assert from "node:assert/strict";
import { createHash, randomBytes, randomUUID } from "node:crypto";
import { execFile } from "node:child_process";
import { createReadStream } from "node:fs";
import { mkdir, mkdtemp, open, readFile, rm, writeFile } from "node:fs/promises";
import { pathEvidence, lanProxy } from "./lan-paths.mjs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";
import { spawnDaemon } from "../../clients/js/hub/dist/sidecar.js";
import { ConnektError } from "../../clients/js/hub/dist/common.js";
import { FileChannel } from "../../clients/js/hub/dist/files.js";
import { nodeFiles } from "../../clients/js/hub/dist/node-files.js";
import { adb, androidDevices, command, mapping, waitFor } from "./device-lab.mjs";

const linksOnly = process.argv.includes("--links");
const duplexOnly = !linksOnly && process.env.DUPLEX_ONLY === "1";
const checkSingleton = process.argv.includes("--singleton");
if (linksOnly) assert(process.env.ANDROID_SERIAL, "Set ANDROID_SERIAL for the single-phone USB + Wi-Fi check");
const serials = linksOnly ? [process.env.ANDROID_SERIAL]
  : androidDevices(command("adb", "devices", "-l"), process.env.ANDROIDS?.split(","));
if (linksOnly) {
  const devices = command("adb", "devices", "-l").split("\n").map(line => line.trim().split(/\s+/));
  assert(devices.some(([id, state, ...meta]) => id === serials[0] && state === "device" &&
    meta.some(value => value.startsWith("usb:"))), "Select a wired ADB device; wireless ADB does not exercise USB");
}
const port = 39161;
const pkg = "dev.mobra.connekt.filelab";
const run = randomUUID().slice(0, 8);
const MiB = 1024 * 1024;
const count = linksOnly ? 4 : Number(process.env.FILE_MIB ?? 32);
assert(Number.isInteger(count) && count >= 1 && count <= 1024);
for (const serial of serials) {
  assert(!mapping(adb(serial, "reverse", "--list"), port), "File Lab port in use");
  assert(adb(serial, "shell", "pm", "path", pkg).startsWith("package:"), "Install file-lab-debug.apk first");
}
const dir = await mkdtemp(join(tmpdir(), "connekt-device-"));
const path = join(dir, run + ".bin");
const digest = createHash("sha256");
const uploadDigests = serials.map(() => createHash("sha256"));
const data = Buffer.from(Array.from({ length: 65536 }, (_, i) => i & 255));
const file = await open(path, "wx");
try {
  for (let i = 0; i < count * 16; i++) {
    data.writeUInt32BE(i);
    data[4] = 0x50;
    await file.writeFile(data);
    digest.update(data);
    for (const [j, hash] of uploadDigests.entries()) {
      data[4] = 160 + j;
      hash.update(data);
    }
  }
} finally { await file.close(); }
const expected = digest.digest("hex");
const uploads = uploadDigests.map(h => h.digest("hex"));
const appId = linksOnly ? randomUUID() : pkg;
const daemon = await spawnDaemon({
  transports: ["usb", "lan"],
  // The proxy is a plain WS fixture. USB auto-enrollment correctly forbids a paired
  // client returning over plain WS, so keep this run separate from pairing tests.
  pairing: { mode: "optional", methods: ["code"], dir: join(dir, "pairing") },
  startupTimeoutMs: 30_000,
  binaryPath: process.env.FILE_HUB_BINARY ?? "server/target/debug/connekt-hub", appId,
  adbReversePort: port, token: randomUUID(),
  listen: "0.0.0.0:0", enableBonjour: false, enableUdpDiscovery: false,
});
let main;
const pc = daemon.client;
const files = pc.channel("lab.files");
const serialOf = new Map();
const rpc = async (id, payload, timeout = 10000) =>
  (await pc.channel("lab.control").requestTo(id, JSON.stringify(payload), timeout)).json();
const check = (receipt, hash = expected) => {
  assert.equal(receipt.sha256, hash, JSON.stringify(receipt));
  assert.equal(receipt.size, count * MiB);
};
const verifyLocal = async (name, wanted = expected) => {
  assert.match(name, /^[a-zA-Z0-9_. ()-]+$/);
  const h = createHash("sha256");
  for await (const chunk of createReadStream(join(dir, name))) h.update(chunk);
  assert.equal(h.digest("hex"), wanted);
};
const verifyPhone = (id, name, folder = "test-inbox", wanted = expected) => {
  assert.match(name, /^[a-zA-Z0-9_. ()-]+$/);
  const output = adb(serialOf.get(id), "shell", "run-as", pkg, "sha256sum", "'files/" + folder + "/" + name + "'");
  assert.equal(output.split(/\s+/)[0], wanted);
};
const state = async (id, predicate, label) => waitFor(label, async () => {
  const current = (await pc.refreshPeers()).find(p => p.peer_id === id);
  if (current && predicate(current)) {
    console.log(label, current.model, current.active_transport, current.transports);
    return current;
  }
}, 25000);
const transport = async (id, options) => {
  const reply = await rpc(id, { op: "transport", ...options });
  assert.equal(reply.status, "ok", JSON.stringify(reply));
};
const stamp = () => Math.round(performance.now());

// A delays its decision. Cancel a second file that is actually waiting behind
// it, while B downloads, uploads and responds to requests.
async function queuedCancellation(a, b, source, wanted, uploadName) {
  const held = run + "-waiting.bin";
  const skipped = run + "-skip.bin";
  const next = run + "-next.bin";
  assert.equal((await rpc(a, { op: "configure", delayMs: 5000 })).status, "ok");
  let accepted = false;
  const first = files.sendFileTo([a], source, {
    name: held, onProgress(p) { if (p.stage === "sending") accepted = true; }
  });
  await waitFor("A received the first offer", async () => (await rpc(a, { op: "last" })).name === held);
  assert.equal((await rpc(a, { op: "configure" })).status, "ok");
  const abort = new AbortController();
  const stages = [];
  const queued = files.sendFileTo([a], source, {
    name: skipped, signal: abort.signal, onProgress(p) { stages.push(p.stage); }
  });
  const following = files.sendFileTo([a], source, { name: next });
  const [down, up, ping] = await Promise.all([
    files.sendFileTo(b, source, { name: next }),
    rpc(b, { op: "send", name: uploadName, to: "pc" }),
    rpc(b, { op: "ping" })
  ]);
  abort.abort();
  assert.equal((await queued)[0].status, "cancelled");
  assert.deepEqual(stages, ["queued"]);
  assert.equal(ping.status, "ok");
  assert.equal(down.sha256, wanted);
  assert.equal(up.sha256, wanted);
  verifyPhone(b, next, "test-inbox", wanted);
  await verifyLocal(up.name, wanted);
  assert(!accepted, "B must finish while A is still deciding");
  for (const result of [await first, await following]) {
    assert.equal(result[0].status, "saved");
    verifyPhone(a, result[0].receipt.name, "test-inbox", wanted);
  }
  assert(!(await rpc(a, { op: "list" })).names.includes(skipped));
  console.log("PASS queued cancellation, independent duplex, ping and next file");
}

// Drop only A's final, successful replies at the caller. The actual offer, stream,
// disk write and receipt queries still run through the Hub and both phones.
async function lostReceipt(a, b, source, wanted) {
  const attempts = new Set();
  let dropped = 0;
  const endpoint = {
    channel(name) {
      const wire = pc.channel(name);
      return {
        openStream: wire.openStream.bind(wire),
        async requestTo(peer, body, timeout) {
          const reply = await wire.requestTo(peer, body, timeout);
          const request = JSON.parse(body);
          if (peer === a && request.op === "commit" && reply.json().status === "saved") {
            attempts.add(request.attempt);
            dropped++;
            await delay(150);
            throw new ConnektError("TIMEOUT", "Test dropped a valid receipt");
          }
          return reply;
        }
      };
    }
  };
  const id = run + "-receipt";
  const name = id + ".bin";
  const channel = new FileChannel(endpoint, "lab.files", nodeFiles);
  const results = await channel.send([a, b], source, { id, name, timeoutMs: 2000 });
  assert.deepEqual(results.map(r => r.status), ["unconfirmed", "saved"]);
  assert(dropped > 1 && attempts.size === 1, "Expected a repeat query for the same attempt");
  assert.equal(results[1].receipt.sha256, wanted);
  await assert.rejects(files.sendFileTo(a, source, { id, name }), { code: "REJECTED" });
  for (const peer of [a, b]) {
    const copies = (await rpc(peer, { op: "list" })).names.filter(n => n.startsWith(id));
    assert.deepEqual(copies, [name]);
    verifyPhone(peer, name, "test-inbox", wanted);
  }
  assert.equal(createHash("sha256").update(await readFile(source)).digest("hex"), wanted);
  console.log("PASS lost receipt, repeat queries", dropped, "one verified copy per phone");
}

// Remove only the first fixture's USB transport, then withhold its LAN connection
// beyond the session grace period. Test the other phone before A becomes offline.
async function expiredRecipient(a, b, small, wanted) {
  const name = run + "-outage.bin";
  // Keep B's transfer shorter than the 10 s grace period even when FILE_MIB
  // was raised for the separate throughput test.
  const sample = randomBytes(8 * MiB);
  const hash = createHash("sha256").update(sample).digest("hex");
  const source = join(dir, name);
  await writeFile(source, sample);
  const listed = async () => (await rpc(a, { op: "list" })).names.filter(n => !n.startsWith(".connekt-resume-")).sort();
  const before = await listed();
  await transport(a, { usb: false });
  await state(a, p => p.active_transport === "lan" && !p.transports.includes("adb"), "A on LAN alone");
  let cutAt, savedAt;
  try {
    const sending = files.sendFileTo([a, b], source, {
      name,
      onProgress({ peerId, stage, bytes }) {
        if (peerId === b && stage === "saved") savedAt = stamp();
        if (peerId === a && !cutAt && stage === "sending" && bytes >= 65536) {
          cutAt = stamp();
          main.pause();
        }
      },
    });
    const observe = async () => {
      await state(a, p => p.transports.length === 0, "A suspended");
      assert.equal((await rpc(b, { op: "ping" })).status, "ok");
      await waitFor("B saved while A was disconnected", () => savedAt);
      assert(cutAt && savedAt >= cutAt);
      await state(a, p => p.transports.length === 0, "B completed during A's grace period");
      verifyPhone(b, name, "test-inbox", hash);
      assert.equal((await rpc(b, { op: "ping" })).status, "ok");
      await waitFor("A expired", async () => !(await pc.refreshPeers()).some(p => p.peer_id === a));
    };
    const [results] = await Promise.all([sending, observe()]);
    assert.deepEqual(results.map(r => r.status), ["failed", "saved"]);
    assert.equal(results[1].receipt.size, sample.length);
    assert.equal(results[1].receipt.sha256, hash);
    console.log("PASS long outage, B saved after", savedAt - cutAt, "ms, A expired after", stamp() - cutAt, "ms");
  } finally {
    main.resume();
  }
  await state(a, p => p.active_transport === "lan", "A reconnected");
  const reconnectedAt = stamp();
  await waitFor("A removed incomplete file", async () =>
    !(await listed()).some(n => n.endsWith(".part") && !before.includes(n)), 5000);
  assert.deepEqual(await listed(), before);
  console.log("PASS no partial file published after reconnect, checked in", stamp() - reconnectedAt, "ms");
  // A resumable transfer may retain private checkpoints after a network failure.
  // Complete the same file instead of leaving checkpoints on the test device.
  const retried = await files.sendFileTo(a, source, { name });
  assert.equal(retried.name, name);
  verifyPhone(a, name, "test-inbox", hash);
  await transport(a, { usb: true });
  await state(a, p => p.active_transport === "adb", "A back on USB");
  const next = await files.sendFileTo(a, small, { name: run + "-recovered.bin" });
  verifyPhone(a, next.name, "test-inbox", wanted);
  console.log("PASS no partial file, A accepted the next transfer");
}

async function checkPhoneUpload(a, mode, name, size, digest) {
  const destination = join(dir, "upload-" + mode);
  await mkdir(destination);
  const saved = Promise.withResolvers();
  const paths = pathEvidence();
  const subscription = files.onFile(async file => {
    if (file.src !== a || file.name !== name || file.size !== size) return file.reject();
    try {
      saved.resolve(await file.saveTo(destination, { maxBytes: size, onProgress: p => paths.observe(p) }));
    } catch (error) {
      saved.reject(error);
    }
  });
  const limited = mode === "dual-slow-wifi";
  let deadline;
  try {
    await files.waitForRegistration("file");
    if (limited) main.limitUpload(2 * MiB);
    const started = stamp();
    deadline = setTimeout(() => saved.reject(new Error("Timed out waiting for upload publication")), 120000);
    const [sent, received] = await Promise.all([rpc(a, { op: "send", name, to: "pc" }, 120000), saved.promise]);
    const elapsedMs = stamp() - started;
    for (const receipt of [sent, received]) {
      assert.equal(receipt.name, name);
      assert.equal(receipt.size, size);
      assert.equal(receipt.sha256, digest);
    }
    const hash = createHash("sha256");
    for await (const chunk of createReadStream(join(destination, name))) hash.update(chunk);
    assert.equal(hash.digest("hex"), digest);
    const actual = paths.verify(limited ? "dual" : mode, size);
    const phone = await rpc(a, { op: "path-stats", direction: "send" });
    assert.equal(phone.name, name);
    assert.equal(phone.stage, "saved");
    assert.deepEqual({ usb: phone.usb, lan: phone.lan, resumed: phone.resumed }, actual);
    console.log("UPLOAD_PATH_BENCH", JSON.stringify({
      mode, peerId: a, bytes: size, elapsedMs, MiBps: +(size / MiB * 1000 / elapsedMs).toFixed(2),
      wifiUploadCapBps: limited ? 2 * MiB : 0, ...actual, sha256: digest,
    }));
  } finally {
    main.limitUpload(0);
    clearTimeout(deadline);
    subscription.cancel();
  }
}

// Compare the same bytes and app process across real ADB and Wi-Fi.
async function testPhysicalPaths(a) {
  const sample = randomBytes(16 * MiB);
  const sha256 = createHash("sha256").update(sample).digest("hex");
  const source = join(dir, run + "-paths-source.bin");
  await writeFile(source, sample);
  const dual = p => p.transports.includes("adb") && p.transports.includes("lan");
  await state(a, dual, "ADB and Wi-Fi connected");
  const serial = serialOf.get(a);
  const pid = adb(serial, "shell", "pidof", pkg);
  assert.match(pid, /^\d+$/);
  const exec = promisify(execFile);
  const rssKiB = async () => {
    const { stdout } = await exec("adb", ["-s", serial, "shell", "run-as", pkg, "cat", "/proc/" + pid + "/status"],
      { timeout: 5000 });
    const rss = /^VmRSS:\s+(\d+)\s+kB$/m.exec(stdout);
    assert(rss, "Cannot read RSS from the File Lab process");
    return Number(rss[1]);
  };
  for (const mode of ["dual", "usb", "lan", "dual-slow-wifi"]) {
    if (mode === "usb") {
      main.pause();
      await state(a, p => p.transports.length === 1 && p.transports[0] === "adb", "USB only");
    } else if (mode === "lan") {
      main.resume();
      await state(a, dual, "Wi-Fi restored");
      await transport(a, { usb: false });
      await state(a, p => p.transports.length === 1 && p.transports[0] === "lan", "Wi-Fi only");
    } else if (mode === "dual-slow-wifi") {
      await transport(a, { usb: true });
      await state(a, dual, "both paths available again");
      main.limitDownload(2 * MiB);
    }
    const name = run + "-" + mode + ".bin";
    const stats = pathEvidence();
    const beforeRSSKiB = await rssKiB();
    const start = stamp();
    let transferring = true;
    const latency = [];
    const sending = files.sendFileTo(a, source, { name, onProgress: p => stats.observe(p) })
      .then(receipt => ({ receipt, elapsedMs: stamp() - start }))
      .finally(() => { transferring = false; });
    const ping = async () => {
      do {
        const began = stamp();
        assert.equal((await rpc(a, { op: "ping" })).status, "ok");
        latency.push(stamp() - began);
        if (transferring) await delay(50);
      } while (transferring);
    };
    const memory = async () => {
      const samples = [];
      do {
        const rss = await rssKiB();
        if (transferring) samples.push(rss);
        if (transferring) await delay(100);
      } while (transferring);
      assert(samples.length > 0, "No in-flight phone RSS sample");
      return samples;
    };
    const [{ receipt, elapsedMs }, , samples] = await Promise.all([sending, ping(), memory()]);
    const afterRSSKiB = await rssKiB();
    assert.equal(receipt.sha256, sha256);
    assert.equal(receipt.name, name);
    verifyPhone(a, name, "test-inbox", sha256);
    const paths = stats.verify(mode === "dual-slow-wifi" ? "dual" : mode, sample.length);
    const received = await waitFor("phone's final path stats", async () => {
      const p = await rpc(a, { op: "path-stats", direction: "receive" });
      if (p.name === name && p.stage === "saved") return p;
    });
    assert.deepEqual({ usb: received.usb, lan: received.lan, resumed: received.resumed }, paths);
    latency.sort((x, y) => x - y);
    console.log("PATH_BENCH", JSON.stringify({
      mode, peerId: a, bytes: sample.length, elapsedMs, MiBps: +(16000 / elapsedMs).toFixed(2),
      pingCount: latency.length, p95Ms: latency[Math.ceil(latency.length * .95) - 1], ...paths, sha256,
      wifiCapBps: mode === "dual-slow-wifi" ? 2 * MiB : 0,
      phoneMemory: { pid, beforeRSSKiB, inFlightSamples: samples.length, peakSampleRSSKiB: Math.max(...samples), afterRSSKiB },
    }));
    if (mode === "usb" || mode === "dual-slow-wifi") {
      main.limitDownload(0);
      await checkPhoneUpload(a, mode, run + "-dual.bin", sample.length, sha256);
    }
  }
  main.limitDownload(0);
}

async function testRestart(a, serial, launch) {
  const name = run + "-restart.bin";
  const source = join(dir, name);
  const sample = randomBytes(16 * MiB);
  const wanted = createHash("sha256").update(sample).digest("hex");
  await writeFile(source, sample);
  let killed = false;
  // Pace the transfer and stop the process only after the checkpoint reaches disk.
  // A sender progress event can precede the receiver persisting its latest block.
  let stopPolling = false;
  const first = files.sendFileTo(a, source, { name, maxBytesPerSec: 2 * MiB, timeoutMs: 8000 });
  first.catch(() => {}).finally(() => { stopPolling = true; });
  const poll = async () => {
    while (!stopPolling) {
      const snapshot = await rpc(a, { op: "path-stats", direction: "receive" });
      if (snapshot.name === name && snapshot.stage === "sending" && snapshot.bytes >= 2 * MiB) {
        adb(serial, "shell", "am", "force-stop", pkg);
        killed = true;
        return;
      }
      await delay(100);
    }
  };
  await poll();
  await assert.rejects(first);
  assert(killed, "File completed before the interrupted-receiver check");
  await waitFor("old receiver session expired", async () => !(await pc.refreshPeers()).some(p => p.peer_id === a), 45000);
  launch();
  const fresh = await waitFor("restarted physical device", async () =>
    (await pc.refreshPeers()).find(p => p.package_name === pkg && p.peer_id === a && p.transports.includes("adb") && p.transports.includes("lan")), 45000);
  const paths = pathEvidence();
  const receipt = await files.sendFileTo(fresh.peer_id, source, { name, onProgress: p => paths.observe(p) });
  assert.equal(receipt.name, name);
  assert.equal(receipt.sha256, wanted);
  const final = paths.verify("resume", sample.length);
  assert(final.resumed > 0 && final.resumed < sample.length, "Expected prior verified blocks to reduce retransmission");
  const received = await waitFor("restarted receiver's final path stats", async () => {
    const p = await rpc(a, { op: "path-stats", direction: "receive" });
    if (p.name === name && p.stage === "saved") return p;
  });
  assert.equal(received.resumed, final.resumed);
  assert.equal(received.lan + received.usb + received.resumed, sample.length);
  const names = (await rpc(a, { op: "list" })).names;
  assert.deepEqual(names.filter(n => n.startsWith(run + "-restart")), [name]);
  verifyPhone(a, name, "test-inbox", wanted);
  console.log("PASS verified partial resume across a receiver process restart", final);
}

let cleanup;
function close() {
  return cleanup ??= (async () => {
    for (const id of serialOf.keys()) {
      try { await rpc(id, { op: "cleanup", run }, 3000); } catch { /* fixture may already be offline */ }
    }
    main?.close();
    for (const serial of serialOf.values()) {
      try { adb(serial, "shell", "am", "force-stop", pkg); } catch {}
    }
    await daemon.stop();
    await rm(dir, { recursive: true, force: true });
  })();
}
const watchdog = setTimeout(() => {
  console.error("File Lab deadline exceeded");
  void close().finally(() => process.exit(1));
}, 900000);
for (const sig of ["SIGINT", "SIGTERM"]) process.once(sig, () => void close().finally(() => process.exit(1)));
async function runChecks() {
  const address = daemon.ready.lan_urls?.find(url => !process.env.FILE_HOST || new URL(url).hostname === process.env.FILE_HOST);
  assert(address, "Set FILE_HOST to the LAN address shared with the phones");
  if (!duplexOnly) {
    main = await lanProxy(address);
  }
  const lan = main?.url ?? address;
  console.log("File Lab", run, count + " MiB", daemon.ready.adb_reverse_port, lan);
  const phones = [];
  let firstLaunch;
  for (const serial of serials) {
    await waitFor("ADB reverse", () => mapping(adb(serial, "reverse", "--list"), port));
    const phoneUrl = phones.length ? address : lan;
    const launch = () => adb(serial, "shell", "am", "start", "-S", "-n", pkg + "/.MainActivity",
      "--es", "appId", appId, "--ei", "adbPort", String(port), "--es", "lanUrl", phoneUrl,
      ...(checkSingleton ? ["--ez", "checkSingleton", "true"] : []));
    launch();
    if (!phones.length) firstLaunch = launch;
    const peer = await waitFor("File Lab " + serial, async () =>
      (await pc.refreshPeers()).find(p => p.package_name === pkg && !serialOf.has(p.peer_id)));
    serialOf.set(peer.peer_id, serial);
    phones.push(peer.peer_id);
    console.log("connected", peer.model, peer.transports);
    const pong = await rpc(peer.peer_id, { op: "ping" });
    assert.equal(pong.status, "ok");
    if (checkSingleton) assert.equal(pong.singletonChecked, true);
  }
  const [a, b] = phones;
  if (!duplexOnly) {
    await testPhysicalPaths(a);
    await testRestart(a, serials[0], firstLaunch);
    if (linksOnly) return;
  }
  for (const id of phones) {
    await state(id, p => p.active_transport === "adb", "USB ready for duplex");
  }
  const saved = [];
  const metadata = new Map();
  files.onFile(async f => {
    if (!phones.includes(f.src) || !f.name.startsWith(run)) return f.reject();
    metadata.set(f.id, f.meta);
    saved.push(await f.saveTo(dir, { maxBytes: count * MiB }));
  });

  const latency = [];
  const peak = { js: 0, hub: 0 };
  let lastSample = 0;
  let active = true;
  const ping = (async () => {
    while (active) {
      if (stamp() - lastSample > 1000) {
        lastSample = stamp();
        peak.js = Math.max(peak.js, Math.round(process.memoryUsage().rss / MiB));
        peak.hub = Math.max(peak.hub, Math.round(Number(command("ps", "-o", "rss=", "-p", String(daemon.child.pid))) / 1024));
      }
      const now = stamp();
      assert.equal((await rpc(a, { op: "ping" })).status, "ok");
      const ms = stamp() - now;
      latency.push(ms);
      if (ms > 100) console.log("Slow request", { ms, duringTransfer: active, sample: latency.length });
      await delay(100);
    }
  })();
  ping.catch(() => {});
  const start = stamp();
  let elapsed;
  try {
    const [down, ...up] = await Promise.all([
      files.sendFileTo(phones, path),
      ...phones.map((id, i) => rpc(id, { op: "send", name: run + "-up" + i + ".bin",
        to: "pc", size: count * MiB, seed: 160 + i }, 600000)),
    ]);
    elapsed = stamp() - start;
    active = false;
    // Drain a final in-flight ping before synchronous ADB hash checks block
    // the Node event loop. The file timer already stopped at the last receipt.
    await ping;
    console.log("duplex", elapsed, "ms", down, up);
    for (const result of down) {
      assert.equal(result.status, "saved");
      check(result.receipt);
      verifyPhone(result.peerId, result.receipt.name);
    }
    for (const [i, receipt] of up.entries()) {
      check(receipt, uploads[i]);
      await verifyLocal(receipt.name, uploads[i]);
    }
    assert.equal(saved.length, 2);
  } finally {
    active = false;
    await ping;
  }
  latency.sort((x, y) => x - y);
  console.log("RPC count, p95 ms, worst ms", latency.length, latency[Math.floor(latency.length * .95)], latency.at(-1));

  console.log("peak RSS MiB during duplex", peak);
  console.log("FILE_BENCH", JSON.stringify({
    sizeMiB: count, totalMiB: 4 * count, elapsedMs: elapsed,
    totalMiBps: Number((4 * count * 1000 / elapsed).toFixed(2)),
    pingCount: latency.length, p50Ms: latency[Math.floor(latency.length / 2)],
    p95Ms: latency[Math.floor(latency.length * .95)], worstMs: latency.at(-1),
    nodePeakMiB: peak.js, hubPeakMiB: peak.hub, verifiedCopies: 4
  }));
  if (duplexOnly) {
    console.log("PASS two Android phones, independent hashes, simultaneous duplex");
  } else {
    // Use small, distinct samples for storage checks to avoid filling device storage.
    const small = randomBytes(256 * 1024 + 17);
    const source = join(dir, run + "-source.bin");
    await writeFile(source, small);
    const wanted = createHash("sha256").update(small).digest("hex");
    const meta = { projectId: "10086", usage: "avatar", note: "\u6765\u81ea\u7535\u8111 \u{1F4F7}" };
    await Promise.all(phones.map(async (id, i) => {
      const configure = async (mode, options) =>
        assert.equal((await rpc(id, { op: "configure", mode, ...options })).status, "ok");
      const base = run + "-p" + i;
      const info = { name: base + ".bin", meta };
      await configure("default", { maxBytes: small.length - 1 });
      await assert.rejects(files.sendFileTo(id, source, info), { code: "REJECTED" });
      await configure("default", { maxBytes: small.length });
      for (const name of [info.name, base + " (1).bin"]) {
        const received = await files.sendFileTo(id, source, info);
        assert.equal(received.name, name);
        const offer = await rpc(id, { op: "last" });
        assert.equal(offer.id, received.id);
        assert.deepEqual(offer.meta, meta);
        verifyPhone(id, name, "connekt/inbox", wanted);
      }
      // Exactly 8192 bytes as compact JSON. Escaping every slash on Android
      // would double the request and exceed the Hub's 16 KiB ceiling.
      const edge = { a: "/".repeat(8184) };
      const edgeName = base + "-edge.bin";
      const edgeReceipt = await files.sendFileTo(id, source, { name: edgeName, meta: edge });
      assert.equal(edgeReceipt.sha256, wanted);
      assert.deepEqual((await rpc(id, { op: "last" })).meta, edge);
      const back = await rpc(id, { op: "send", from: "default", name: edgeName, meta: edge });
      assert.equal(back.status, "saved", JSON.stringify(back));
      assert.deepEqual(metadata.get(back.id), edge);
      await verifyLocal(back.name, wanted);
      const exact = base + "-exact.bin";
      await configure("file", { target: exact });
      assert.equal((await files.sendFileTo(id, source, info)).name, exact);
      await assert.rejects(files.sendFileTo(id, path, info), { code: "DESTINATION_UNAVAILABLE" });
      verifyPhone(id, exact, "test-inbox", wanted);
      const document = base + "-uri.bin";
      await configure("uri", { target: document });
      assert.equal((await files.sendFileTo(id, source, info)).name, document);
      verifyPhone(id, document, "test-uri", wanted);
      for (const [from, name] of [["default", info.name], ["uri", document]]) {
        const returned = await rpc(id, { op: "send", from, name, meta });
        assert.equal(returned.status, "saved", JSON.stringify(returned));
        assert.deepEqual(metadata.get(returned.id), meta);
        await verifyLocal(returned.name, wanted);
      }
      for (const [mode, code] of [["denied", "PERMISSION_DENIED"], ["missing", "DESTINATION_UNAVAILABLE"],
        ["full", "INSUFFICIENT_STORAGE"], ["unsupported", "STORAGE_UNSUPPORTED"]]) {
        await configure(mode);
        await assert.rejects(files.sendFileTo(id, source, info), { code });
      }
      await configure("directory");
      console.log("PASS private inbox, name collision, file, URI, 8192-byte meta, maxBytes and four simulated storage errors", i);
    }));
    await rpc(b, { op: "configure", reject: true });
    const mixed = await files.sendFileTo(phones, path, { name: run + "-mixed.bin" });
    console.log("mixed", mixed.map(r => r.status));
    assert.deepEqual(mixed.map(r => r.status), ["saved", "rejected"]);
    verifyPhone(a, mixed[0].receipt.name);
    assert(!(await rpc(b, { op: "list" })).names.includes(run + "-mixed.bin"));
    await rpc(b, { op: "configure", reject: false });
    const cancelName = run + "-cancel.bin";
    const partial = await files.sendFileTo(phones, path, {
      name: cancelName,
      onProgress(p) {
        if (p.peerId === b && p.stage === "sending" && p.bytes >= 65536) p.cancel();
      },
    });
    assert.deepEqual(partial.map(r => r.status), ["saved", "cancelled"]);
    verifyPhone(a, cancelName);
    assert(!(await rpc(b, { op: "list" })).names.includes(cancelName));
    console.log("cancelled a single recipient", partial.map(r => r.status));
    const forward = await rpc(a, { op: "send", name: run + ".bin", to: ["pc", b] }, 600000);
    console.log("forward", forward);
    assert.deepEqual(forward.results.map(r => r.status), ["saved", "saved"]);
    for (const r of forward.results) check(r);
    await verifyLocal(forward.results[0].name);
    verifyPhone(b, forward.results[1].name);
    await queuedCancellation(a, b, source, wanted, run + "-p1-exact.bin");

    const both = p => p.transports.includes("adb") && p.transports.includes("lan");
    await state(a, both, "dual link ready");
    await state(b, both, "other phone ready");
    const transferWithSwitch = async (label, action) => {
      let switched, done = false;
      const result = await files.sendFileTo(a, path, {
        name: run + "-" + label + ".bin",
        onProgress({ bytes, stage }) {
          if (!switched && stage === "sending" && bytes >= 65536) {
            switched = action().then(() => !done);
            switched.catch(() => {});
          }
        },
      });
      done = true;
      const during = await switched;
      check(result);
      verifyPhone(a, result.name);
      console.log(label, "verified, switch observed in flight:", during);
      return during;
    };
    const usb = await transferWithSwitch("usb-off", async () => {
      await transport(a, { usb: false });
      await state(a, p => p.active_transport === "lan" && !p.transports.includes("adb"), "USB removed");
    });
    const outage = await transferWithSwitch("lan-outage", async () => {
      assert(main.connections === 1, "Phone must use the test LAN connection");
      main.pause();
      try {
        await state(a, p => p.transports.length === 0, "Wi-Fi cut with USB absent");
        await delay(1800);
      } finally { main.resume(); }
      await state(a, p => p.active_transport === "lan" && p.transports.includes("lan"), "Wi-Fi session resumed");
    });
    await transport(a, { usb: true });
    await state(a, both, "USB restored");
    const wifi = await transferWithSwitch("wifi-off", async () => {
      await transport(a, { lan: false });
      await state(a, p => p.active_transport === "adb" && !p.transports.includes("lan"), "Wi-Fi removed");
    });
    await transport(a, { lanUrl: lan });
    await state(a, both, "Wi-Fi restored");
    await state(b, both, "other phone unaffected");
    if (count >= 32) assert(usb && wifi && outage, "Increase FILE_MIB to keep transfers running through both switches");
    await lostReceipt(a, b, source, wanted);
    await expiredRecipient(a, b, source, wanted);
    console.log("PASS two Android phones, independent hashes, duplex, group, rejection, forwarding and link changes");
  }
}

try {
  await runChecks();
} finally {
  clearTimeout(watchdog);
  await close();
}
