// Install the File Lab APK and build the Hub and JS SDK before running this test.
// ANDROID_SERIAL, FILE_HOST and FILE_HUB_BINARY select the phone and local Hub.
// FILE_MIB defaults to 10 GiB. Add --round-trip to upload the saved file back,
// or --interrupt-wifi to disconnect and restore Wi-Fi during the download.
// Use --upload-only to test a fresh file generated on the phone.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash, randomFillSync, randomUUID } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { mkdtemp, open, rm, statfs } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { parseArgs, promisify } from 'node:util';
import { spawnDaemon } from '../../clients/js/hub/dist/sidecar.js';
import { adb, command, mapping, usbEndpoints, waitFor } from './device-lab.mjs';
import { lanProxy } from './lan-paths.mjs';

const MiB = 1024 ** 2;
const GiB = 1024 ** 3;
const app = 'dev.mobra.connekt.filelab';
const execFileAsync = promisify(execFile);
const { values: flags } = parseArgs({ options: {
  'round-trip': { type: 'boolean' },
  'upload-only': { type: 'boolean' },
  'interrupt-wifi': { type: 'boolean' },
} });
const { ANDROID_SERIAL: serial, FILE_HOST: host, FILE_HUB_BINARY: binaryPath } = process.env;
const mib = Number(process.env.FILE_MIB ?? 10240);
const port = Number(process.env.FILE_ADB_PORT ?? 24973);
const size = mib * MiB;
const run = randomUUID().slice(0, 8);
const name = run + '-large.bin';

function log(event) {
  console.log(JSON.stringify(event));
}

async function checkSetup() {
  assert(serial && host && binaryPath, 'Set ANDROID_SERIAL, FILE_HOST and FILE_HUB_BINARY.');
  assert(Number.isInteger(mib) && mib >= 2 && mib <= 16384, 'FILE_MIB must be 2 to 16384 MiB.');
  assert(Number.isInteger(port) && port > 0 && port < 65536, 'FILE_ADB_PORT must be 1 to 65535.');
  if (flags['interrupt-wifi']) assert(mib >= 512, 'Use at least 512 MiB for the Wi-Fi interruption.');
  assert(!flags['upload-only'] || !(flags['round-trip'] || flags['interrupt-wifi']),
    'Use --upload-only separately from the download and Wi-Fi interruption checks.');

  const disk = await statfs(tmpdir());
  assert(disk.bavail * disk.bsize >= size + 2 * GiB, 'Not enough temporary disk space.');
  const phones = command('adb', 'devices', '-l').split('\n')
    .map(line => line.trim().split(/\s+/)).filter(columns => columns[1] === 'device');
  assert(phones.length === 1 && phones[0][0] === serial && phones[0].some(field => field.startsWith('usb:')),
    'Connect exactly one wired Android phone matching ANDROID_SERIAL.');
  const free = adb(serial, 'shell', 'df', '-k', '/data').split('\n').at(-1).trim().split(/\s+/);
  assert(Number(free[3]) * 1024 >= size + GiB, 'Not enough space on the phone.');
  const mappings = adb(serial, 'reverse', '--list');
  for (const endpoint of usbEndpoints(port)) {
    assert(!mapping(mappings, endpoint), 'USB endpoint is already in use: ' + endpoint);
  }
}

async function writeSource(path) {
  const hash = createHash('sha256');
  const chunk = Buffer.allocUnsafe(MiB);
  const file = await open(path, 'wx');
  try {
    for (let writtenMiB = 0; writtenMiB < mib; writtenMiB++) {
      randomFillSync(chunk);
      hash.update(chunk);
      let offset = 0;
      while (offset < chunk.length) {
        const { bytesWritten } = await file.write(chunk, offset, chunk.length - offset);
        assert(bytesWritten > 0, 'Writing the test file stalled.');
        offset += bytesWritten;
      }
    }
  } finally {
    await file.close();
  }
  return hash.digest('hex');
}

function checkReceipt(receipt, sha256) {
  assert.equal(receipt.name, name);
  assert.equal(receipt.size, size);
  assert.equal(receipt.sha256, sha256);
}

async function phoneHash(path) {
  const { stdout } = await execFileAsync('adb', ['-s', serial, 'shell', 'run-as', app, 'sha256sum', path], {
    timeout: 600000,
  });
  const digest = stdout.trim().split(/\s+/)[0];
  assert.match(digest, /^[a-f0-9]{64}$/);
  return digest;
}

function checkReceiver(stats) {
  assert(stats?.usb > 0 && stats.lan > 0, 'Expected payload bytes on both USB and Wi-Fi: ' + JSON.stringify(stats));
  assert.equal(stats.usb + stats.lan + stats.resumed, size, 'Receiver byte counts do not add up to the full file.');
}

async function interruptWifi(proxy, peerInfo, bytesSent, wifiBytes, signal) {
  const cutAt = bytesSent();
  let reopenedAt;
  let wifiBytesBeforeRejoin;
  proxy.pause();
  try {
    await waitFor('USB carrying the transfer alone', async () => {
      signal.throwIfAborted();
      const peer = await peerInfo();
      const bytes = bytesSent();
      return peer?.transports.length === 1 && peer.transports[0] === 'adb' &&
        bytes > cutAt + 16 * MiB && bytes < size;
    }, 25000);
    reopenedAt = bytesSent();
    wifiBytesBeforeRejoin = wifiBytes();
  } finally {
    proxy.resume();
  }
  await waitFor('Wi-Fi carrying file data again before completion', async () => {
    signal.throwIfAborted();
    const peer = await peerInfo();
    return bytesSent() < size && wifiBytes() > wifiBytesBeforeRejoin &&
      peer?.transports.includes('adb') && peer.transports.includes('lan');
  }, 25000);
  return { cutAt, reopenedAt, rejoinedAt: bytesSent(), wifiBytesBeforeRejoin, wifiBytesAfterRejoin: wifiBytes() };
}

async function download({ files, peerId, peerInfo, rpc, source, sha256, proxy }) {
  let bytesSent = 0;
  let wifiBytes = 0;
  let lastLog = 0;
  let interruption;
  const monitor = new AbortController();
  function onProgress(progress) {
    bytesSent = progress.bytes;
    wifiBytes = progress.byPath.lan?.bytes ?? wifiBytes;
    if (proxy && !interruption && bytesSent >= size / 4 && progress.byPath.usb?.bytes && progress.byPath.lan?.bytes) {
      interruption = interruptWifi(proxy, peerInfo, () => bytesSent, () => wifiBytes, monitor.signal);
      // A link check can finish before the send. Observe its result after the receipt.
      interruption.catch(() => {});
    }
    const now = performance.now();
    if (progress.stage !== 'sending' || now - lastLog >= 15000) {
      log({ stage: progress.stage, bytes: bytesSent, paths: progress.byPath });
      lastLog = now;
    }
  }

  let elapsedSec;
  try {
    const start = performance.now();
    const receipt = await files.sendFileTo(peerId, source, { name, timeoutMs: 120000, onProgress });
    elapsedSec = (performance.now() - start) / 1000;
    checkReceipt(receipt, sha256);
    if (proxy) {
      assert(interruption, 'Both paths must carry data before the interruption.');
      log({ stage: 'wifi-interruption', ...await interruption });
    }
  } finally {
    monitor.abort();
    await interruption?.catch(() => {});
  }

  const receiver = await waitFor('receiver path statistics', async () => {
    const stats = await rpc({ op: 'path-stats', direction: 'receive' });
    return stats.stage?.toLowerCase() === 'saved' && stats.name === name && stats;
  }, 10000);
  checkReceiver(receiver);

  const phoneFile = 'files/test-inbox/' + name;
  assert.equal(await phoneHash(phoneFile), sha256);
  log({ result: 'verified', direction: 'desktop-to-android', name, size, sha256, elapsedSec, receiver });
}

async function upload({ files, peerId, rpc, folder, originalHash }) {
  const completed = Promise.withResolvers();
  const timeoutMs = 30 * 60000;
  let receiver;
  let lastLog = 0;
  function onProgress(progress) {
    receiver = {
      stage: progress.stage, bytes: progress.bytes, resumed: progress.resumedBytes,
      usb: progress.byPath.usb?.bytes ?? 0, lan: progress.byPath.lan?.bytes ?? 0,
    };
    const now = performance.now();
    if (now - lastLog >= 15000) {
      log({ direction: 'android-to-desktop', ...receiver });
      lastLog = now;
    }
  }

  const subscription = files.onFile(async file => {
    if (file.src !== peerId || file.name !== name || file.size !== size) return file.reject('Unexpected file.');
    try {
      completed.resolve(await file.saveTo(folder, { name, maxBytes: size, onProgress }));
    } catch (error) {
      completed.reject(error);
    }
  });
  let timer;
  try {
    await files.waitForRegistration('file');
    timer = setTimeout(() => completed.reject(new Error('Upload receipt timed out.')), timeoutMs);
    const start = performance.now();
    const command = originalHash ? { op: 'send', name, to: 'pc' } : { op: 'send', name, to: 'pc', size };
    const sending = rpc(command, timeoutMs).then(reply => {
      assert.equal(reply.status, 'saved', 'Android failed to send the file: ' + JSON.stringify(reply));
      return reply;
    });
    // A sender may decline before a file is offered to the desktop.
    sending.catch(error => completed.reject(error));
    const results = await Promise.allSettled([sending, completed.promise]);
    const failures = results.filter(result => result.status === 'rejected').map(result => result.reason);
    if (failures.length) throw new AggregateError(failures, 'Android-to-desktop transfer failed');
    const [sent, saved] = results.map(result => result.value);
    const elapsedSec = (performance.now() - start) / 1000;
    // In upload-only mode, File Lab generates the source in its private cache.
    const sha256 = originalHash ?? await phoneHash('cache/' + name);
    checkReceipt(sent, sha256);
    checkReceipt(saved, sha256);
    checkReceiver(receiver);

    const readback = createHash('sha256');
    for await (const chunk of createReadStream(join(folder, name))) readback.update(chunk);
    assert.equal(readback.digest('hex'), sha256);
    log({ result: 'verified', direction: 'android-to-desktop', name, size, sha256, elapsedSec, receiver });
  } finally {
    clearTimeout(timer);
    subscription.cancel();
  }
}

// Attempt every cleanup step even if the phone disconnects or the Hub has already exited.
async function cleanup(label, action) {
  try {
    await action();
  } catch (error) {
    console.error('Could not ' + label + ':', error.message);
    process.exitCode = 1;
  }
}

await checkSetup();
const folder = await mkdtemp(join(tmpdir(), 'connekt-large-'));
const source = join(folder, name);
let daemon, rpc, proxy;
let launched = false;
try {
  const sha256 = flags['upload-only'] ? undefined : await writeSource(source);
  if (sha256) log({ stage: 'source', name, size, sha256 });
  daemon = await spawnDaemon({
    binaryPath, appId: run, transports: ['usb', 'lan'], token: randomUUID(),
    pairing: { mode: 'optional', methods: ['code'], dir: join(folder, 'pairing') },
    listen: '0.0.0.0:0', adbReversePort: port, enableBonjour: false, enableUdpDiscovery: false,
    startupTimeoutMs: 30000,
  });
  if (process.env.FILE_DIAGNOSTICS === '1' && daemon.child?.stderr) {
    const lines = createInterface({ input: daemon.child.stderr });
    lines.on('line', line => {
      if (/connekt_file_(receive|relay)/.test(line)) console.error(line);
    });
  }
  const pc = daemon.client;
  const lan = daemon.ready.lan_urls.find(url => new URL(url).hostname === host);
  assert(lan, 'FILE_HOST must match a LAN address on the Hub.');
  if (flags['interrupt-wifi']) proxy = await lanProxy(lan);
  await waitFor('USB reverse', () => mapping(adb(serial, 'reverse', '--list'), port), 30000);
  adb(serial, 'shell', 'am', 'start', '-S', '-n', app + '/.MainActivity',
    '--es', 'appId', run, '--ei', 'adbPort', String(port),
    '--es', 'lanUrl', proxy?.url ?? lan, '--el', 'maxFileBytes', String(size));
  launched = true;

  const peer = await waitFor('File Lab on USB and Wi-Fi', async () => (await pc.refreshPeers()).find(candidate =>
    candidate.serial === serial && candidate.package_name === app &&
    candidate.transports.includes('adb') && candidate.transports.includes('lan')), 60000);
  const peerId = peer.peer_id;
  const peerInfo = async () => (await pc.refreshPeers()).find(candidate => candidate.peer_id === peerId);
  const control = pc.channel('lab.control');
  rpc = async (body, timeoutMs = 10000) => (await control.requestTo(peerId, JSON.stringify(body), timeoutMs)).json();
  assert.equal((await rpc({ op: 'configure', maxBytes: size })).status, 'ok');
  const files = pc.channel('lab.files');
  if (sha256) await download({ files, peerId, peerInfo, rpc, source, sha256, proxy });
  if (flags['round-trip'] || flags['upload-only']) {
    if (sha256) await rm(source); // Keep only one full-sized file at a time on the desktop.
    await upload({ files, peerId, rpc, folder, originalHash: sha256 });
  }
} finally {
  if (rpc) await cleanup('remove the test file on Android', () => rpc({ op: 'cleanup', run }));
  if (launched) await cleanup('stop File Lab', () => adb(serial, 'shell', 'am', 'force-stop', app));
  if (proxy) await cleanup('close the Wi-Fi proxy', () => proxy.close());
  if (daemon) await cleanup('stop the Hub', () => daemon.stop());
  await cleanup('remove the temporary directory', () => rm(folder, { recursive: true, force: true }));
}
