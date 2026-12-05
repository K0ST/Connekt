import assert from "node:assert/strict";
import test from "node:test";
import {
  ConnektClient,
  ConnektError as ControlError,
  Payload as ControlPayload,
  Target as ControlTarget,
} from "../src/index.ts";
import {
  Connekt,
  ConnektError as PeerError,
  ConnektPeer,
  Payload as PeerPayload,
  resolveHubUrl,
  Target as PeerTarget,
} from "../src/peer.ts";

test("Peer and Control entrypoints share identical value type classes", () => {
  assert.strictEqual(PeerPayload, ControlPayload);
  assert.strictEqual(PeerError, ControlError);
  assert.strictEqual(PeerTarget.PC, "pc");
  assert.strictEqual(PeerTarget.ALL, "*");
  assert.strictEqual(ControlTarget.PC, "pc");
  assert.strictEqual(ControlTarget.ALL, "*");
  assert.strictEqual(typeof ConnektClient.connect, "function");

  const jsonPayload = PeerPayload.json({ ok: true, n: 42 });
  assert.deepEqual(jsonPayload.json(), { ok: true, n: 42 });
  assert.strictEqual(PeerPayload.EMPTY.isEmpty, true);
});

test("H5 Peer singleton supports pre-connect listener registration and offline guards", async () => {
  const ch = Connekt.channel("chat");
  const sub1 = ch.onMessage(() => {});
  const sub2 = ch.onRequest(() => "ok");
  const sub3 = ch.onStream(() => {});
  const sub4 = Connekt.onStateChanged(() => {});
  const sub5 = Connekt.onPeersChanged(() => {});

  assert.strictEqual(Connekt.isConnected, false);
  assert.deepEqual(Connekt.state, { status: "disconnected" });
  assert.deepEqual(Connekt.peers, []);
  assert.ok(Connekt.peerId.startsWith("web:"));

  assert.strictEqual(ch.post("hello"), false);
  await assert.rejects(
    () => ch.send("hello"),
    (err: unknown) => err instanceof PeerError && err.code === "PEER_OFFLINE",
  );
  await assert.rejects(
    () => ch.request("ping"),
    (err: unknown) => err instanceof PeerError && err.code === "PEER_OFFLINE",
  );
  assert.throws(
    () => ch.openStream(),
    (err: unknown) => err instanceof PeerError && err.code === "PEER_OFFLINE",
  );

  sub1.cancel();
  sub2.cancel();
  sub3.cancel();
  sub4.cancel();
  sub5.cancel();
  Connekt.disconnect();
});

test("resolveHubUrl honors explicit URL and handles non-browser env cleanly", () => {
  assert.strictEqual(resolveHubUrl(" ws://192.168.1.10:9527/ws "), "ws://192.168.1.10:9527/ws");
  assert.strictEqual(resolveHubUrl(), null);

  const peer = new ConnektPeer({ persistIdentity: false });
  assert.ok(peer.peerId.startsWith("web:"));
  assert.strictEqual(peer.isConnected, false);
});
