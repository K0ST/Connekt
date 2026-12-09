import assert from "node:assert/strict";
import test from "node:test";
import { ConnektError, Payload } from "../src/common.ts";
import {
  ConnektClient,
  type PeerTransportAdapter,
  type PeerTransportCallbacks,
} from "../src/client.ts";
import {
  decodeFrame,
  encodeFrame,
  FIXED_HEADER_LEN,
  FLAG_HAS_SEQ,
  FLAG_IS_ERROR,
  FrameType,
  hasFrameSeq,
  isFrameError,
  makeFrame,
  parseFrameHeader,
  SEQ_FIELD_LEN,
} from "../src/protocol.ts";

function toHex(bytes: Uint8Array): string {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function fromHex(hex: string): Uint8Array {
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

class MockPeerAdapter implements PeerTransportAdapter {
  readonly kind = "lan";
  private open = false;
  callbacks: PeerTransportCallbacks | null = null;
  sent: Uint8Array[] = [];

  get isOpen(): boolean {
    return this.open;
  }

  async connect(_url: string, callbacks: PeerTransportCallbacks): Promise<void> {
    this.open = true;
    this.callbacks = callbacks;
  }

  disconnect(): void {
    this.open = false;
  }

  sendFrame(bytes: Uint8Array): void {
    this.sent.push(new Uint8Array(bytes));
  }

  canSend(): boolean {
    return this.open;
  }

  inject(bytes: Uint8Array): void {
    this.callbacks?.onFrame(bytes);
  }
}

test("Protocol: golden CK v1 vector matches Rust frame.rs specification byte-for-byte", () => {
  const expectedHex =
    "434b" +
    "01" +
    "10" +
    "00" +
    "00000000" +
    "00000000" +
    "002a" +
    "00000005" +
    "7b22737263223a227063222c22647374223a22646576312f61707041222c226368223a2270696e67227d" +
    "68656c6c6f";

  const frame = makeFrame({
    frameType: FrameType.DATA,
    headerObj: { src: "pc", dst: "dev1/appA", ch: "ping" },
    payload: new TextEncoder().encode("hello"),
  });
  const encoded = encodeFrame(frame);
  assert.equal(encoded.byteLength, 66);
  assert.equal(toHex(encoded), expectedHex);
  assert.equal(hasFrameSeq(frame), false);
  assert.equal(frame.seq, undefined);

  const decoded = decodeFrame(fromHex(expectedHex));
  assert.equal(decoded.version, 1);
  assert.equal(decoded.frameType, FrameType.DATA);
  assert.equal(decoded.flags, 0);
  assert.equal(decoded.seq, undefined);
  assert.equal(hasFrameSeq(decoded), false);
  assert.equal(isFrameError(decoded), false);
  assert.deepEqual(parseFrameHeader(decoded), { src: "pc", dst: "dev1/appA", ch: "ping" });
  assert.equal(new TextDecoder().decode(decoded.payload), "hello");
});

test("Protocol: CK v2 sequenced frames (FLAG_HAS_SEQ), combined flags, ACK frames, and non-zero byteOffset", () => {
  // 1. Sequenced DATA frame with 64-bit seq
  const seqVal = 0x0102030405060708n;
  const seqFrame = makeFrame({
    frameType: FrameType.DATA,
    seq: seqVal,
    headerObj: { src: "phone", dst: "pc", ch: "sync" },
    payload: new TextEncoder().encode("abc"),
  });
  assert.equal(hasFrameSeq(seqFrame), true);
  assert.equal(seqFrame.flags & FLAG_HAS_SEQ, FLAG_HAS_SEQ);
  const wire = encodeFrame(seqFrame);
  assert.equal(wire.byteLength, FIXED_HEADER_LEN + SEQ_FIELD_LEN + seqFrame.header.byteLength + 3);

  // Decode from a subarray with non-zero byteOffset
  const padded = new Uint8Array(wire.byteLength + 10);
  padded.set(wire, 5);
  const decoded = decodeFrame(padded.subarray(5, 5 + wire.byteLength));
  assert.equal(decoded.frameType, FrameType.DATA);
  assert.equal(decoded.seq, seqVal);
  assert.equal(hasFrameSeq(decoded), true);
  assert.deepEqual(parseFrameHeader(decoded), { src: "phone", dst: "pc", ch: "sync" });
  assert.equal(new TextDecoder().decode(decoded.payload), "abc");

  // 2. Max u64 sequence number + FLAG_IS_ERROR combined
  const maxU64 = 0xffffffffffffffffn;
  const errSeqFrame = makeFrame({
    frameType: FrameType.RESP,
    flags: FLAG_IS_ERROR | FLAG_HAS_SEQ,
    reqId: 42,
    seq: maxU64,
    headerObj: { src: "phone", dst: "browser", ch: "echo", err_code: "HANDLER_ERROR", err_msg: "boom" },
  });
  const decErr = decodeFrame(encodeFrame(errSeqFrame));
  assert.equal(isFrameError(decErr), true);
  assert.equal(hasFrameSeq(decErr), true);
  assert.equal(decErr.reqId, 42);
  assert.equal(decErr.seq, maxU64);

  // 3. Bug-01 exact shape: flags=0x02 with seq=0n (19 + 8 + header + payload)
  const seqZeroWire = encodeFrame(
    makeFrame({
      frameType: FrameType.RESP,
      flags: FLAG_HAS_SEQ,
      reqId: 2,
      seq: 0n,
      headerObj: { src: "phone", dst: "browser", ch: "echo" },
      payload: new TextEncoder().encode("hello"),
    }),
  );
  const decZero = decodeFrame(seqZeroWire);
  assert.equal(decZero.flags, FLAG_HAS_SEQ);
  assert.equal(decZero.seq, 0n);
  assert.equal(new TextDecoder().decode(decZero.payload), "hello");

  // 4. Cumulative ACK control frame (0x06) with 8-byte BE ack_seq payload
  const ackPayload = new Uint8Array(8);
  new DataView(ackPayload.buffer).setBigUint64(0, 99n, false);
  const ackWire = encodeFrame(makeFrame({ frameType: FrameType.ACK, payload: ackPayload }));
  assert.equal(ackWire.byteLength, FIXED_HEADER_LEN + 8);
  const ackDec = decodeFrame(ackWire);
  assert.equal(ackDec.frameType, FrameType.ACK);
  assert.equal(new DataView(ackDec.payload.buffer, ackDec.payload.byteOffset, 8).getBigUint64(0, false), 99n);
});

test("Protocol: malformed frames and header errors throw structured ConnektError(INVALID_REQUEST)", () => {
  const validPing = encodeFrame(makeFrame({ frameType: FrameType.PING }));

  // Too short (< 19 bytes)
  assert.throws(
    () => decodeFrame(validPing.subarray(0, 18)),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST" && /too short/i.test(err.message),
  );

  // Invalid magic
  const badMagic = new Uint8Array(validPing);
  badMagic[0] = 0x58;
  assert.throws(
    () => decodeFrame(badMagic),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST" && /magic/i.test(err.message),
  );

  // Unsupported version
  const badVer = new Uint8Array(validPing);
  badVer[2] = 2;
  assert.throws(
    () => decodeFrame(badVer),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST" && /version/i.test(err.message),
  );

  // Unknown frame type
  const badType = new Uint8Array(validPing);
  badType[3] = 0xfe;
  assert.throws(
    () => decodeFrame(badType),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST" && /unknown frame type/i.test(err.message),
  );

  // FLAG_HAS_SEQ set without the 8 seq bytes (truncated frame)
  const truncSeq = new Uint8Array(validPing);
  truncSeq[4] = FLAG_HAS_SEQ;
  assert.throws(
    () => decodeFrame(truncSeq),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST" && /length mismatch/i.test(err.message),
  );

  // Trailing garbage bytes
  const withTrailing = new Uint8Array(validPing.byteLength + 1);
  withTrailing.set(validPing, 0);
  assert.throws(
    () => decodeFrame(withTrailing),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST" && /length mismatch/i.test(err.message),
  );

  // Oversize payload on encode and decode
  const big = makeFrame({ frameType: FrameType.DATA, payload: new Uint8Array(64) });
  assert.throws(
    () => encodeFrame(big, 32),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST" && /exceeds limit/i.test(err.message),
  );
  const bigWire = encodeFrame(big, 64);
  assert.throws(
    () => decodeFrame(bigWire, 32),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST" && /exceeds limit/i.test(err.message),
  );

  // Out-of-range u64 seq
  assert.throws(
    () => makeFrame({ frameType: FrameType.DATA, seq: -1n }),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST",
  );

  // Missing and invalid JSON headers
  assert.throws(
    () => parseFrameHeader(decodeFrame(validPing)),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST" && /missing JSON header/i.test(err.message),
  );
  const badJsonWire = encodeFrame({
    version: 1,
    frameType: FrameType.DATA,
    flags: 0,
    reqId: 0,
    streamId: 0,
    header: new TextEncoder().encode("{not-json"),
    payload: new Uint8Array(0),
  });
  assert.throws(
    () => parseFrameHeader(decodeFrame(badJsonWire)),
    (err: unknown) => err instanceof ConnektError && err.code === "INVALID_REQUEST" && /invalid JSON header/i.test(err.message),
  );
});

test("Peer protocol handling: logs diagnostic warnings on malformed frames and remains operational for v1/v2 replies", async () => {
  const adapter = new MockPeerAdapter();
  const peer = new ConnektClient({
    lan: { url: "ws://mock/ws" },
    advanced: {
      persistIdentity: false,
      autoReconnect: false,
      transportAdapter: adapter,
    },
  });

  const warnings: string[] = [];
  const origWarn = console.warn;
  console.warn = (...args: unknown[]) => {
    warnings.push(args.map((a) => String(a)).join(" "));
  };

  try {
    const connectPromise = peer.connect();
    // Wait a microtask for HELLO to be sent, then inject HELLO_ACK
    await new Promise((r) => setTimeout(r, 10));
    assert.equal(adapter.sent.length, 1);
    const hello = decodeFrame(adapter.sent[0]);
    assert.equal(hello.frameType, FrameType.HELLO);
    assert.equal(hasFrameSeq(hello), false);

    adapter.inject(
      encodeFrame(
        makeFrame({
          frameType: FrameType.HELLO_ACK,
          headerObj: {
            hub_id: "hub-mock",
            hub_version: "0.3.0",
            accepted_peer_id: peer.peerId,
            heartbeat_interval_ms: 60_000,
          },
        }),
      ),
    );
    await connectPromise;

    // 1. Inject truncated garbage frame -> must warn (not silently swallow!) and not crash.
    adapter.inject(new Uint8Array([0x00, 0x01, 0x02]));
    assert.ok(
      warnings.some((w) => w.includes("[connekt/client]") && w.includes("malformed inbound frame")),
      `expected diagnostic warning, got: ${JSON.stringify(warnings)}`,
    );

    // 2. Inject DATA frame with corrupt JSON header -> must warn and not crash.
    adapter.inject(
      encodeFrame({
        version: 1,
        frameType: FrameType.DATA,
        flags: 0,
        reqId: 0,
        streamId: 0,
        header: new TextEncoder().encode("{{bad"),
        payload: new Uint8Array(0),
      }),
    );
    assert.ok(
      warnings.some((w) => w.includes("malformed DATA header")),
      `expected malformed DATA header warning, got: ${JSON.stringify(warnings)}`,
    );

    // 3. Inject ACK frame -> cleanly ignored (no warning).
    const warnCountBeforeAck = warnings.length;
    const ackPayload = new Uint8Array(8);
    adapter.inject(encodeFrame(makeFrame({ frameType: FrameType.ACK, payload: ackPayload })));
    assert.equal(warnings.length, warnCountBeforeAck);

    // 4. Issue RPC and deliver unsequenced v1 RESP -> resolves cleanly.
    const req1 = peer.channel("echo").requestTo("phone", Payload.of("ping-v1"), 1_000);
    const sentReq1 = decodeFrame(adapter.sent[adapter.sent.length - 1]);
    adapter.inject(
      encodeFrame(
        makeFrame({
          frameType: FrameType.RESP,
          reqId: sentReq1.reqId,
          headerObj: { src: "phone", dst: peer.peerId, ch: "echo" },
          payload: new TextEncoder().encode("pong-v1"),
        }),
      ),
    );
    assert.equal((await req1).text, "pong-v1");

    // 5. Issue RPC and defensively decode a sequenced RESP (FLAG_HAS_SEQ) -> resolves cleanly!
    const req2 = peer.channel("echo").requestTo("phone", Payload.of("ping-v2"), 1_000);
    const sentReq2 = decodeFrame(adapter.sent[adapter.sent.length - 1]);
    adapter.inject(
      encodeFrame(
        makeFrame({
          frameType: FrameType.RESP,
          flags: FLAG_HAS_SEQ,
          reqId: sentReq2.reqId,
          seq: 7n,
          headerObj: { src: "phone", dst: peer.peerId, ch: "echo" },
          payload: new TextEncoder().encode("pong-v2"),
        }),
      ),
    );
    assert.equal((await req2).text, "pong-v2");
  } finally {
    console.warn = origWarn;
    peer.disconnect();
  }
});

test("8A: ConnektClientOptions.onProtocolError receives malformed frame errors and isolates throwing callbacks", async () => {
  const adapter = new MockPeerAdapter();
  const captured: ConnektError[] = [];
  let shouldThrow = false;
  const peer = new ConnektClient({
    lan: { url: "ws://mock/ws" },
    advanced: {
      persistIdentity: false,
      autoReconnect: false,
      transportAdapter: adapter,
      onProtocolError: (err) => {
        captured.push(err);
        if (shouldThrow) {
          throw new Error("user callback exploded");
        }
      },
    },
  });

  const origWarn = console.warn;
  console.warn = () => {};
  try {
    const p = peer.connect();
    await new Promise((r) => setTimeout(r, 10));
    adapter.inject(
      encodeFrame(
        makeFrame({
          frameType: FrameType.HELLO_ACK,
          headerObj: {
            hub_id: "hub-mock",
            hub_version: "0.3.0",
            accepted_peer_id: peer.peerId,
            heartbeat_interval_ms: 60_000,
          },
        }),
      ),
    );
    await p;

    // 1. Malformed binary frame triggers onProtocolError with ConnektError(INVALID_REQUEST)
    adapter.inject(new Uint8Array([0xde, 0xad, 0xbe, 0xef]));
    assert.equal(captured.length, 1);
    assert.ok(captured[0] instanceof ConnektError);
    assert.equal(captured[0].code, "INVALID_REQUEST");

    // 2. Malformed JSON header with a throwing callback must not crash frame processing
    shouldThrow = true;
    adapter.inject(
      encodeFrame({
        version: 1,
        frameType: FrameType.DATA,
        flags: 0,
        reqId: 0,
        streamId: 0,
        header: new TextEncoder().encode("{broken"),
        payload: new Uint8Array(0),
      }),
    );
    assert.equal(captured.length, 2);
    assert.equal(captured[1].code, "INVALID_REQUEST");

    // 3. Subsequent valid RPC still succeeds cleanly after throwing callback
    const req = peer.channel("echo").requestTo("phone", Payload.of("still-ok"), 1_000);
    const sentReq = decodeFrame(adapter.sent[adapter.sent.length - 1]);
    adapter.inject(
      encodeFrame(
        makeFrame({
          frameType: FrameType.RESP,
          reqId: sentReq.reqId,
          headerObj: { src: "phone", dst: peer.peerId, ch: "echo" },
          payload: new TextEncoder().encode("alive"),
        }),
      ),
    );
    assert.equal((await req).text, "alive");
  } finally {
    console.warn = origWarn;
    peer.disconnect();
  }
});

test("Peer only delivers messages, requests and streams after a matching handshake", async (t) => {
  for (const [appId, id, code] of [
    ["beta", "self", "APP_ID_MISMATCH"],
    ["alpha", "other", "INVALID_REQUEST"],
    ["alpha", undefined, "INVALID_REQUEST"],
    ["alpha", "self", undefined],
  ] as const) {
    const adapter = new MockPeerAdapter();
    const peer = new ConnektClient({
      appId: "alpha", advanced: { autoReconnect: false, persistIdentity: false, transportAdapter: adapter },
    });
    t.after(() => peer.disconnect());
    const seen: string[] = [];
    const channel = peer.channel("notice");
    channel.onMessage(() => seen.push("message"));
    channel.onRequest(() => { seen.push("request"); return "ok"; });
    channel.onStream((stream) => { seen.push("stream"); stream.cancel(); });
    const injectTraffic = () => {
      const headerObj = { src: "pc", dst: peer.peerId, ch: "notice" };
      adapter.inject(encodeFrame(makeFrame({ frameType: FrameType.DATA, headerObj })));
      adapter.inject(encodeFrame(makeFrame({ frameType: FrameType.REQ, reqId: 1, headerObj })));
      adapter.inject(encodeFrame(makeFrame({ frameType: FrameType.STREAM_OPEN, streamId: 2, headerObj })));
    };
    const connecting = peer.connect("ws://mock/ws");
    await Promise.resolve();
    assert.equal(decodeFrame(adapter.sent[0]).frameType, FrameType.HELLO);
    injectTraffic();
    assert.deepEqual(seen, []);
    adapter.inject(encodeFrame(makeFrame({
      frameType: FrameType.HELLO_ACK,
      headerObj: { app_id: appId, accepted_peer_id: id === "self" ? peer.peerId : id, heartbeat_interval_ms: 60_000 },
    })));
    // The next frames can arrive before the connect() promise resumes.
    injectTraffic();
    if (code) {
      await assert.rejects(connecting, { code });
      assert.equal(adapter.isOpen, false);
      assert.deepEqual(seen, []);
      assert.equal(adapter.sent.length, 1, "only HELLO may be sent to an unverified Hub");
    } else {
      await connecting;
      assert.deepEqual(seen, ["message", "request", "stream"]);
    }
  }
});
