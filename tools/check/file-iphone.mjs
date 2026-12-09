// macOS only. Launch the installed Debug demo with a one-run file fixture.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash, randomBytes, randomUUID } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { setTimeout as delay } from "node:timers/promises";
import { spawnDaemon } from "../../clients/js/hub/dist/sidecar.js";
import { command, waitFor } from "./device-lab.mjs";
import { pathEvidence, lanProxy } from "./lan-paths.mjs";

const links = process.argv.includes("--links");
const policy = process.argv.includes("--policy");
// A LAN-only policy check and a two-transport check need separate app launches.
if (links && policy) {
  for (const arg of ["--policy", "--links"]) execFileSync(process.execPath, [process.argv[1], arg], { stdio: "inherit" });
  process.exit(0);
}
const { IPHONE, IOS_BUNDLE_ID, FILE_HOST } = process.env;
assert(IPHONE && IOS_BUNDLE_ID && FILE_HOST, "Set IPHONE, IOS_BUNDLE_ID and FILE_HOST for the test phone");
const run = randomUUID();
const host = await spawnDaemon({
  transports: policy || links ? ["usb", "lan"] : ["lan"],
  pairing: { mode: "optional", methods: ["code"] }, // The file fixture connects to a specific fault-injection proxy.
  startupTimeoutMs: 30_000,
  binaryPath: "server/target/debug/connekt-hub", appId: run, token: randomUUID(),
  listen: "0.0.0.0:0", enableBonjour: false, enableUdpDiscovery: false,
});
const pc = host.client;
const dir = await mkdtemp(join(tmpdir(), "connekt-ios-files-"));
let request, main;
try {
  const url = host.ready.lan_urls.find(entry => new URL(entry).hostname === FILE_HOST);
  assert(url, "Choose the Mac address on the same LAN as the iPhone");
  if (links) {
    main = await lanProxy(url);
  }
  const env = JSON.stringify({
    CONNEKT_LAB_RUN: run, CONNEKT_LAB_URL: main?.url ?? url,
    CONNEKT_LAB_DUAL: links ? "1" : "0"
  });
  const launch = () => command("xcrun", "devicectl", "device", "process", "launch", "--terminate-existing",
    "--device", IPHONE, "--environment-variables", env, IOS_BUNDLE_ID);
  const connected = async () => (await pc.refreshPeers()).find(p =>
    p.package_name === IOS_BUNDLE_ID && p.transports.includes("lan"));
  try {
    launch();
  } catch (error) {
    // Over Wi-Fi, CoreDevice can miss the process ID when replacing an existing demo.
    // Retry only the launch, never an offer or a transfer.
    if (!String(error.stderr).includes("CoreDeviceError error 10004")) throw error;
    await delay(1000);
    if (!await connected()) {
      console.warn("No iPhone process ID or connection. Retrying the demo launch once.");
      launch();
    }
  }
  console.log("Waiting for the iPhone. Allow Local Network access if prompted.");
  const phone = await waitFor("iOS File Lab", connected, 90000);
  const id = phone.peer_id;
  const waitLinks = async () => waitFor("iPhone has both Wi-Fi and wired USB", async () => {
    const p = (await pc.refreshPeers()).find(p => p.peer_id === id);
    return p?.transports.includes("usbmux") && p.transports.includes("lan") && main.connections > 0;
  }, 45000);
  if (links) {
    await waitLinks();
    const wired = (await pc.refreshPeers()).find(p => p.peer_id === id);
    assert(wired?.serial && command("ioreg", "-p", "IOUSB", "-l", "-w", "0")
      .toLowerCase().replaceAll("-", "").includes(wired.serial.toLowerCase().replaceAll("-", "")),
      "The iPhone must be physically connected by USB");
  }
  request = async op => (await pc.channel("lab.control").requestTo(id, op, 60000)).text;
  assert.equal(await request("ping"), "ok");
  if (policy) {
    assert.equal(phone.connection.active, "lan");
    assert.deepEqual(phone.connection.blocked, ["usb"]);
    assert.equal(await request("connection"), "connected/lan/usb");
    console.log("PASS iPhone LAN-only policy overrides the Hub's USB preference");
  }
  const files = pc.channel("lab.files");
  const returned = [];
  files.onFile(async f => {
    if (f.src !== id || f.meta.run !== run || returned.length >= 3) return f.reject();
    returned.push(await f.saveTo(dir, { maxBytes: 16 * 1024 * 1024 }));
  });
  const src = join(dir, "source.bin");
  const data = randomBytes(16 * 1024 * 1024);
  const sha = bytes => createHash("sha256").update(bytes).digest("hex");
  const digest = sha(data);
  await writeFile(src, data);
  const options = mode => ({ name: run + "-" + mode + ".bin", meta: { mode, run } });
  async function transfer(mode, onProgress) {
    const start = performance.now();
    const opts = { ...options(mode), id: run + mode, onProgress };
    const receipt = await files.sendFileTo(id, src, opts);
    const sent = performance.now();
    assert.equal(receipt.sha256, digest);
    assert.equal(receipt.name, mode === "exact" ? "exact.bin" : opts.name);
    const reply = await waitFor("iPhone readback", async () => {
      const result = await request(mode);
      return result === "pending" ? null : result;
    }, 65000);
    const end = performance.now();
    assert.equal(reply, digest);
    const back = await waitFor("Mac receipt", () => returned.find(r => r.name === receipt.name));
    assert.equal(sha(await readFile(join(dir, back.name))), digest);
    if (!links) console.log("IPHONE_BENCH", JSON.stringify({
      mode, sizeMiB: 16, downMiBps: +(16000 / (sent - start)).toFixed(2),
      upMiBps: +(16000 / (end - sent)).toFixed(2), verified: true
    }));
  }
  if (links) {
    const stats = pathEvidence();
    await transfer("dual", p => stats.observe(p));
    const paths = stats.verify("dual", data.length);
    const received = await waitFor("iPhone receiver path statistics", async () => {
      const p = JSON.parse(await request("paths-dual"));
      return p.usb != null && p;
    });
    assert.deepEqual(received, paths);
    let cut = false;
    await transfer("drop-wifi", p => {
      if (!cut && p.stage === "sending" && p.bytes < p.totalBytes && p.byPath?.usb?.bytes > 0 && p.byPath?.lan?.bytes > 0) {
        cut = true;
        main.pause();
      }
    });
    assert(cut, "Wi-Fi must drop while both paths are carrying file bytes");
    const after = (await pc.refreshPeers()).find(p => p.peer_id === id);
    assert(after?.transports.includes("usbmux") && !after.transports.includes("lan"));
    main.resume();
    await waitLinks();
    console.log("IPHONE_PATHS", JSON.stringify({ ...paths, bytes: data.length, sha256: digest }));
  } else {
    for (const mode of ["private", "directory", "exact"]) await transfer(mode);
    await assert.rejects(files.sendFileTo(id, src, options("refuse")), { code: "REJECTED" });
    await assert.rejects(files.sendFileTo(id, src, {
      ...options("cancel"), onProgress(p) { if (p.stage === "sending" && p.bytes >= 65536) p.cancel(); }
    }), { code: "CANCELLED" });
    await waitFor("cancelled iPhone transfer cleanup", async () => (await request("check-cancel")) === "clean");
  }
  assert.equal(await request("finish"), "done");
  request = undefined;
  console.log(links ? "PASS iPhone Wi-Fi + USB carried the same file and a Wi-Fi drop preserved the verified round trip"
    : "PASS iPhone LAN, private/directory/exact, readback, rejection and cancellation");
} finally {
  if (request) await request("finish").catch(() => {});
  main?.close();
  await host.stop();
  await rm(dir, { recursive: true, force: true });
}
