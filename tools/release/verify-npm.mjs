// Run from two separate clean projects after the temporary npm registry shuts down.
import assert from "node:assert/strict";
import childProcess from "node:child_process";
import { syncBuiltinESMExports } from "node:module";
import net from "node:net";
import path from "node:path";

const [, , mode, version, full] = process.argv;
assert.equal(process.env.PATH, "");
const spawn = childProcess.spawn;
childProcess.spawn = () => assert.fail("importing either SDK must not start a child");
syncBuiltinESMExports();
const { ConnektHub, ConnektError } = await import("@connekt/hub");
const { ConnektClient, Target, FrameType, encodeFrame, decodeFrame, makeFrame } = await import("../browser/client.mjs");
await assert.rejects(import("@connekt/hub/sidecar"), { code: "ERR_PACKAGE_PATH_NOT_EXPORTED" });
// Only repository tools exercise the internal full Demo and PATH fallback.
const { spawnDaemon } = await import("./node_modules/@connekt/hub/dist/sidecar.js");
let child;
childProcess.spawn = (...args) => (child = spawn(...args));
syncBuiltinESMExports();

assert.equal(Target.PC, "pc");
assert.equal(Target.ALL, "*");
const frame = makeFrame({ frameType: FrameType.DATA, headerObj: { ch: "ping" }, payload: new Uint8Array([7, 8]) });
assert.deepEqual(Array.from(decodeFrame(encodeFrame(frame)).payload), [7, 8]);
const isolated = { noAdb: true, noUsbmux: true, noUdpDiscovery: true, noBonjour: true };

async function checkRoutes(health, url, webUI) {
  assert.equal(health.status, "ok");
  assert.equal(health.version, version);
  assert.equal(health.web_ui, webUI);
  for (const route of ["/", "/m", "/sdk/connekt-client.js"]) {
    const response = await fetch(new URL(route, url.replace(/^ws:/, "http:")));
    assert.equal(response.status, webUI || route.startsWith("/sdk/") ? 200 : 404, route);
    await response.body.cancel();
  }
}

function checkStopped() {
  assert.ok(child.exitCode !== null || child.signalCode !== null, "Hub is still running");
  console.log(`OK: ${child.spawnfile} v${version}, health=ok, stopped`);
}

async function checkHub(hub) {
  let client;
  try {
    const binary = `@connekt/hub-${process.platform}-${process.arch}/connekt-hub-headless`;
    assert.equal(child.spawnfile, path.resolve("node_modules", binary));
    await checkRoutes(await hub.health(), hub.url, false);
    assert.deepEqual(hub.clients, []);
    await assert.rejects(hub.waitForClient({ timeoutMs: 5 }), { code: "TIMEOUT" });
    const waiting = hub.waitForClient({ packageName: "example.web", timeoutMs: 3000 });
    hub.channel("echo").onRequest(req => `verified:${req.text}`);
    client = await ConnektClient.connect({
      url: hub.url, packageName: "example.web", persistIdentity: false, autoReconnect: false,
    });
    client.channel("reverse").onRequest(req => `web:${req.text}`);
    const remote = await waiting;
    assert.equal((await hub.waitForClient()).id, remote.id);
    assert.equal(hub.clients.length, 1);
    assert.equal((await client.channel("echo").request("hello")).text, "verified:hello");
    assert.equal((await remote.channel("reverse").request("hello")).text, "web:hello");
    const left = new Promise(resolve => hub.onClientDisconnected(resolve));
    client.disconnect();
    assert.equal((await left).id, remote.id);
    assert.equal(hub.clients.length, 0);
    const cancelled = assert.rejects(hub.waitForClient(), { code: "HUB_CLOSED" });
    await Promise.all([hub.close(), cancelled]);
  } finally {
    client?.disconnect();
    await hub.close();
  }
  checkStopped();
}

async function checkDemo(options) {
  const demo = await spawnDaemon({ ...isolated, ...options });
  try {
    await checkRoutes(await demo.client.health(), demo.ready.http_url, true);
  } finally {
    await demo.stop();
  }
  checkStopped();
}

if (mode === "native") {
  if (process.platform === "darwin") {
    for (const [host, port] of [["192.0.2.1", 443], ["127.0.0.1", 5037]]) {
      await assert.rejects(new Promise((resolve, reject) => {
        const socket = net.connect({ host, port, timeout: 1500 });
        socket.on("error", reject);
        socket.on("timeout", () => socket.destroy(new Error("connection timed out")));
        socket.on("connect", () => { socket.destroy(); resolve(); });
      }), { code: "EPERM" });
    }
    console.log("OK: external network and ADB blocked (EPERM), PATH empty");
    const start = performance.now();
    const hub = await ConnektHub.create();
    console.log(`OK: first ConnektHub.create() took ${Math.round(performance.now() - start)} ms`);
    await checkHub(hub);
  } else {
    await checkHub(await ConnektHub.create({ usb: false }));
  }
  await checkDemo({ binaryPath: full });
  await assert.rejects(spawnDaemon({ ...isolated, binaryPath: full + ".missing" }), /failed to spawn/);
  process.env.PATH = path.dirname(full);
  await checkHub(await ConnektHub.create({ usb: false }));
} else {
  await assert.rejects(ConnektHub.create({ usb: false }), err =>
    err instanceof ConnektError && /--include=optional @connekt\/hub/.test(err.message));
  process.env.PATH = path.dirname(full);
  await checkDemo({});
}
