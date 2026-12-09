import assert from "node:assert/strict";
import crypto from "node:crypto";
import http from "node:http";
import type net from "node:net";
import test, { type TestContext } from "node:test";
import { HubControl, ConnektError, InboundStream } from "../src/control.ts";
import {
  Connekt,
  ConnektClient,
  resolveHubUrl,
  type InboundStream as ClientInboundStreamHandle,
  type PeerTransportAdapter,
  type PeerTransportCallbacks,
} from "../src/client.ts";
import {
  decodeFrame,
  encodeFrame,
  FLAG_IS_ERROR,
  FrameType,
  isFrameError,
  makeFrame,
  parseFrameHeader,
  type HelloHeader,
  type RouteHeader,
} from "../src/protocol.ts";

const WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

function buildWsFrame(opcode: number, payload: Buffer): Buffer {
  const len = payload.length;
  let head: Buffer;
  if (len < 126) {
    head = Buffer.from([0x80 | opcode, len]);
  } else if (len <= 0xffff) {
    head = Buffer.alloc(4);
    head[0] = 0x80 | opcode;
    head[1] = 126;
    head.writeUInt16BE(len, 2);
  } else {
    head = Buffer.alloc(10);
    head[0] = 0x80 | opcode;
    head[1] = 127;
    head.writeBigUInt64BE(BigInt(len), 2);
  }
  return Buffer.concat([head, payload]);
}

function parseClientWsFrames(buf: Buffer): { frames: Array<{ opcode: number; payload: Buffer }>; rest: Buffer } {
  const frames: Array<{ opcode: number; payload: Buffer }> = [];
  let offset = 0;
  while (offset + 2 <= buf.length) {
    const opcode = buf[offset] & 0x0f;
    const masked = (buf[offset + 1] & 0x80) !== 0;
    let len = buf[offset + 1] & 0x7f;
    let pos = offset + 2;
    if (len === 126) {
      if (pos + 2 > buf.length) break;
      len = buf.readUInt16BE(pos);
      pos += 2;
    } else if (len === 127) {
      if (pos + 8 > buf.length) break;
      len = Number(buf.readBigUInt64BE(pos));
      pos += 8;
    }
    const maskLen = masked ? 4 : 0;
    if (pos + maskLen + len > buf.length) break;
    const mask = masked ? buf.subarray(pos, pos + 4) : null;
    pos += maskLen;
    const payload = Buffer.from(buf.subarray(pos, pos + len));
    if (mask) {
      for (let i = 0; i < payload.length; i++) {
        payload[i] ^= mask[i & 3];
      }
    }
    frames.push({ opcode, payload });
    offset = pos + len;
  }
  return { frames, rest: buf.subarray(offset) };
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

async function connectMockPeer(): Promise<{ peer: ConnektClient; adapter: MockPeerAdapter }> {
  const adapter = new MockPeerAdapter();
  const peer = new ConnektClient({
    lan: { url: "ws://mock/ws" },
    advanced: {
      persistIdentity: false,
      autoReconnect: false,
      transportAdapter: adapter,
    },
  });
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
  return { peer, adapter };
}

test("M2-JS Control: InboundStream enforces byte and chunk limits, aborts upstream, and frees backlog on cancel", async () => {
  const terminated: Array<{ sid: number; code: string; msg: string }> = [];
  const fakeClient = {
    _terminateInboundStream(sid: number, code: string, msg: string) {
      terminated.push({ sid, code, msg });
    },
  } as unknown as HubControl;

  // 1. Byte-budget overflow on stalled consumer
  const s1 = new InboundStream(fakeClient, 10, "dev/a", "files", {}, 1024, 100);
  s1._pushChunk(new Uint8Array(512));
  s1._pushChunk(new Uint8Array(512));
  assert.equal(s1.isFinished, false);
  // Exceeding 1024 bytes must trigger overflow, clear backlog, and notify upstream
  s1._pushChunk(new Uint8Array(1));
  assert.equal(s1.isFinished, true);
  assert.equal(terminated.length, 1);
  assert.equal(terminated[0].sid, 10);
  assert.equal(terminated[0].code, "STREAM_CANCELLED");
  assert.match(terminated[0].msg, /overflow/i);

  await assert.rejects(
    async () => {
      for await (const _chunk of s1) {
        // Should throw overflow error immediately instead of silently truncating
      }
    },
    (err: unknown) => err instanceof ConnektError && err.code === "STREAM_CANCELLED",
  );

  // 2. Chunk-count limit overflow on many tiny chunks
  const s2 = new InboundStream(fakeClient, 12, "dev/a", "tiny", {}, 1024 * 1024, 3);
  s2._pushChunk(new Uint8Array([1]));
  s2._pushChunk(new Uint8Array([2]));
  s2._pushChunk(new Uint8Array([3]));
  assert.equal(s2.isFinished, false);
  s2._pushChunk(new Uint8Array([4]));
  assert.equal(s2.isFinished, true);
  assert.equal(terminated.length, 2);
  assert.equal(terminated[1].sid, 12);
  assert.equal(terminated[1].code, "STREAM_CANCELLED");

  // 3. Early break after EOF already queued releases queued chunks without hanging
  const s3 = new InboundStream(fakeClient, 14, "dev/a", "early", {}, 4096, 16);
  s3._pushChunk(new Uint8Array([10]));
  s3._pushChunk(new Uint8Array([20]));
  s3._pushClose(true);
  const seen: number[] = [];
  for await (const c of s3) {
    seen.push(c.bytes[0]);
    break;
  }
  assert.deepEqual(seen, [10]);
  assert.equal(s3.isFinished, true);
});

test("M2-JS Control: real 16 MiB default cap triggers over Control WS while active >16 MiB transfer succeeds", async () => {
  const clientMessages: Array<Record<string, unknown>> = [];
  const control: { connection?: { sendText(t: string): void; sendBin(b: Buffer): void } } = {};
  const sockets = new Set<net.Socket>();
  const server = http.createServer((_req, res) => {
    res.writeHead(404);
    res.end();
  });
  server.on("upgrade", (req, socket: net.Socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
    const key = req.headers["sec-websocket-key"] as string;
    const accept = crypto.createHash("sha1").update(key + WS_GUID).digest("base64");
    socket.write(
      "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" +
        `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    let rxBuf: Buffer = Buffer.alloc(0);
    socket.on("data", (chunk: Buffer) => {
      rxBuf = Buffer.concat([rxBuf, chunk]);
      const parsed = parseClientWsFrames(rxBuf);
      rxBuf = parsed.rest;
      for (const f of parsed.frames) {
        if (f.opcode === 0x1) {
          clientMessages.push(JSON.parse(f.payload.toString("utf8")));
        }
      }
    });
    control.connection = {
      sendText: (t) => socket.write(buildWsFrame(0x1, Buffer.from(t, "utf8"))),
      sendBin: (b) => socket.write(buildWsFrame(0x2, b)),
    };
    control.connection.sendText(JSON.stringify({ event: "peer_list", peers: [] }));
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", () => r()));
  const addr = server.address();
  assert.ok(addr && typeof addr !== "string");

  const client = new HubControl({ baseUrl: `http://127.0.0.1:${addr.port}` });
  const stalledGate = Promise.withResolvers<void>();
  let stalledError: unknown = null;
  let stalledDone: Promise<void> | null = null;
  let fastTotalBytes = 0;
  let fastChecksum = 0;
  const fastDone = Promise.withResolvers<void>();

  client.channel("stalled").onStream((stream) => {
    stalledDone = (async () => {
      await stalledGate.promise;
      try {
        for await (const _c of stream) {
          // Consume only after release
        }
      } catch (err) {
        stalledError = err;
      }
    })();
    return stalledDone;
  });

  client.channel("fast").onStream(async (stream) => {
    for await (const c of stream) {
      fastTotalBytes += c.bytes.byteLength;
      fastChecksum = (fastChecksum + c.bytes[0]) & 0xffffffff;
    }
    fastDone.resolve();
  });

  try {
    await client.connect();
    const activeConn = control.connection;
    assert.ok(activeConn);

    // 1. Stalled stream exceeds 16 MiB default cap (257 x 64 KiB)
    activeConn.sendText(
      JSON.stringify({ event: "stream_open", stream_id: 20, src: "dev/1", ch: "stalled", meta: {} }),
    );
    const chunk64k = Buffer.alloc(4 + 64 * 1024);
    chunk64k.writeUInt32BE(20, 0);
    for (let i = 0; i < 257; i++) {
      activeConn.sendBin(chunk64k);
    }

    // Wait for upstream STREAM_CANCELLED notice
    const deadline = Date.now() + 3_000;
    while (
      Date.now() < deadline &&
      !clientMessages.some((m) => m.action === "stream_close" && m.stream_id === 20)
    ) {
      await new Promise((r) => setTimeout(r, 15));
    }
    const cancelMsg = clientMessages.find((m) => m.action === "stream_close" && m.stream_id === 20);
    assert.ok(cancelMsg, "overflow must send stream_close upstream");
    assert.equal(cancelMsg.ok, false);
    assert.equal(cancelMsg.err_code, "STREAM_CANCELLED");

    stalledGate.resolve();
    await stalledDone;
    assert.ok(stalledError instanceof ConnektError);
    assert.equal(stalledError.code, "STREAM_CANCELLED");

    // 2. Active consumer reads 18 MiB (> 16 MiB buffer cap) cleanly with exact integrity
    activeConn.sendText(
      JSON.stringify({ event: "stream_open", stream_id: 22, src: "dev/1", ch: "fast", meta: {} }),
    );
    let expectedChecksum = 0;
    const totalChunks = 288; // 288 * 64 KiB = 18 MiB
    for (let i = 0; i < totalChunks; i++) {
      const frame = Buffer.alloc(4 + 64 * 1024);
      frame.writeUInt32BE(22, 0);
      frame[4] = i & 0xff;
      expectedChecksum = (expectedChecksum + (i & 0xff)) & 0xffffffff;
      activeConn.sendBin(frame);
      if (i % 16 === 15) {
        await new Promise((r) => setImmediate(r));
      }
    }
    activeConn.sendText(JSON.stringify({ event: "stream_close", stream_id: 22, ok: true }));
    await fastDone.promise;
    assert.equal(fastTotalBytes, totalChunks * 64 * 1024);
    assert.equal(fastChecksum, expectedChecksum);
  } finally {
    client.close();
    for (const s of sockets) s.destroy();
    await new Promise<void>((r) => server.close(() => r()));
  }
});

test("M2-JS Peer: ClientInboundStream enforces 16 MiB and 4096-chunk caps, aborts upstream, and streams >16 MiB when active", async () => {
  const { peer, adapter } = await connectMockPeer();

  const stalledGate = Promise.withResolvers<void>();
  let stalledErr: unknown = null;
  let stalledTask: Promise<void> | null = null;

  const tiny: { stream?: ClientInboundStreamHandle } = {};
  const tinyGate = Promise.withResolvers<void>();
  let tinyErr: unknown = null;
  let tinyTask: Promise<void> | null = null;

  let fastBytes = 0;
  const fastDone = Promise.withResolvers<void>();

  peer.channel("stalled_bytes").onStream((stream) => {
    stalledTask = (async () => {
      await stalledGate.promise;
      try {
        for await (const _c of stream) {
          // Consumed after overflow
        }
      } catch (err) {
        stalledErr = err;
      }
    })();
    return stalledTask;
  });

  peer.channel("stalled_chunks").onStream((stream) => {
    tiny.stream = stream;
    tinyTask = (async () => {
      await tinyGate.promise;
      try {
        for await (const _c of stream) {
          // Consumed after overflow
        }
      } catch (err) {
        tinyErr = err;
      }
    })();
    return tinyTask;
  });

  peer.channel("fast_peer").onStream(async (stream) => {
    for await (const c of stream) {
      fastBytes += c.bytes.byteLength;
    }
    fastDone.resolve();
  });

  try {
    // 1. Byte cap (16 MiB) overflow on stalled ClientInboundStream
    adapter.inject(
      encodeFrame(
        makeFrame({
          frameType: FrameType.STREAM_OPEN,
          streamId: 100,
          headerObj: { src: "phone", dst: peer.peerId, ch: "stalled_bytes" },
        }),
      ),
    );
    const payload64k = new Uint8Array(64 * 1024);
    const chunkFrame100 = encodeFrame(
      makeFrame({ frameType: FrameType.STREAM_CHUNK, streamId: 100, payload: payload64k }),
    );
    for (let i = 0; i < 257; i++) {
      adapter.inject(chunkFrame100);
    }

    const closeFrame100 = adapter.sent
      .map((b) => decodeFrame(b))
      .find((f) => f.frameType === FrameType.STREAM_CLOSE && f.streamId === 100);
    assert.ok(closeFrame100, "ClientInboundStream overflow must send STREAM_CLOSE upstream");
    assert.equal(isFrameError(closeFrame100), true);
    assert.equal(parseFrameHeader<RouteHeader>(closeFrame100).err_code, "STREAM_CANCELLED");

    stalledGate.resolve();
    await stalledTask;
    assert.ok(stalledErr instanceof ConnektError && stalledErr.code === "STREAM_CANCELLED");

    // 2. Chunk-count cap (4096) overflow with 1-byte chunks
    adapter.inject(
      encodeFrame(
        makeFrame({
          frameType: FrameType.STREAM_OPEN,
          streamId: 102,
          headerObj: { src: "phone", dst: peer.peerId, ch: "stalled_chunks" },
        }),
      ),
    );
    const tinyChunkFrame = encodeFrame(
      makeFrame({ frameType: FrameType.STREAM_CHUNK, streamId: 102, payload: new Uint8Array([1]) }),
    );
    for (let i = 0; i < 4097; i++) {
      adapter.inject(tinyChunkFrame);
    }
    assert.equal(tiny.stream?.isFinished, true);
    const closeFrame102 = adapter.sent
      .map((b) => decodeFrame(b))
      .find((f) => f.frameType === FrameType.STREAM_CLOSE && f.streamId === 102);
    assert.ok(closeFrame102, "chunk-count overflow must send STREAM_CLOSE upstream");
    assert.equal(parseFrameHeader<RouteHeader>(closeFrame102).err_code, "STREAM_CANCELLED");

    tinyGate.resolve();
    await tinyTask;
    assert.ok(tinyErr instanceof ConnektError && tinyErr.code === "STREAM_CANCELLED");

    // 3. Active consumer reads 18 MiB (> 16 MiB cap) cleanly
    adapter.inject(
      encodeFrame(
        makeFrame({
          frameType: FrameType.STREAM_OPEN,
          streamId: 104,
          headerObj: { src: "phone", dst: peer.peerId, ch: "fast_peer" },
        }),
      ),
    );
    const chunkFrame104 = encodeFrame(
      makeFrame({ frameType: FrameType.STREAM_CHUNK, streamId: 104, payload: payload64k }),
    );
    for (let i = 0; i < 288; i++) {
      adapter.inject(chunkFrame104);
      if (i % 16 === 15) {
        await new Promise((r) => setImmediate(r));
      }
    }
    adapter.inject(encodeFrame(makeFrame({ frameType: FrameType.STREAM_CLOSE, streamId: 104 })));
    await fastDone.promise;
    assert.equal(fastBytes, 288 * 64 * 1024);
  } finally {
    peer.disconnect();
  }
});

test("B5-JS: ClientOutboundStream.tryWrite is atomic (0 chunks sent on false) for custom adapters and BrowserWsAdapter", async () => {
  // 1. Round 3 exact reproducer: custom adapter exposing only boolean canSend()
  const sentChunks: number[] = [];
  const customAdapter: PeerTransportAdapter & { callbacks?: PeerTransportCallbacks } = {
    kind: "lan",
    isOpen: true,
    async connect(_url, callbacks) {
      this.callbacks = callbacks;
    },
    disconnect() {
      (this as { isOpen: boolean }).isOpen = false;
    },
    canSend() {
      return sentChunks.length === 0;
    },
    sendFrame(buf) {
      const f = decodeFrame(buf);
      if (f.frameType === FrameType.STREAM_CHUNK) {
        sentChunks.push(f.payload.length);
      }
    },
  };
  const customPeer = new ConnektClient({
    lan: { url: "ws://mock/ws" },
    advanced: {
      persistIdentity: false,
      autoReconnect: false,
      transportAdapter: customAdapter,
    },
  });
  const cp = customPeer.connect();
  await new Promise((r) => setTimeout(r, 10));
  customAdapter.callbacks!.onFrame(
    encodeFrame(
      makeFrame({
        frameType: FrameType.HELLO_ACK,
        headerObj: {
          hub_id: "hub-r3",
          hub_version: "0.3.0",
          accepted_peer_id: customPeer.peerId,
          heartbeat_interval_ms: 60_000,
        },
      }),
    ),
  );
  await cp;
  try {
    const out = customPeer.channel("sample").openStream("pc");
    // 65,537 bytes = 2 chunks -> custom boolean-only adapter cannot guarantee 2-frame capacity -> 0 bytes sent!
    assert.equal(out.tryWrite(new Uint8Array(65_537)), false);
    assert.deepEqual(sentChunks, [], "rejected multi-chunk tryWrite must emit 0 chunks");

    // Single chunk (<= 65,536 bytes) succeeds atomically while canSend() is true
    assert.equal(out.tryWrite(new Uint8Array(65_536)), true);
    assert.deepEqual(sentChunks, [65_536]);

    // Subsequent write when canSend() is false rejects with 0 extra chunks
    assert.equal(out.tryWrite(new Uint8Array(1)), false);
    assert.deepEqual(sentChunks, [65_536]);
  } finally {
    customPeer.disconnect();
  }

  // 2. Real BrowserWsAdapter byte-budget enforcement with controlled WebSocket.bufferedAmount
  const origWebSocket = globalThis.WebSocket;
  class ControlledMockWebSocket {
    static instance?: ControlledMockWebSocket;
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;
    readyState = 1;
    binaryType = "arraybuffer";
    bufferedAmount = 0;
    sent: Uint8Array[] = [];
    events: Record<string, Array<(evt: unknown) => void>> = {};
    constructor(_url: string) {
      ControlledMockWebSocket.instance = this;
      queueMicrotask(() => this.emit("open", {}));
    }
    addEventListener(kind: string, fn: (evt: unknown) => void) {
      (this.events[kind] ||= []).push(fn);
    }
    emit(kind: string, evt: unknown) {
      for (const fn of this.events[kind] || []) fn(evt);
    }
    send(data: Uint8Array) {
      this.sent.push(new Uint8Array(data));
      this.bufferedAmount += data.byteLength;
    }
    close() {
      this.readyState = 3;
    }
  }
  globalThis.WebSocket = ControlledMockWebSocket as unknown as typeof WebSocket;
  try {
    const wsPeer = new ConnektClient({
      lan: { url: "ws://mock-ws/ws" },
      advanced: {
        persistIdentity: false,
        autoReconnect: false,
      },
    });
    const wp = wsPeer.connect();
    await new Promise((r) => setTimeout(r, 10));
    const mockWs = ControlledMockWebSocket.instance;
    assert.ok(mockWs);
    const ackBytes = encodeFrame(
      makeFrame({
        frameType: FrameType.HELLO_ACK,
        headerObj: {
          hub_id: "hub-ws",
          hub_version: "0.3.0",
          accepted_peer_id: wsPeer.peerId,
          heartbeat_interval_ms: 60_000,
        },
      }),
    );
    mockWs.emit("message", {
      data: ackBytes.buffer.slice(ackBytes.byteOffset, ackBytes.byteOffset + ackBytes.byteLength),
    });
    await wp;

    const out = wsPeer.channel("sample").openStream("pc");
    mockWs.sent.length = 0;
    mockWs.bufferedAmount = 0;

    // 2a. Multi-chunk 65,537 bytes succeeds cleanly when within 4 MiB WS budget
    assert.equal(out.tryWrite(new Uint8Array(65_537)), true);
    const okLens = mockWs.sent.map((b) => decodeFrame(b).payload.byteLength);
    assert.deepEqual(okLens, [65_536, 1]);

    // 2b. Only room for 1 chunk (65,560 bytes left, while 2 chunks need 65,575) -> rejects with 0 chunks!
    mockWs.sent.length = 0;
    mockWs.bufferedAmount = 4 * 1024 * 1024 - 65_560;
    assert.equal(out.tryWrite(new Uint8Array(65_537)), false);
    assert.equal(mockWs.sent.length, 0, "BrowserWsAdapter must not emit partial chunks on false");

    // 2c. Single chunk that fits the remaining 65,560 bytes succeeds (65,536 + 19 = 65,555 <= 65,560)
    assert.equal(out.tryWrite(new Uint8Array(65_536)), true);
    assert.equal(mockWs.sent.length, 1);

    // 2d. Oversized batch (> 4 MiB) rejects atomically with 0 chunks even at bufferedAmount === 0
    mockWs.sent.length = 0;
    mockWs.bufferedAmount = 0;
    assert.equal(out.tryWrite(new Uint8Array(4 * 1024 * 1024)), false);
    assert.equal(mockWs.sent.length, 0);

    wsPeer.disconnect();
  } finally {
    globalThis.WebSocket = origWebSocket;
  }
});

test("B5-JS Control: OutboundStream.tryWrite enforces full-batch byte budget with 0 partial frames on false", async () => {
  const origWebSocket = globalThis.WebSocket;
  class ControlMockWebSocket {
    static instance?: ControlMockWebSocket;
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;
    readyState = 1;
    binaryType = "arraybuffer";
    bufferedAmount = 0;
    binaryFrames: Uint8Array[] = [];
    events: Record<string, Array<(evt: unknown) => void>> = {};
    constructor(_url: string) {
      ControlMockWebSocket.instance = this;
      queueMicrotask(() => {
        this.emit("open", {});
        this.emit("message", { data: JSON.stringify({ event: "peer_list", peers: [] }) });
      });
    }
    addEventListener(kind: string, fn: (evt: unknown) => void) {
      (this.events[kind] ||= []).push(fn);
    }
    emit(kind: string, evt: unknown) {
      for (const fn of this.events[kind] || []) fn(evt);
    }
    send(data: string | Uint8Array) {
      if (data instanceof Uint8Array) {
        this.binaryFrames.push(new Uint8Array(data));
        this.bufferedAmount += data.byteLength;
      }
    }
    close() {
      this.readyState = 3;
    }
  }
  globalThis.WebSocket = ControlMockWebSocket as unknown as typeof WebSocket;
  try {
    const client = new HubControl({ baseUrl: "http://127.0.0.1:9527" });
    await client.connect(500);
    const mockWs = ControlMockWebSocket.instance;
    assert.ok(mockWs);

    const out = client.channel("files").openStream("dev/1");

    // 1. Full 2-chunk write (65,537 bytes + 8 header bytes = 65,545) succeeds when buffer has room
    mockWs.bufferedAmount = 0;
    assert.equal(out.tryWrite(new Uint8Array(65_537)), true);
    assert.deepEqual(
      mockWs.binaryFrames.map((f) => f.byteLength - 4),
      [65_536, 1],
    );

    // 2. Remaining capacity (65,542 bytes) fits 1 chunk (65,540) but NOT 2 chunks (65,545) -> 0 frames sent!
    mockWs.binaryFrames.length = 0;
    mockWs.bufferedAmount = 4 * 1024 * 1024 - 65_542;
    assert.equal(out.tryWrite(new Uint8Array(65_537)), false);
    assert.equal(mockWs.binaryFrames.length, 0, "Control tryWrite must send 0 frames on false");

    // 3. Batch larger than 4 MiB ceiling rejects atomically with 0 frames even when buffer is empty
    mockWs.bufferedAmount = 0;
    assert.equal(out.tryWrite(new Uint8Array(5 * 1024 * 1024)), false);
    assert.equal(mockWs.binaryFrames.length, 0);

    const sent: Array<string | Uint8Array> = [];
    mockWs.send = (data) => {
      if (data instanceof Uint8Array && sent.length === 1) throw new Error("second send failed");
      sent.push(data);
    };
    assert.throws(() => out.tryWrite(new Uint8Array(65_537)), { code: "STREAM_CANCELLED" });
    assert.equal(out.isClosed, true);
    assert.equal(out.tryWrite("retry"), false);
    assert.equal(sent.length, 2);
    assert.ok(sent[0] instanceof Uint8Array);
    const close = JSON.parse(String(sent[1]));
    assert.equal(close.action, "stream_close");
    assert.equal(close.ok, false);

    client.close();
  } finally {
    globalThis.WebSocket = origWebSocket;
  }
});

class AutoAckPeerAdapter extends MockPeerAdapter {
  hellos: HelloHeader[] = [];

  availableSendBytes(): number {
    return 4 * 1024 * 1024;
  }

  sendFrame(bytes: Uint8Array): void {
    super.sendFrame(bytes);
    const frame = decodeFrame(bytes);
    if (frame.frameType !== FrameType.HELLO) return;
    const hello = parseFrameHeader<HelloHeader>(frame);
    this.hellos.push(hello);
    this.inject(encodeFrame(makeFrame({
      frameType: FrameType.HELLO_ACK,
      headerObj: { accepted_peer_id: hello.peer_id, heartbeat_interval_ms: 60_000 },
    })));
  }
}

test("Concurrent peer sends share one writable slot and never cross a reconnect", { timeout: 2000 }, async () => {
  const adapter = new AutoAckPeerAdapter();
  const peer = new ConnektClient({ advanced: { transportAdapter: adapter, persistIdentity: false } });
  const channel = peer.channel("demo");
  let writable = true;
  const delivered: string[] = [];
  const send = adapter.sendFrame.bind(adapter);
  adapter.canSend = () => writable;
  adapter.sendFrame = (bytes) => {
    const frame = decodeFrame(bytes);
    if (frame.frameType === FrameType.DATA) {
      assert.ok(writable, "another send took the last slot");
      writable = false;
      delivered.push(new TextDecoder().decode(frame.payload));
      setImmediate(() => { writable = true; });
    }
    send(bytes);
  };
  try {
    await peer.connect("ws://a/ws");
    await Promise.all(["a", "b", "c", "d"].map((value) => channel.send(value)));
    assert.deepEqual(delivered, ["a", "b", "c", "d"]);
    const old = ["old1", "old2"].map((value) => assert.rejects(channel.send(value), { code: "PEER_OFFLINE" }));
    await peer.connect("ws://b/ws");
    await Promise.all(old);
    await channel.send("new");
    assert.deepEqual(delivered, ["a", "b", "c", "d", "new"]);
  } finally {
    peer.disconnect();
  }
});

for (const format of ["header", "payload"] as const) {
  test(`peer list ${format} exposes the Hub's path metrics and preserves legacy peers`, { timeout: 2000 }, async () => {
    const adapter = new AutoAckPeerAdapter();
    const client = new ConnektClient({ advanced: { transportAdapter: adapter, persistIdentity: false } });
    try {
      await client.connect("ws://roster/ws");
      const path = {
        transport: "lan", group: "wifi", healthy: true, rtt_ms: 17, jitter_ms: 3,
        tx_bytes_per_sec: 256, rx_bytes_per_sec: 64, queued_bytes: 8, future_field: "kept",
      };
      const legacy = { peer_id: "legacy" };
      const peers = [
        { peer_id: "phone", connection: { paths: [path] } },
        legacy,
        { peer_id: "old-hub", connection: { active: "lan" } },
      ];
      if (format === "payload") {
        for (let i = 0; i < 3000; i++) peers.push({ peer_id: `additional-peer-${i}` });
      }
      const notified = Promise.withResolvers<typeof client.peers>();
      client.onPeersChanged(notified.resolve);
      const payload = new TextEncoder().encode(JSON.stringify({ peers }));
      if (format === "payload") assert.ok(payload.length > 65535);
      adapter.inject(encodeFrame(makeFrame({
        frameType: FrameType.PEER_LIST,
        headerObj: format === "header" ? { peers } : { body: "peers_json_v1" },
        payload: format === "payload" ? payload : undefined,
      })));
      for (const snapshot of [client.peers, await notified.promise]) {
        assert.deepEqual(snapshot[0].connection?.paths[0], {
          ...path, rttMs: 17, jitterMs: 3, txBytesPerSec: 256, rxBytesPerSec: 64, queuedBytes: 8,
        });
        assert.deepEqual(snapshot[1], legacy);
        assert.deepEqual(snapshot[2], peers[2]);
      }
    } finally { client.disconnect(); }
  });
}

test("large peer snapshots are decoded from a single complete payload", async () => {
  const adapter = new AutoAckPeerAdapter();
  const client = new ConnektClient({ advanced: { transportAdapter: adapter, persistIdentity: false } });
  try {
    await client.connect("ws://large/ws");
    assert.ok(adapter.hellos.at(-1)?.caps?.includes("peer_list_payload_v1"));
    const peers = Array.from({ length: 2000 }, (_, i) => ({ peer_id: "peer-" + i, app_name: "A long application name" }));
    const payload = new TextEncoder().encode(JSON.stringify({ peers }));
    assert.ok(payload.length > 65535);
    adapter.inject(encodeFrame(makeFrame({ frameType: FrameType.PEER_LIST, headerObj: {body: "peers_json_v1"}, payload })));
    assert.equal(client.peers.length, 2000);
    assert.equal(client.peers.at(-1)?.peer_id, "peer-1999");
  } finally { client.disconnect(); }
});

test("a blocked message send queue enforces both budgets and releases them after its deadline", async () => {
  const adapter = new AutoAckPeerAdapter();
  const peer = new ConnektClient({ advanced: { transportAdapter: adapter, persistIdentity: false, sendQueueTimeoutMs: 150 } });
  try {
    await peer.connect("ws://a/ws");
    adapter.canSend = () => false;
    const channel = peer.channel("queue");
    const large = channel.send(new Uint8Array(16 * 1024 * 1024));
    await assert.rejects(channel.send("x"), { code: "QUEUE_FULL" });
    const many = Array.from({ length: 1023 }, () => channel.send(""));
    await assert.rejects(channel.send(""), { code: "QUEUE_FULL" });
    await Promise.all([large, ...many].map(p => assert.rejects(p, { code: "TIMEOUT" })));
    adapter.canSend = () => true;
    await channel.send("after");
  } finally { peer.disconnect(); }
});

test("A state listener switching Hub supersedes the old automatic retry", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const adapter = new AutoAckPeerAdapter();
  const peer = new ConnektClient({ advanced: { transportAdapter: adapter, persistIdentity: false } });
  try {
    await peer.connect("ws://a/ws");
    const switched = Promise.withResolvers<void>();
    const sub = peer.onStateChanged((state) => {
      if (state.status !== "connecting") return;
      sub.cancel();
      switched.resolve(peer.connect("ws://b/ws"));
    });
    adapter.callbacks!.onClose();
    await switched.promise;
    t.mock.timers.tick(500);
    await Promise.resolve();
    assert.equal(adapter.hellos.length, 2);
    assert.equal(peer.isConnected, true);
  } finally {
    peer.disconnect();
    t.mock.timers.reset();
  }
});

test("Web Clients share a device ID and Hub URL but keep distinct routes, and can opt out", async () => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  const items = new Map([["connekt.client.device_id", "web:existing"]]);
  const access: string[] = [];
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem(key: string) {
        access.push(key);
        return items.get(key) ?? null;
      },
      setItem(key: string, value: string) {
        access.push(key);
        items.set(key, value);
      },
    },
  });
  const first = new AutoAckPeerAdapter();
  const second = new AutoAckPeerAdapter();
  const a = new ConnektClient({ advanced: { transportAdapter: first } });
  const b = new ConnektClient({ advanced: { transportAdapter: second } });
  const singleton = new AutoAckPeerAdapter();
  let calls = 0;
  const sub = Connekt.channel("notice").onMessage(() => calls++);
  try {
    const url = "ws://mock/ws";
    await Connekt.connect({ lan: { url }, advanced: { persistIdentity: false, transportAdapter: singleton } });
    assert.deepEqual(access, []);
    assert.notEqual(singleton.hellos[0].device_id, "web:existing");
    singleton.inject(encodeFrame(makeFrame({
      frameType: FrameType.DATA,
      headerObj: { src: "pc", dst: Connekt.peerId, ch: "notice" },
    })));
    assert.equal(calls, 1);
    await Promise.all([a.connect(url), b.connect(url)]);
    assert.equal(first.hellos[0].device_id, "web:existing");
    assert.equal(second.hellos[0].device_id, "web:existing");
    assert.notEqual(first.hellos[0].peer_id, second.hellos[0].peer_id);
    assert.equal(items.get("connekt.client.last_hub_url"), url);
    assert.equal(resolveHubUrl(), url);
    assert.equal(resolveHubUrl(undefined, true, "other-app"), null);
    await a.connect(url);
    assert.equal(first.hellos.length, 1);
    a.disconnect();
    await a.connect();
    assert.equal(first.hellos[0].peer_id, first.hellos[1].peer_id);
  } finally {
    sub.cancel();
    Connekt.disconnect();
    a.disconnect();
    b.disconnect();
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else Reflect.deleteProperty(globalThis, "localStorage");
  }
});

test("Peer reconnect invalidates old requests, deferred responses, and stream handles even with a shared adapter", async () => {
  const adapter = new AutoAckPeerAdapter();
  const peer = new ConnektClient({ advanced: { persistIdentity: false, transportAdapter: adapter } });
  const channel = peer.channel("work");
  const gate = Promise.withResolvers<void>();
  channel.onRequest(async (req) => {
    await gate.promise;
    if (req.reqId === 2) throw new Error("old failure");
    return "ok";
  });
  const request = (reqId: number) => adapter.inject(encodeFrame(makeFrame({
    frameType: FrameType.REQ, reqId, headerObj: { src: "pc", dst: peer.peerId, ch: "work" },
  })));
  try {
    await peer.connect("ws://a/ws");
    const stream = channel.openStream();
    const pending = assert.rejects(channel.request("old"), { code: "PEER_OFFLINE" });
    request(1);
    request(2);
    await peer.connect("ws://b/ws");
    await pending;
    assert.equal(stream.isClosed, true);
    await assert.rejects(stream.write("old bytes"), { code: "PEER_OFFLINE" });
    assert.equal(stream.tryWrite("old bytes"), false);
    gate.resolve();
    request(3);
    await new Promise((resolve) => setImmediate(resolve));
    const frames = adapter.sent.map((b) => decodeFrame(b));
    assert.deepEqual(frames.filter((f) => f.frameType === FrameType.RESP).map((f) => f.reqId), [3]);
    assert.equal(frames.some((f) => f.frameType === FrameType.STREAM_CHUNK), false);
  } finally {
    peer.disconnect();
  }
});

test("Peer tryWrite aborts after a partial send and never reports a retryable false", async () => {
  const adapter = new AutoAckPeerAdapter();
  const peer = new ConnektClient({ advanced: { persistIdentity: false, transportAdapter: adapter } });
  const send = adapter.sendFrame.bind(adapter);
  let chunks = 0;
  adapter.sendFrame = (data) => {
    if (decodeFrame(data).frameType === FrameType.STREAM_CHUNK && ++chunks === 2) {
      throw new Error("second send failed");
    }
    send(data);
  };
  try {
    await peer.connect("ws://a/ws");
    const stream = peer.channel("files").openStream();
    assert.throws(() => stream.tryWrite(new Uint8Array(65_537)), { code: "STREAM_CANCELLED" });
    assert.equal(stream.isClosed, true);
    assert.equal(stream.tryWrite("retry"), false);
    const frames = adapter.sent.map((b) => decodeFrame(b));
    assert.equal(frames.filter((f) => f.frameType === FrameType.STREAM_CHUNK).length, 1);
    const close = frames.at(-1)!;
    assert.equal(close.frameType, FrameType.STREAM_CLOSE);
    assert.ok(isFrameError(close));
  } finally {
    peer.disconnect();
  }
});

test("Web Client keeps outgoing odd stream IDs separate from incoming even IDs", async t => {
  t.mock.method(console, "warn", () => {});
  const adapter = new AutoAckPeerAdapter();
  const client = await ConnektClient.connect({ lan: { url: "ws://mock/ws" }, advanced: { persistIdentity: false, transportAdapter: adapter } });
  t.after(() => client.disconnect());
  const channel = client.channel("files");
  const first = channel.openStream();
  const second = channel.openStream();
  assert.deepEqual([first.streamId, second.streamId], [1, 3]);
  const incoming: ClientInboundStreamHandle[] = [];
  const gate = Promise.withResolvers<void>();
  channel.onStream(stream => {
    incoming.push(stream);
    return gate.promise;
  });
  for (const streamId of [0, 1, 2]) {
    adapter.inject(encodeFrame(makeFrame({
      frameType: FrameType.STREAM_OPEN, streamId, headerObj: { ch: "files", src: "pc" },
    })));
  }
  assert.deepEqual(incoming.map(stream => stream.streamId), [2]);
  const close = (streamId: number, flags = 0) => adapter.inject(encodeFrame(makeFrame({
    frameType: FrameType.STREAM_CLOSE, streamId, flags,
  })));
  close(1);
  assert.equal(first.isClosed, false);
  close(1, FLAG_IS_ERROR);
  assert.equal(first.isClosed, true);
  assert.equal(incoming[0].isFinished, false);
  close(2, FLAG_IS_ERROR);
  assert.equal(incoming[0].isFinished, true);
  assert.equal(second.isClosed, false);
  gate.resolve();
});

test("Peer detects a silent transport, resets the idle deadline on traffic, and reconnects only once", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"], now: 1_000 });
  const adapter = new AutoAckPeerAdapter();
  const peer = new ConnektClient({ lan: { url: "ws://mock/ws" }, advanced: { persistIdentity: false, transportAdapter: adapter } });
  try {
    await peer.connect();
    t.mock.timers.tick(20_000);
    adapter.inject(encodeFrame(makeFrame({ frameType: FrameType.PONG })));
    t.mock.timers.tick(29_999);
    assert.equal(peer.isConnected, true);
    const pending = assert.rejects(peer.channel("echo").request("test"), { code: "PEER_OFFLINE" });
    t.mock.timers.tick(1);
    await pending;
    assert.equal(adapter.isOpen, false);
    assert.equal(peer.state.status, "connecting");
    t.mock.timers.tick(500);
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(peer.isConnected, true);
    assert.equal(adapter.hellos.length, 2);
    peer.disconnect();
    t.mock.timers.tick(60_000);
    assert.equal(peer.state.status, "disconnected");
    assert.equal(adapter.hellos.length, 2);
  } finally {
    peer.disconnect();
    t.mock.timers.reset();
  }
});

test("Old destination-last browser calls fail before sending anything to the PC", async () => {
  const control = new HubControl().channel("example");
  for (const name of ["send", "post", "request", "postTo"]) assert.equal(name in control, false);
  const { peer, adapter } = await connectMockPeer();
  try {
    const api = peer.channel("example");
    const before = adapter.sent.length;
    // Reflect.apply simulates plain JavaScript callers without weakening the TypeScript signatures.
    const legacy = (name: "send" | "post" | "request", ...args: unknown[]): unknown =>
      Reflect.apply(api[name], api, args);
    for (const to of ["phone", ["a", "b"], "*"]) {
      await assert.rejects(async () => legacy("send", "hello", to), { code: "INVALID_REQUEST", message: /sendTo/ });
      assert.throws(() => legacy("post", "hello", to), { code: "INVALID_REQUEST", message: /postTo/ });
      await assert.rejects(async () => legacy("request", "hello", to), { code: "INVALID_REQUEST", message: /requestTo/ });
    }
    await assert.rejects(async () => legacy("request", "hello", "phone", 500), { code: "INVALID_REQUEST" });
    await assert.rejects(async () => legacy("request", "hello", undefined, 500), { code: "INVALID_REQUEST" });
    assert.equal(adapter.sent.length, before);
  } finally {
    peer.disconnect();
  }
});

test("Missing and broadcast request targets fail locally without opening a stream or request", async () => {
  const ctl = new HubControl();
  const ch = ctl.channel("echo");
  const missing = [][0] as unknown as string;
  await assert.rejects(ch.requestTo(missing, "ping"), { code: "INVALID_REQUEST" });
  await assert.rejects(ch.requestTo("*", "ping"), { code: "INVALID_REQUEST" });
  await assert.rejects(async () => Reflect.apply(ch.requestTo, ch, [["a", "b"], "ping"]), { code: "INVALID_REQUEST" });
  await assert.rejects(ch.sendTo(["ok", " "], "hi"), { code: "INVALID_REQUEST" });
  assert.throws(() => ch.openStream([]), { code: "INVALID_REQUEST" });
  const adapter = new AutoAckPeerAdapter();
  const peer = new ConnektClient({ lan: { url: "ws://mock/ws" }, advanced: { persistIdentity: false, transportAdapter: adapter } });
  try {
    await peer.connect();
    const api = peer.channel("echo");
    const n = adapter.sent.length;
    await assert.rejects(api.requestTo("*", "ping"), { code: "INVALID_REQUEST" });
    await assert.rejects(async () => Reflect.apply(api.requestTo, api, [["a"], "ping"]), { code: "INVALID_REQUEST" });
    await assert.rejects(api.sendTo([], "hi"), { code: "INVALID_REQUEST" });
    assert.equal(api.postTo([], "hi"), false);
    assert.throws(() => api.openStream([""]), { code: "INVALID_REQUEST" });
    assert.equal(adapter.sent.length, n);
  } finally {
    peer.disconnect();
  }
});

async function mockControl(t: TestContext) {
  const orig = globalThis.WebSocket;
  const frames: Array<string | number> = [];
  const limit = 4 * 1024 * 1024;
  let ws: TestSocket;
  class TestSocket extends EventTarget {
    static OPEN = 1;
    readyState = 1;
    bufferedAmount = limit - 65540;
    constructor() {
      super();
      ws = this;
      queueMicrotask(() => this.emit({ event: "peer_list", peers: [] }));
    }
    emit(event: Record<string, unknown>) {
      this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(event) }));
    }
    send(data: string | Uint8Array) {
      if (typeof data === "string") {
        frames.push(JSON.parse(data).action);
      } else {
        this.bufferedAmount += data.byteLength;
        assert.ok(this.bufferedAmount <= limit);
        frames.push(data[4]);
      }
    }
    close() { this.readyState = 3; }
  }
  globalThis.WebSocket = TestSocket as unknown as typeof WebSocket;
  const client = new HubControl({ token: "private-hub-token" });
  t.after(() => {
    client.close();
    globalThis.WebSocket = orig;
  });
  await client.connect();
  assert.deepEqual(frames.splice(0), ["subscribe"]);
  return { files: client.channel("files"), frames, ws: ws! };
}

test("Hub channels and streams keep the control connection private", async t => {
  const { files } = await mockControl(t);
  const out = files.openStream("phone");
  for (const handle of [files, out]) {
    assert.equal("client" in handle, false);
    assert.ok(!JSON.stringify(handle).includes("private-hub-token"));
  }
});

test("Node Hub keeps outgoing odd stream IDs separate from incoming even IDs", async t => {
  const { files, ws } = await mockControl(t);
  const first = files.openStream("phone");
  const second = files.openStream("phone");
  assert.deepEqual([first.streamId, second.streamId], [1, 3]);
  const incoming: InboundStream[] = [];
  const gate = Promise.withResolvers<void>();
  files.onStream(stream => {
    incoming.push(stream);
    return gate.promise;
  });
  for (const stream_id of [0, 1, 2]) {
    ws.emit({ event: "stream_open", stream_id, ch: "files", src: "phone" });
  }
  assert.deepEqual(incoming.map(stream => stream.streamId), [2]);
  ws.emit({ event: "stream_close", stream_id: 1, ok: true });
  assert.equal(first.isClosed, false);
  ws.emit({ event: "stream_close", stream_id: 1, ok: false });
  assert.equal(first.isClosed, true);
  assert.equal(incoming[0].isFinished, false);
  ws.emit({ event: "stream_close", stream_id: 2, ok: false });
  assert.equal(incoming[0].isFinished, true);
  assert.equal(second.isClosed, false);
  gate.resolve();
});

test("Control write respects the byte budget, serializes writers and sends EOF last", { timeout: 2000 }, async t => {
  const { files, frames, ws } = await mockControl(t);
  const out = files.openStream("phone");
  const first = out.write(new Uint8Array(65_537).fill(1));
  const second = out.write(new Uint8Array([2]));
  assert.equal(out.tryWrite("skip"), false);
  out.close();
  assert.equal(out.isClosed, true);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(frames, ["stream_open", 1]);
  ws.bufferedAmount = 0;
  await Promise.all([first, second]);
  assert.deepEqual(frames, ["stream_open", 1, 1, 2, "stream_close"]);
});

test("Peer writes keep whole files together and abort pending writes on cancellation", { timeout: 2000 }, async () => {
  const adapter = new AutoAckPeerAdapter();
  const peer = new ConnektClient({ advanced: { persistIdentity: false, transportAdapter: adapter } });
  try {
    await peer.connect("ws://a/ws");
    const out = peer.channel("files").openStream();
    const blob = new Blob([new Uint8Array(65_537).fill(1)]);
    await Promise.all([out.writeFromBlob(blob), out.write(new Uint8Array([2]))]);
    const chunks = adapter.sent.map((b) => decodeFrame(b)).filter((f) => f.frameType === FrameType.STREAM_CHUNK);
    assert.deepEqual(chunks.map((f) => f.payload[0]), [1, 1, 2]);

    adapter.canSend = () => false;
    const pending = out.write("blocked");
    await new Promise((resolve) => setImmediate(resolve));
    out.abort("cancel");
    await assert.rejects(pending, { code: "STREAM_CANCELLED" });
    assert.ok(isFrameError(decodeFrame(adapter.sent.at(-1)!)));
  } finally {
    peer.disconnect();
  }
});

test("Peer retries an initial transport failure and bounds a hung socket open", { timeout: 2000 }, async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] });
  const adapter = new AutoAckPeerAdapter();
  const open = adapter.connect.bind(adapter);
  let tries = 0;
  adapter.connect = (url, callbacks) => {
    tries++;
    if (tries === 1) return Promise.reject(new Error("refused"));
    if (tries === 2) return new Promise(() => {});
    return open(url, callbacks);
  };
  const peer = new ConnektClient({
    lan: { url: "ws://a/ws" }, advanced: { handshakeTimeoutMs: 50, persistIdentity: false, transportAdapter: adapter },
  });
  try {
    await assert.rejects(peer.connect(), /refused/);
    t.mock.timers.tick(500);
    assert.equal(tries, 2);
    t.mock.timers.tick(50);
    await Promise.resolve();
    t.mock.timers.tick(1000);
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(tries, 3);
    assert.equal(peer.isConnected, true);
    assert.equal(adapter.hellos.length, 1);
  } finally {
    peer.disconnect();
    t.mock.timers.reset();
  }
});

test("Starting a second stream reader cannot strand the first reader or hang after EOF", { timeout: 1000 }, async () => {
  const stream = new InboundStream(new HubControl(), 2, "phone", "files", {});
  const reader = stream[Symbol.asyncIterator]();
  const pending = reader.next();
  await assert.rejects(stream[Symbol.asyncIterator]().next(), { code: "INVALID_REQUEST" });
  stream._pushChunk(new Uint8Array([42]));
  stream._pushClose(true);
  assert.equal((await pending).value.bytes[0], 42);
  assert.equal((await reader.next()).done, true);
  assert.equal((await stream[Symbol.asyncIterator]().next()).done, true);
});

test("Async peer writes adapt to transports with a small fixed send window", { timeout: 1000 }, async () => {
  const adapter = new AutoAckPeerAdapter();
  adapter.availableSendBytes = () => 19 + 3;
  const peer = new ConnektClient({ advanced: { persistIdentity: false, transportAdapter: adapter } });
  try {
    await peer.connect("ws://a/ws");
    const out = peer.channel("files").openStream();
    assert.equal(out.tryWrite("abcdefg"), false);
    await out.write("abcdefg");
    const chunks = adapter.sent.map((b) => decodeFrame(b)).filter((f) => f.frameType === FrameType.STREAM_CHUNK);
    assert.deepEqual(chunks.map((f) => new TextDecoder().decode(f.payload)), ["abc", "def", "g"]);
  } finally {
    peer.disconnect();
  }
});
