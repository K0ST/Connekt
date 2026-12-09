import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { fileURLToPath } from "node:url";
import test, { type TestContext } from "node:test";
import { promisify } from "node:util";
import { HubControl, Target } from "../src/control.ts";
import { BrowserWsAdapter, ConnektError, ConnektClient } from "../src/client.ts";
import { spawnDaemon } from "../src/sidecar.ts";

// Identical package names are intentional. Only the peer ID identifies a recipient.
async function setup(t: TestContext) {
  const hub = await spawnDaemon({
    binaryPath: fileURLToPath(new URL("../../../server/target/debug/connekt-hub", import.meta.url)),
    transports: ["lan"], enableUdpDiscovery: false, enableBonjour: false,
  });
  const links = [new BrowserWsAdapter(), new BrowserWsAdapter(), new BrowserWsAdapter()];
  const peers = links.map((transportAdapter) => new ConnektClient({
    packageName: "test.mesh", advanced: { persistIdentity: false, maxReconnectDelayMs: 100, transportAdapter },
  }));
  const observer = new HubControl({ baseUrl: hub.ready.http_url });
  t.after(async () => {
    observer.close();
    peers.forEach((peer) => peer.disconnect());
    // Let the Hub process WebSocket close frames before terminating the process.
    try {
      const end = Date.now() + 3_000;
      while (hub.client.peers.length && Date.now() < end) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
      assert.equal(hub.client.peers.length, 0);
    } finally {
      await hub.stop();
    }
  });
  const connect = () => Promise.all(peers.map((peer) => peer.connect(hub.ready.device_ws_url)));
  return { pc: hub.client, url: hub.ready.http_url, observer, peers, links, connect };
}

test("PC and three peers match all 12 concurrent requests on one channel", { timeout: 15_000 }, async (t) => {
  const { pc, peers, connect } = await setup(t);
  const nodes = [pc, ...peers];
  const ids = [Target.PC, ...peers.map((p) => p.peerId)];
  // Every peer starts with the same local request counter. Hold all replies until
  // every direction is in flight, then answer in reverse arrival order.
  const pending: Array<() => void> = [];
  const total = nodes.length * (nodes.length - 1);
  nodes.forEach((node, i) => {
    node.channel("rpc").onRequest((req) => new Promise<string>((resolve) => {
      pending.push(() => resolve(`${req.src}->${ids[i]}:${req.text}`));
      if (pending.length === total) pending.reverse().forEach((reply) => reply());
    }));
  });
  await connect();
  await Promise.all(nodes.flatMap((node, i) => ids.map(async (id, j) => {
    if (i === j) return;
    const token = `call-${i}-${j}`;
    const reply = await node.channel("rpc").requestTo(id, token, 5_000);
    assert.equal(reply.text, `${ids[i]}->${id}:${token}`);
  })));
  assert.equal(pending.length, total);
});

test("overlapping groups deduplicate recipients, exclude senders and respect PC filters", { timeout: 15_000 }, async (t) => {
  const { observer, pc, peers, connect } = await setup(t);
  await observer.connect();
  observer.subscribeFilter(["notice"], [peers[0].peerId]);
  // Each sender follows its direct message with a broadcast on the same connection.
  // Wait for those broadcasts, then compare the actual recipients and multiplicity.
  const expected = [
    ["all-0", "all-1", "all-2", "group-0", "group-1", "group-2"],
    ["all-1", "all-2", "group-2"],
    ["all-0", "all-2", "group-0"],
    ["all-0", "all-1", "group-1"],
    ["all-0", "group-0"],
  ];
  const inboxes = [pc, ...peers, observer].map((node, index) => {
    const inbox: string[] = [];
    const broadcasts = new Set(expected[index].filter((value) => value.startsWith("all-")));
    const done = Promise.withResolvers<void>();
    node.channel("notice").onMessage((msg) => {
      inbox.push(msg.text);
      broadcasts.delete(msg.text);
      if (!broadcasts.size) done.resolve();
    });
    return { inbox, done: done.promise };
  });
  await connect();
  await Promise.all(peers.map(async (peer, i) => {
    const next = peers[(i + 1) % peers.length].peerId;
    const channel = peer.channel("notice");
    await channel.sendTo([peer.peerId, next, next, "offline", Target.PC, Target.PC], `group-${i}`);
    await channel.broadcast(`all-${i}`);
  }));
  await Promise.all(inboxes.map(({ done }) => done));
  assert.deepEqual(inboxes.map(({ inbox }) => inbox.sort()), expected);
});

test("a lost WebSocket fails pending requests but a multicast file still finishes for the other peer", { timeout: 15_000 }, async (t) => {
  const { pc, peers: [sender, stable, interrupted], links, connect } = await setup(t);
  const held = Promise.withResolvers<string>();
  const bothWaiting = Promise.withResolvers<void>();
  const callers = new Set<string>();
  interrupted.channel("rpc").onRequest((req) => {
    if (req.text !== "hold") return req.text;
    callers.add(req.src);
    if (callers.size === 2) bothWaiting.resolve();
    return held.promise;
  });
  stable.channel("rpc").onRequest((req) => req.text);
  const firstChunk = Promise.withResolvers<Uint8Array>();
  const interruptedRead = Promise.withResolvers<unknown>();
  const received = Promise.withResolvers<Blob>();
  const retry = Promise.withResolvers<Blob>();
  const opened: string[] = [];
  interrupted.channel("file").onStream(async (stream) => {
    opened.push(stream.meta.name);
    if (stream.meta.name === "retry") {
      retry.resolve(await stream.readToBlob());
      return;
    }
    try {
      for await (const chunk of stream) firstChunk.resolve(chunk.bytes);
      interruptedRead.resolve("unexpected EOF");
    } catch (err) {
      interruptedRead.resolve(err);
    }
  });
  stable.channel("file").onStream(async (stream) => received.resolve(await stream.readToBlob()));
  await connect();
  const file = sender.channel("file").openStream([stable.peerId, interrupted.peerId], { name: "original" });
  await file.write("first");
  assert.equal(new TextDecoder().decode(await firstChunk.promise), "first");
  const pending = Promise.allSettled([pc, sender].map((node) =>
    node.channel("rpc").requestTo(interrupted.peerId, "hold", 5_000)));
  await bothWaiting.promise;
  const reconnected = Promise.withResolvers<void>();
  interrupted.onStateChanged((state) => { if (state.status === "connected") reconnected.resolve(); });
  links[2].disconnect(); // Drop the socket, allowing the SDK to reconnect by itself.
  for (const result of await pending) {
    assert.equal(result.status, "rejected");
    assert.equal(result.reason.code, "PEER_OFFLINE");
  }
  const err = await interruptedRead.promise;
  assert.ok(err instanceof ConnektError);
  assert.equal(err.code, "PEER_OFFLINE");
  assert.equal((await sender.channel("rpc").requestTo(stable.peerId, "still online")).text, "still online");
  await reconnected.promise;
  held.resolve("stale");
  assert.equal((await pc.channel("rpc").requestTo(interrupted.peerId, "fresh")).text, "fresh");
  const tail = new Uint8Array(150_000).fill(0xff);
  await file.write(tail);
  file.close();
  const fresh = pc.channel("file").openStream(interrupted.peerId, { name: "retry" });
  await fresh.write("new file");
  fresh.close();
  assert.deepEqual(Buffer.from(await (await received.promise).arrayBuffer()), Buffer.concat([Buffer.from("first"), tail]));
  assert.equal(await (await retry.promise).text(), "new file");
  assert.deepEqual(opened, ["original", "retry"]);
});

test("Python and a Web peer exchange a binary stream and a nested request", { timeout: 20_000 }, async (t) => {
  const { peers, url, connect } = await setup(t);
  const peer = peers[1];
  const channel = peer.channel("interop");
  // Call the PC back while its original request is still waiting for our reply.
  channel.onRequest(async (req) => (await channel.request(req.bytes)).bytes);
  channel.onStream(async (incoming) => {
    const reply = channel.openStream(Target.PC, incoming.meta);
    try {
      for await (const chunk of incoming) await reply.write(chunk.bytes);
      reply.close();
    } catch (err) {
      reply.abort("transfer failed");
      throw err;
    }
  });
  await connect();
  const script = fileURLToPath(new URL("./fixtures/python_control.py", import.meta.url));
  const pythonSdk = fileURLToPath(new URL("../../python/", import.meta.url));
  await promisify(execFile)("python3", ["-B", script, url, peer.peerId], {
    env: { ...process.env, PYTHONPATH: pythonSdk }, timeout: 15_000,
  });
});

test("the Hub confirms request, stream and file registration for its actual owner", async t => {
  const hub = await spawnDaemon({
    binaryPath: fileURLToPath(new URL("../../../server/target/debug/connekt-hub", import.meta.url)),
    transports: ["lan"], enableBonjour: false, enableUdpDiscovery: false,
  });
  const second = new HubControl({ baseUrl: hub.ready.http_url, token: hub.ready.auth_token });
  t.after(async () => { second.close(); await hub.stop(); });
  await second.connect();
  const first = hub.client.channel("ownership"), other = second.channel("ownership");
  const holder = first.onFile(file => file.reject());
  await first.waitForRegistration("file", 1000);
  const duplicate = other.onFile(file => file.reject());
  await assert.rejects(other.waitForRegistration("file", 1000), {code: "NO_HANDLER"});
  duplicate.cancel();
  holder.cancel();
  await assert.rejects(first.waitForRegistration("file", 1000), {code: "NO_HANDLER"});
  other.onFile(file => file.reject());
  await other.waitForRegistration("file", 1000);
});
