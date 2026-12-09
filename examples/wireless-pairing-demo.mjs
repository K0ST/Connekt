#!/usr/bin/env node
import { createInterface } from "node:readline";
import { existsSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { ConnektHub } from "../clients/js/hub/dist/hub.js";

// ---------- Offline ISO/IEC 18004 QR Generator (Versions 1..9, ECC-L, Byte Mode) ----------
const QR_L_SPEC = [
  null,
  { sz: 21, data: 19, ec: 7, blocks: 1, align: [], verBits: 0 },
  { sz: 25, data: 34, ec: 10, blocks: 1, align: [6, 18], verBits: 0 },
  { sz: 29, data: 55, ec: 15, blocks: 1, align: [6, 22], verBits: 0 },
  { sz: 33, data: 80, ec: 20, blocks: 1, align: [6, 26], verBits: 0 },
  { sz: 37, data: 108, ec: 26, blocks: 1, align: [6, 30], verBits: 0 },
  { sz: 41, data: 136, ec: 18, blocks: 2, align: [6, 34], verBits: 0 },
  { sz: 45, data: 156, ec: 20, blocks: 2, align: [6, 22, 38], verBits: 0x07c94 },
  { sz: 49, data: 194, ec: 24, blocks: 2, align: [6, 24, 42], verBits: 0x085bc },
  { sz: 53, data: 232, ec: 30, blocks: 2, align: [6, 26, 46], verBits: 0x09a99 },
];

const GF_EXP = new Uint8Array(512);
const GF_LOG = new Uint8Array(256);
(() => {
  let x = 1;
  for (let i = 0; i < 255; i++) {
    GF_EXP[i] = x;
    GF_LOG[x] = i;
    x = (x << 1) ^ (x & 0x80 ? 0x11d : 0);
  }
  for (let i = 255; i < 512; i++) GF_EXP[i] = GF_EXP[i - 255];
})();

function gfMul(a, b) { return a && b ? GF_EXP[GF_LOG[a] + GF_LOG[b]] : 0; }

function rsEcBytes(data, ecLen) {
  let gen = [1];
  for (let i = 0; i < ecLen; i++) {
    const next = new Array(gen.length + 1).fill(0);
    const factor = GF_EXP[i];
    for (let j = 0; j < gen.length; j++) {
      next[j] ^= gen[j];
      next[j + 1] ^= gfMul(gen[j], factor);
    }
    gen = next;
  }
  const rem = new Uint8Array(ecLen);
  for (let i = 0; i < data.length; i++) {
    const lead = data[i] ^ rem[0];
    for (let j = 0; j < ecLen - 1; j++) rem[j] = rem[j + 1] ^ gfMul(gen[j + 1], lead);
    rem[ecLen - 1] = gfMul(gen[ecLen], lead);
  }
  return rem;
}

function qrFormatBitsL(mask) {
  // ECC-L = 01
  const data = (0b01 << 3) | mask;
  let d = data << 10;
  const g = 0x537;
  for (let i = 14; i >= 10; i--) {
    if ((d >>> i) & 1) d ^= g << (i - 10);
  }
  return ((data << 10) | d) ^ 0x5412;
}

export function generateQrMatrixL(text) {
  const bytes = new TextEncoder().encode(text);
  let ver = 1;
  while (ver <= 9 && bytes.length + 2 > QR_L_SPEC[ver].data) ver++;
  if (ver > 9) return null;
  const spec = QR_L_SPEC[ver];
  const sz = spec.sz;

  const bits = [];
  const pushBits = (val, n) => { for (let i = n - 1; i >= 0; i--) bits.push((val >>> i) & 1); };
  pushBits(0b0100, 4);
  pushBits(bytes.length, 8);
  for (let i = 0; i < bytes.length; i++) pushBits(bytes[i], 8);
  const maxBits = spec.data * 8;
  for (let i = 0; i < 4 && bits.length < maxBits; i++) bits.push(0);
  while (bits.length % 8 !== 0) bits.push(0);
  const cw = [];
  for (let i = 0; i < bits.length; i += 8) {
    let v = 0;
    for (let b = 0; b < 8; b++) v = (v << 1) | bits[i + b];
    cw.push(v);
  }
  let pad = 0;
  while (cw.length < spec.data) cw.push((pad++ & 1) ? 0x11 : 0xec);

  const perBlock = spec.data / spec.blocks;
  const dBlocks = [];
  const eBlocks = [];
  for (let b = 0; b < spec.blocks; b++) {
    const slice = cw.slice(b * perBlock, (b + 1) * perBlock);
    dBlocks.push(slice);
    eBlocks.push(rsEcBytes(slice, spec.ec));
  }
  const stream = [];
  for (let i = 0; i < perBlock; i++) for (let b = 0; b < spec.blocks; b++) stream.push(dBlocks[b][i]);
  for (let i = 0; i < spec.ec; i++) for (let b = 0; b < spec.blocks; b++) stream.push(eBlocks[b][i]);

  const base = Array.from({ length: sz }, () => new Uint8Array(sz));
  const func = Array.from({ length: sz }, () => new Uint8Array(sz));
  const setF = (r, c, v) => { if (r >= 0 && r < sz && c >= 0 && c < sz) { base[r][c] = v ? 1 : 0; func[r][c] = 1; } };
  const drawFinder = (r0, c0) => {
    for (let dr = -1; dr <= 7; dr++) {
      for (let dc = -1; dc <= 7; dc++) {
        const on = dr >= 0 && dr <= 6 && dc >= 0 && dc <= 6 &&
          (dr === 0 || dr === 6 || dc === 0 || dc === 6 || (dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4));
        setF(r0 + dr, c0 + dc, on);
      }
    }
  };
  drawFinder(0, 0);
  drawFinder(0, sz - 7);
  drawFinder(sz - 7, 0);

  for (let i = 8; i < sz - 8; i++) {
    setF(6, i, i % 2 === 0);
    setF(i, 6, i % 2 === 0);
  }
  for (const r of spec.align) {
    for (const c of spec.align) {
      if ((r === 6 && c === 6) || (r === 6 && c === sz - 7) || (r === sz - 7 && c === 6)) continue;
      for (let dr = -2; dr <= 2; dr++) {
        for (let dc = -2; dc <= 2; dc++) {
          const on = Math.abs(dr) === 2 || Math.abs(dc) === 2 || (dr === 0 && dc === 0);
          setF(r + dr, c + dc, on);
        }
      }
    }
  }
  // Reserve format info strips + dark module.
  for (let i = 0; i < 9; i++) { setF(8, i, 0); setF(i, 8, 0); }
  for (let i = 0; i < 8; i++) { setF(8, sz - 1 - i, 0); setF(sz - 1 - i, 8, 0); }
  setF(sz - 8, 8, 1);

  // Version info for Ver 7..9.
  if (spec.verBits) {
    for (let i = 0; i < 18; i++) {
      const bit = (spec.verBits >>> i) & 1;
      const a = Math.floor(i / 3);
      const b = sz - 11 + (i % 3);
      setF(a, b, bit);
      setF(b, a, bit);
    }
  }

  // Place data bits (mask 0: (r + c) % 2 === 0).
  const mask = 0;
  let bitIdx = 0;
  const totalBits = stream.length * 8;
  for (let col = sz - 1; col >= 1; col -= 2) {
    if (col === 6) col--;
    const upward = (((sz - 1 - col) >> 1) & 1) === 0;
    for (let step = 0; step < sz; step++) {
      const r = upward ? (sz - 1 - step) : step;
      for (const dc of [0, -1]) {
        const c = col + dc;
        if (func[r][c]) continue;
        let bit = 0;
        if (bitIdx < totalBits) {
          bit = (stream[bitIdx >> 3] >>> (7 - (bitIdx & 7))) & 1;
          bitIdx++;
        }
        if ((r + c) % 2 === 0) bit ^= 1;
        base[r][c] = bit;
      }
    }
  }

  // Write format bits for ECC-L, mask 0.
  const fmt = qrFormatBitsL(mask);
  const fbit = (i) => (fmt >>> i) & 1;
  const coords1 = [[8, 0], [8, 1], [8, 2], [8, 3], [8, 4], [8, 5], [8, 7], [8, 8], [7, 8], [5, 8], [4, 8], [3, 8], [2, 8], [1, 8], [0, 8]];
  for (let i = 0; i < 15; i++) base[coords1[i][0]][coords1[i][1]] = fbit(14 - i);
  for (let i = 0; i < 7; i++) base[sz - 1 - i][8] = fbit(i);
  for (let i = 0; i < 8; i++) base[8][sz - 8 + i] = fbit(7 + i);

  return base;
}

function renderTerminalQr(matrix) {
  const quiet = 2;
  const sz = matrix.length;
  const get = (r, c) => (r >= 0 && r < sz && c >= 0 && c < sz ? matrix[r][c] : 0);
  const lines = [];
  // Explicit black foreground on white background so dark and light terminals both scan cleanly.
  const ON = "\x1b[30;47m";
  const OFF = "\x1b[0m";
  for (let r = -quiet; r < sz + quiet; r += 2) {
    let row = "";
    for (let c = -quiet; c < sz + quiet; c++) {
      const top = get(r, c) === 1;
      const bot = r + 1 < sz + quiet ? get(r + 1, c) === 1 : false;
      if (top && bot) row += "\u2588";
      else if (top && !bot) row += "\u2580";
      else if (!top && bot) row += "\u2584";
      else row += " ";
    }
    lines.push("  " + ON + row + OFF);
  }
  return lines.join("\n");
}

async function main() {
  const localBin = fileURLToPath(new URL("../server/target/debug/connekt-hub", import.meta.url));
  const options = {
    transports: ["lan"],
    pairing: { mode: "required", methods: ["code", "approval"] },
    ...(existsSync(localBin) ? { advanced: { binaryPath: localBin } } : {}),
  };

  const hub = await ConnektHub.create(options);
  const connected = new Map();
  hub.channel("echo").onRequest(req => {
    const text = new TextDecoder().decode(req.payload);
    console.log(`\n[RPC echo] from ${req.from}: ${text}`);
    return req.payload;
  });
  hub.channel("chat").onMessage(msg => {
    const text = new TextDecoder().decode(msg.payload);
    console.log(`\n[MSG chat] from ${msg.from}: ${text}`);
  });
  hub.channel("device_info").onRequest(() => JSON.stringify({ platform: process.platform, role: "Wireless Pairing Demo Hub" }));

  hub.onClientConnected(client => {
    connected.set(client.id, client);
    console.log(`\n[+] Client CONNECTED over ${client.connection.active}: ${client.model} (${client.id})`);
  });
  hub.onClientDisconnected(client => {
    connected.delete(client.id);
    console.log(`\n[-] Client DISCONNECTED: ${client.model} (${client.id})`);
  });

  const pendingApprovals = [];
  hub.onPairingRequest(req => {
    pendingApprovals.push(req);
    const sas = `${req.verificationCode.slice(0, 3)}-${req.verificationCode.slice(3)}`;
    console.log("\n==================================================");
    console.log(`INCOMING PAIRING REQUEST from ${req.model} (${req.platform} / ${req.appName})`);
    console.log(`  6-Digit Verification Code (SAS): ${sas}`);
    console.log("  Type 'y' to APPROVE or 'n' to REJECT, then press Enter.");
    console.log("==================================================");
  });

  let activeCode = null;
  async function refreshCode() {
    activeCode = await hub.createPairingCode({ ttlMs: 300_000, maxUses: 10 });
    const pin = `${activeCode.code.slice(0, 3)}-${activeCode.code.slice(3)}`;
    console.log("\n=== Connekt Wireless Pairing Demo Hub (LAN-Only, Encrypted TLS) ===");
    console.log(`6-Digit Code (CPace-X25519 PAKE):  ${pin}`);
    console.log(`QR Payload:                        ${activeCode.qrPayload}`);
    const matrix = generateQrMatrixL(activeCode.qrPayload);
    if (matrix) {
      console.log("\nScan this QR with ConnektDemo on your phone:\n");
      console.log(renderTerminalQr(matrix));
    }
    console.log("\nCommands: [y] approve  [n] reject  [r] new code  [p] ping phone  [l] list paired  [f] forget all  [q] quit");
  }

  await refreshCode();

  const rl = createInterface({ input: process.stdin, output: process.stdout });
  rl.on("line", async raw => {
    const cmd = raw.trim().toLowerCase();
    if (cmd === "y" || cmd === "approve") {
      const req = pendingApprovals.shift();
      if (!req) {
        console.log("No pending pairing request.");
      } else {
        const ok = await req.approve();
        console.log(ok ? `Approved ${req.model}!` : "Request already expired.");
      }
    } else if (cmd === "n" || cmd === "reject") {
      const req = pendingApprovals.shift();
      if (!req) {
        console.log("No pending pairing request.");
      } else {
        const ok = await req.reject();
        console.log(ok ? `Rejected ${req.model}.` : "Request already expired.");
      }
    } else if (cmd === "p" || cmd === "ping") {
      if (connected.size === 0) {
        console.log("No connected phone right now.");
      } else {
        for (const client of connected.values()) {
          const t0 = Date.now();
          try {
            const reply = await client.channel("echo").request("ping-from-mac");
            console.log(`Echo from ${client.model} (${Date.now() - t0}ms): ${new TextDecoder().decode(reply)}`);
          } catch (err) {
            console.log(`Echo failed for ${client.model}: ${err?.message ?? err}`);
          }
        }
      }
    } else if (cmd === "r") {
      await refreshCode();
    } else if (cmd === "l") {
      console.log("Paired clients:", await hub.listPairedClients());
    } else if (cmd === "f") {
      const ids = await hub.listPairedClients();
      for (const id of ids) await hub.forgetClient(id);
      console.log(`Forgot ${ids.length} paired client(s).`);
    } else if (cmd === "q" || cmd === "quit") {
      rl.close();
      await hub.close();
      process.exit(0);
    }
  });

  process.on("SIGINT", async () => {
    rl.close();
    await hub.close();
    process.exit(0);
  });
}

const isEntry = process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href;
if (isEntry) {
  main().catch(err => {
    console.error(err);
    process.exit(1);
  });
}
