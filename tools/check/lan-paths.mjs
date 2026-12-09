import assert from "node:assert/strict";
import { once } from "node:events";
import { createConnection, createServer } from "node:net";
import { Transform } from "node:stream";

// Each direction has its own clock. Backpressure on the Wi-Fi proxy never
// throttles USB or the opposite direction of the Wi-Fi connection.
function pacedDirection() {
  let limit = 0, nextByteAt = 0, bytes = 0;
  return {
    get bytes() { return bytes; },
    setLimit(bytesPerSecond) {
      assert(Number.isSafeInteger(bytesPerSecond) && bytesPerSecond >= 0);
      limit = bytesPerSecond;
      nextByteAt = 0;
    },
    stream() {
      let timer;
      return new Transform({
        transform(data, _encoding, done) {
          bytes += data.length;
          if (!limit) return done(null, data);
          const now = performance.now();
          nextByteAt = Math.max(nextByteAt, now) + 1000 * data.length / limit;
          timer = setTimeout(done, nextByteAt - now, null, data);
        },
        destroy(error, done) { clearTimeout(timer); done(error); },
      });
    },
  };
}

// Bind only the selected LAN interface. Preserve the original WS path and query.
export async function lanProxy(rawUrl) {
  const url = new URL(rawUrl);
  assert.equal(url.protocol, "ws:");
  const upstream = { host: url.hostname.replace(/^\[|\]$/g, ""), port: Number(url.port || 80) };
  const peers = new Map();
  let enabled = true, accepted = 0;
  const download = pacedDirection(), upload = pacedDirection();
  const server = createServer(phone => {
    if (!enabled) return phone.destroy();
    const hub = createConnection(upstream);
    const down = download.stream(), up = upload.stream();
    peers.set(phone, hub);
    accepted++;
    const close = () => {
      peers.delete(phone);
      down.destroy();
      up.destroy();
      phone.destroy();
      hub.destroy();
    };
    for (const socket of [phone, hub]) {
      socket.setNoDelay();
      socket.on("error", close);
      socket.once("close", close);
    }
    phone.pipe(up).pipe(hub).pipe(down).pipe(phone);
  });
  server.listen(0, upstream.host);
  await once(server, "listening");
  url.port = String(server.address().port);
  const pause = () => {
    enabled = false;
    for (const [phone, hub] of peers) { phone.destroy(); hub.destroy(); }
  };
  return {
    url: url.href,
    get connections() { return peers.size; },
    get accepted() { return accepted; },
    get downloaded() { return download.bytes; },
    get uploaded() { return upload.bytes; },
    limitDownload: download.setLimit,
    limitUpload: upload.setLimit,
    pause,
    resume() { enabled = true; },
    close() { pause(); server.close(); },
  };
}

// Use file progress, which excludes connection probes and frame headers.
// The device tests also compare the receiver's independent payload counters.
export function pathEvidence() {
  let dualInFlight = false;
  let final;
  return {
    observe(progress) {
      if (progress.stage === "sending" && progress.bytes < progress.totalBytes &&
          progress.byPath?.usb?.bytes > 0 && progress.byPath?.lan?.bytes > 0) dualInFlight = true;
      if (progress.stage === "saved") final = progress;
    },
    verify(mode, expectedBytes) {
      assert(final, "Missing final native file progress");
      const usb = final.byPath.usb?.bytes ?? 0;
      const lan = final.byPath.lan?.bytes ?? 0;
      assert.equal(usb + lan + final.resumedBytes, expectedBytes, "Path byte totals disagree with the file size");
      if (mode === "dual") assert(dualInFlight && usb > 0 && lan > 0, "Both USB and Wi-Fi must carry file bytes before completion");
      if (mode === "usb") assert(usb > 0 && lan === 0, "Expected a USB-only transfer");
      if (mode === "lan") assert(lan > 0 && usb === 0, "Expected a Wi-Fi-only transfer");
      return { usb, lan, resumed: final.resumedBytes };
    },
  };
}
