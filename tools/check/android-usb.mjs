// Real-device check. Uses only the public Node Hub API. Put the candidate binary on PATH.
import assert from "node:assert/strict";
import { createHash, randomBytes, randomUUID } from "node:crypto";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { parseArgs } from "node:util";
import { ConnektHub } from "../../clients/js/hub/dist/hub.js";

const { values } = parseArgs({ options: {
  list: { type: "boolean" }, mode: { type: "string", default: "auto" }, expect: { type: "string" },
  device: { type: "string" }, model: { type: "string" }, mib: { type: "string", default: "8" },
  pure: { type: "boolean" }, contention: { type: "boolean" }, "check-wired-fallback": { type: "boolean" },
  "also-device": { type: "string" }, "also-model": { type: "string" },
} });
const size = Number(values.mib);
assert(Number.isInteger(size) && size >= 1 && size <= 64);
if (!values.list) assert(values.model && (values.mode === "adb" || values.device),
  "Supply --model and the --device id from --list. An ADB-only test needs only --model.");
assert(!values["also-device"] || (values["also-model"] && values.device !== values["also-device"]));
const hub = await ConnektHub.create({ appId: "dev.mobra.connekt.filelab", transports: ["usb"],
  androidUsb: { mode: values.list ? "aoa" : values.mode }, advanced: { startupTimeoutMs: 30_000 } });
const run = randomUUID().slice(0, 8);
const dir = await mkdtemp(join(tmpdir(), "connekt-aoa-"));
async function until(check, ms) {
  const end = Date.now() + ms;
  do { const value = check(); if (value) return value; await delay(80); } while (Date.now() < end);
  throw Error("Timed out waiting for Android File Lab");
}
const hash = b => createHash("sha256").update(b).digest("hex");
let phone;
try {
  const health = await hub.health();
  assert(health.transports.usbmux.enabled);
  assert(!health.transports.lan_ws.enabled);
  if (values.list) {
    console.log(JSON.stringify(await hub.listAndroidUsbDevices(), null, 2));
  } else {
    let mode = "adb";
    let selectedPort;
    if (values.device) {
      selectedPort = (await hub.listAndroidUsbDevices()).find(d => d.id === values.device)?.port;
      assert(selectedPort, "USB list changed. Select the device again.");
      console.log("Connecting the selected USB device. Allow Connekt File Lab on the phone if prompted.");
      mode = await hub.connectAndroidUsb(values.device);
    }
    if (values.expect || values.mode !== "auto") assert.equal(mode, values.expect ?? values.mode);
    phone = await until(() => hub.clients.find(c => c.model === values.model && c.connection.active === mode), 30_000);
    if (values.pure) {
      assert.equal(mode, "aoa");
      if (values.mode === "aoa") assert(!health.transports.adb.enabled);
      const after = await hub.listAndroidUsbDevices();
      // --device originally selected one physical port. Confirm its post-switch USB interfaces.
      const target = after.find(d => d.port === selectedPort);
      assert(target?.accessory && target.vendorId === 0x18d1 && target.productId === 0x2d00 && !target.adbInterface);
      if (target.id !== values.device) {
        await assert.rejects(hub.connectAndroidUsb(values.device), { code: "INVALID_REQUEST" });
      }
      console.log("Verified pure AOA on selected port", target.port);
    }
    if (values.contention) {
      const current = (await hub.listAndroidUsbDevices()).find(d => d.port === selectedPort);
      assert(current && mode === "aoa", "Contention check needs a selected accessory");
      const secondHub = await ConnektHub.create({ transports: ["usb"], androidUsb: { mode: "aoa" } });
      try {
        await assert.rejects(secondHub.connectAndroidUsb(current.id), { code: "USB_BUSY" });
      } finally { await secondHub.close(); }
      console.log("Second Hub reported USB_BUSY");
      if (values["check-wired-fallback"]) {
        assert(current.adbInterface, "This check needs authorized wired ADB on the selected accessory");
        const auto = await ConnektHub.create({ appId: "dev.mobra.connekt.filelab.other", transports: ["usb"] });
        try {
          assert.equal(await auto.connectAndroidUsb(current.id), "adb");
        } finally { await auto.close(); }
        console.log("Another Hub can still select the authorized wired ADB interface");
      }
    }
    let other;
    if (values["also-device"]) {
      assert.equal(await hub.connectAndroidUsb(values["also-device"]), "aoa");
      other = await until(() => hub.clients.find(c => c.model === values["also-model"] && c.connection.active === "aoa"), 30_000);
      assert.notEqual(other.id, phone.id);
    }
    const rpc = (body, timeout = 10_000) => phone.channel("lab.control").request(JSON.stringify(body), timeout).then(p => p.json());
    console.log("Connected", phone.model, "via", mode);
    const state = (await rpc({ op: "connection" })).connection;
    assert.equal(state.active, mode);
    const nonce = randomUUID();
    hub.channel("lab.rpc-echo").onRequest(req => { assert.equal(req.src, phone.id); return req.text; });
    assert.equal((await rpc({ op: "request-pc", nonce })).echo, nonce);
    let echoed = false;
    hub.channel("lab.echo").onMessage(msg => { echoed = msg.src === phone.id && msg.text === nonce; });
    await phone.channel("lab.message").send(nonce);
    await until(() => echoed, 5000);
    console.log("Message and requests passed");
    const sample = randomBytes(128 * 1024 + 19);
    let echoedHash;
    hub.channel("lab.stream-echo").onStream(async stream => {
      if (stream.src !== phone.id) return stream.reject();
      const digest = createHash("sha256");
      for await (const chunk of stream) digest.update(chunk.bytes);
      echoedHash = digest.digest("hex");
    });
    const stream = phone.channel("lab.stream").openStream();
    await stream.write(sample);
    stream.close();
    await until(() => echoedHash, 10_000);
    assert.equal(echoedHash, hash(sample));
    console.log("Stream round trip passed");
    const source = randomBytes(size * 1024 * 1024);
    const name = run + ".bin";
    await mkdir(join(dir, "received"));
    await writeFile(join(dir, name), source);
    const files = hub.channel("lab.files");
    files.onFile(async f => {
      if (f.src !== phone.id || f.name !== name) return f.reject();
      await f.saveTo(join(dir, "received"), { maxBytes: source.length });
    });
    const start = performance.now();
    const sent = await phone.channel("lab.files").sendFile(join(dir, name), { name, timeoutMs: 60_000 });
    const mid = performance.now();
    const back = await rpc({ op: "send", name }, 60_000);
    const end = performance.now();
    assert.equal(sent.sha256, hash(source));
    assert.equal(back.sha256, sent.sha256);
    assert.deepEqual(await readFile(join(dir, "received", name)), source);
    if (other) {
      const reply = await other.channel("lab.control").request(JSON.stringify({ op: "connection" }), 10_000);
      assert.equal(reply.json().connection.active, "aoa");
      console.log("Two devices connected to the same Hub:", phone.model, other.model);
    }
    console.log(JSON.stringify({ model: phone.model, mode, message: "ok", request: "ok", stream: "ok", sizeMiB: size,
      downMiBps: +(size * 1000 / (mid - start)).toFixed(2), upMiBps: +(size * 1000 / (end - mid)).toFixed(2),
      sha256: sent.sha256 }));
  }
} finally {
  try {
    if (phone) await phone.channel("lab.control").request(JSON.stringify({ op: "cleanup", run }), 3000)
      .catch(error => console.warn("Device cleanup:", error.message));
  } finally {
    await hub.close();
    await rm(dir, { recursive: true, force: true });
  }
}
