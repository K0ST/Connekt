// One Android File Lab, two real paths. Only interrupt the test app's sockets.
import assert from "node:assert/strict";
import { randomBytes, randomUUID, createHash } from "node:crypto";
import { mkdtemp, writeFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { spawnDaemon } from "../../clients/js/hub/dist/sidecar.js";
import { adb, androidDevices, command, mapping, usbSwitch, waitFor } from "./device-lab.mjs";
import { lanProxy } from "./lan-paths.mjs";

const { FILE_HOST: host } = process.env;
const pkg = "dev.mobra.connekt.filelab";
const ports = { appPort: 39162, bridgePort: 39163 };
const list = command("adb", "devices", "-l");
// The full File Lab run already requires two wired devices in this order.
const serial = process.argv.includes("--pair")
  ? androidDevices(list, process.env.ANDROIDS?.split(","))[0] : process.env.ANDROID_SERIAL;
assert(serial && host, "Set ANDROID_SERIAL and FILE_HOST to the phone and this Mac's LAN IP");
const devices = list.split("\n").map(s => s.trim().split(/\s+/));
assert(devices.some(([id, state, ...meta]) => id === serial && state === "device" &&
  meta.some(m => m.startsWith("usb:"))), "Use a wired Android device");
assert(adb(serial, "shell", "pm", "path", pkg).startsWith("package:"), "Install File Lab first");
for (const [id, state] of devices) {
  if (state !== "device") continue;
  const list = adb(id, "reverse", "--list");
  for (const port of Object.values(ports)) assert(!mapping(list, port), "Test port already in use");
}

async function check(usbOnly) {
  const run = randomUUID().slice(0, 8);
  const appId = "policy-" + run;
  const dir = await mkdtemp(join(tmpdir(), "connekt-policy-"));
  let daemon, usb, lan, rpc;
  let launched = false;
  try {
    daemon = await spawnDaemon({
      transports: ["lan", "usb"],
      pairing: { mode: "optional", methods: ["code"], dir: join(dir, "pairing") }, // Use the two test proxies; paired discovery has its own device check.
      binaryPath: "server/target/debug/connekt-hub", startupTimeoutMs: 30_000, appId,
      listen: "0.0.0.0:0", enableBonjour: false, enableUdpDiscovery: false,
      adbReversePort: ports.bridgePort, token: randomUUID(),
    });
    const pc = daemon.client;
    const url = daemon.ready.lan_urls.find(u => new URL(u).hostname === host);
    assert(url, "Choose the computer's LAN address");
    usb = await usbSwitch(serial, adb, ports);
    lan = await lanProxy(url);
    adb(serial, "shell", "am", "start", "-S", "-n", pkg + "/.MainActivity",
      "--es", "appId", appId, "--ei", "adbPort", String(ports.appPort), "--es", "lanUrl", lan.url,
      "--es", "transports", usbOnly ? "usb" : "usb,lan");
    launched = true;
    const snapshot = async () => (await pc.refreshPeers()).find(p => p.package_name === pkg);
    const initial = await waitFor("negotiated paths", async () => {
      const p = await snapshot();
      if (p?.connection?.active === (usbOnly ? "adb" : "lan") &&
          (usbOnly || p.connection.standby.includes("adb"))) return p;
    });
    const id = initial.peer_id;
    rpc = async body => (await pc.channel("lab.control").requestTo(id, JSON.stringify(body), 5000)).json();
    const verify = (active, standby, blocked) =>
      waitFor("both sides to report " + active, async () => {
        const peer = await snapshot();
        assert.equal(peer?.peer_id, id);
        const phone = (await rpc({ op: "connection" })).connection;
        // Each socket observes a cut separately. The Hub can switch before the
        // phone sees the close, even though the request already arrived by USB.
        for (const info of [peer.connection, phone]) {
          assert.deepEqual(info.blocked, blocked);
          if (info.status !== "connected" || info.active !== active ||
              info.standby.length !== standby.length) return;
          assert.deepEqual(info.standby, standby);
        }
        return peer.connection;
      }, 5000);
    await verify(usbOnly ? "adb" : "lan", usbOnly ? [] : ["adb"], usbOnly ? ["lan"] : []);
    if (usbOnly) {
      await rpc({ op: "transport", lanUrl: lan.url });
      await delay(450);
      assert.equal(lan.accepted, 0, "A manual URL must not bypass the policy");
    }
    const name = run + "-policy.bin";
    const source = join(dir, name);
    const bytes = randomBytes(4 * 1024 * 1024);
    await writeFile(source, bytes);
    const digest = createHash("sha256").update(bytes).digest("hex");
    let change;
    const interrupt = async () => {
      if (usbOnly) usb.pause();
      else lan.pause();
      const transition = await waitFor("connection change", async () => {
        const p = await snapshot();
        if (p?.peer_id === id && p.connection.status === (usbOnly ? "recovering" : "connected") &&
            p.connection.active === (usbOnly ? null : "adb")) return p.connection;
      }, 6500);
      if (usbOnly) {
        assert.equal(transition.reason, "all_links_lost");
        await delay(400);
        assert.equal(lan.accepted, 0);
        usb.resume();
      } else {
        assert.equal(transition.reason, "active_lost");
        await verify("adb", [], []);
        assert.equal(lan.connections, 0);
      }
    };
    const receipt = await pc.channel("lab.files").sendFileTo(id, source, {
      onProgress({ stage, bytes }) {
        if (change || stage !== "sending" || bytes < 512 * 1024) return;
        change = interrupt();
        change.catch(() => {});
      },
    });
    assert(change);
    await change;
    assert.equal(receipt.sha256, digest);
    assert.equal(receipt.name, name);
    assert.equal(adb(serial, "shell", "run-as", pkg, "sha256sum", "files/test-inbox/" + name).split(/\s+/)[0], digest);
    if (!usbOnly) {
      assert(lan.downloaded > 256 * 1024, "File must have started on LAN");
      lan.resume();
      await waitFor("preferred LAN restoration", async () => (await snapshot())?.connection.active === "lan");
      const info = await verify("lan", ["adb"], []);
      assert.equal(info.reason, "preferred_available");
    } else {
      assert.equal(lan.accepted, 0);
      assert.equal((await verify("adb", [], ["lan"])).reason, "resumed");
    }
    console.log("PASS", usbOnly ? "USB-only, denied manual LAN, recovery on USB" :
      "Hub LAN preference, USB takeover and LAN restoration", "4 MiB verified on disk");
  } finally {
    if (rpc) await rpc({ op: "cleanup", run }).catch(() => {});
    try {
      lan?.close();
      usb?.close();
      if (launched) adb(serial, "shell", "am", "force-stop", pkg);
    } finally {
      await daemon?.stop();
      await rm(dir, { recursive: true, force: true });
    }
  }
}

await check(false);
await check(true);
