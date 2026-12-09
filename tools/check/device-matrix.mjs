// Run from the repository root after building the SDKs and the two debug APKs.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { spawnDaemon } from '../../clients/js/hub/dist/sidecar.js';
import { ConnektClient } from '../../clients/js/dist/client.js';
import {
  adb, androidDevices, appPort, bridgePort, command, iPhoneFile, isActive, mapping, packages,
  selectAndroid, selectPhones, usbEndpoints, usbSwitch, verifyReceipts, waitFor,
} from './device-lab.mjs';

const { values: options } = parseArgs({ options: {
  install: { type: 'boolean' }, release: { type: 'boolean' }, unplug: { type: 'boolean' },
} });
const binary = 'server/target/' + (options.release ? 'release' : 'debug') + '/connekt-hub';
const version = readFileSync('VERSION', 'utf8').trim();
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const MiB = 1024 * 1024;

function preflight() {
  assert.equal(process.platform, 'darwin', 'The iPhone file check requires macOS and Xcode.');
  command('xcrun', '--find', 'devicectl');
  const serials = androidDevices(command('adb', 'devices', '-l'), process.env.ANDROIDS?.split(','));
  for (const serial of serials) {
    const list = adb(serial, 'reverse', '--list');
    for (const endpoint of [appPort, bridgePort].flatMap(usbEndpoints)) {
      assert(!mapping(list, endpoint), serial + ': USB endpoint ' + endpoint + ' is in use. Stop the other Hub first.');
    }
  }
  return serials;
}

function checkInstalled(serial) {
  for (const [index, pkg] of packages.entries()) {
    const flavor = index === 0 ? 'appA' : 'appB';
    const apk = 'examples/android-demo/demo-app/build/outputs/apk/' + flavor +
      '/debug/demo-app-' + flavor + '-debug.apk';
    const path = adb(serial, 'shell', 'pm', 'path', pkg).split('\n')[0].replace(/^package:/, '');
    const digest = path && adb(serial, 'shell', 'sha256sum', path).split(/\s+/)[0];
    assert.equal(digest, hash(readFileSync(apk)), serial + ': rebuild/install both APKs with INSTALL=1.');
  }
}

function checkAndroid(serials) {
  for (const [index, serial] of serials.entries()) {
    if (!options.install) checkInstalled(serial);
    // Bring the matrix target to the foreground last. Background apps can be frozen.
    const order = index === 0 ? ['b', 'a'] : ['a', 'b'];
    for (const [run, app] of order.entries()) {
      const install = options.install && run === 0;
      execFileSync('python3', ['-B', '-u', 'tools/check/e2e-device.py', '--serial', serial,
        '--daemon-bin', binary, '--launch', '--primary-app', app, '--require-both',
        ...(install ? ['--install'] : [])], { stdio: 'inherit', timeout: 150000, killSignal: 'SIGINT' });
      if (install) checkInstalled(serial);
    }
  }
}

async function confirmLink(client, phone, active, timeout) {
  const id = phone.peer_id;
  const valid = state => isActive(state, active) && state.transports.includes('lan')
    && (active !== 'lan' || state.transports.length === 1);
  await waitFor(phone.model + ' on ' + active, async () => {
    const current = (await client.refreshPeers()).find(p => p.peer_id === id);
    if (!current || !valid(current)) return false;
    assert.equal(current.pid, phone.pid, 'Demo restarted during a transfer');
    assert.equal(current.serial, phone.serial, 'Peer switched devices');
    const info = (await client.channel('device_info').requestTo(id, '', 4000)).json();
    assert.equal(info.peer_id, id);
    return valid(info);
  }, timeout);
  console.log('[PASS]', phone.model, 'phone and Hub agree on', active);
}

async function relayRound(client, web, phones) {
  const peers = [...phones.map(p => p.peer_id), web.peerId];
  const labels = ['ConnektDemo', 'appB', 'ConnektIOS', 'web'];
  const jobs = [];
  for (const [i, src] of peers.entries()) {
    for (const [j, target] of peers.entries()) {
      if (src === target) continue;
      const text = 'matrix-' + randomUUID() + '-\u4f60\u597d';
      const reply = src === web.peerId
        ? web.channel('echo').requestTo(target, text, 6000)
        : client.channel('relay_test').requestTo(src, JSON.stringify({ target, text }), 6000);
      jobs.push(reply.then(value => assert.equal(value.text, labels[j] + '-echo:' + text,
        labels[i] + ' -> ' + labels[j] + ' returned the wrong reply')));
    }
  }
  await Promise.all(jobs);
  console.log('[PASS]', jobs.length, 'concurrent routes across Android A, Android B, iPhone and Web');
}

async function transferDuringSwitch(client, web, phones, switches) {
  const android = phones.slice(0, 2);
  const bytes = randomBytes(8 * MiB);
  const id = randomUUID();
  const receipts = [];
  const sub = web.channel('stream_receipt').onMessage(msg => {
    receipts.push({ src: msg.src, body: JSON.parse(msg.text) });
  });
  const stream = web.channel('stream_demo').openStream(android.map(p => p.peer_id),
    { receipt_id: id, size: String(bytes.length), mime: 'application/octet-stream' });
  let offset = 0;
  async function write() {
    await stream.write(bytes.subarray(offset, offset + MiB));
    offset += MiB;
  }
  try {
    for (const [i, phone] of android.entries()) {
      await write();
      switches[i].pause();
      await confirmLink(client, phone, 'lan');
      await confirmLink(client, android[1 - i], 'adb');
      await Promise.all([write(), relayRound(client, web, phones)]);
      switches[i].resume();
      await confirmLink(client, phone, 'adb');
      await write();
    }
    // A shared USB hub can drop both phones at once. Restore in reverse order.
    for (const link of switches) link.pause();
    await Promise.all(android.map(phone => confirmLink(client, phone, 'lan')));
    await Promise.all([write(), relayRound(client, web, phones)]);
    switches[1].resume();
    await confirmLink(client, android[1], 'adb');
    await confirmLink(client, android[0], 'lan');
    await write();
    switches[0].resume();
    await confirmLink(client, android[0], 'adb');
    assert.equal(offset, bytes.length);
    stream.close();
    await waitFor('two Android file receipts', () =>
      receipts.filter(m => m.body.receipt_id === id).length >= android.length);
    verifyReceipts(receipts, id, android, bytes);
    // Keep observing the receipt channel through the next transfers and requests.
    await transferToIPhone(client, phones[2]);
    await relayRound(client, web, phones);
    verifyReceipts(receipts, id, android, bytes);
    console.log('[PASS] One 8 MiB Web transfer survived individual and simultaneous USB interruptions. Both CRC32 values match.');
  } finally {
    if (!stream.isClosed) stream.abort('test ended');
    sub.cancel();
  }
}

// Inspect the receiving app. A successful local write cannot prove delivery.
function iPhoneDrop(phone, filename) {
  const args = ['--device', phone.serial, '--domain-type', 'appDataContainer',
    '--domain-identifier', phone.package_name, '--timeout', '15', '--quiet'];
  const folder = 'tmp/connekt_file_drop';
  const find = () => {
    const output = command('xcrun', 'devicectl', 'device', 'info', 'files', ...args,
      '--subdirectory', folder, '--search', filename, '--json-output', '-');
    return iPhoneFile(JSON.parse(output).result.files, filename);
  };
  const pending = size => waitFor('pending iPhone file with ' + size + ' bytes', () => {
    const file = find();
    assert(!file?.complete, 'iPhone exposed an unfinished file');
    return file?.size === size;
  });
  const verify = async bytes => {
    const file = await waitFor('completed file on iPhone', () => {
      const current = find();
      return current?.complete && current;
    });
    assert.equal(file.size, bytes.length);
    const dir = mkdtempSync(join(tmpdir(), 'connekt-readback-'));
    try {
      const local = join(dir, 'received.bin');
      command('xcrun', 'devicectl', 'device', 'copy', 'from', ...args,
        '--source', folder + '/' + file.name, '--destination', local);
      assert.equal(hash(readFileSync(local)), hash(bytes), 'iPhone file contents changed');
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  };
  return { pending, verify, find };
}

async function cancelIPhoneFile(client, phone) {
  const filename = 'cancel-' + randomUUID() + '.bin';
  const drop = iPhoneDrop(phone, filename);
  const bytes = randomBytes(65536);
  const stream = client.channel('file_drop').openStream(phone.peer_id, { filename, size: String(bytes.length) });
  try {
    await stream.write(bytes);
    await drop.pending(bytes.length);
  } finally {
    stream.abort('cancel before EOF');
  }
  await waitFor('canceled iPhone file cleanup', () => {
    const file = drop.find();
    assert(!file?.complete, 'Canceled file reported as complete');
    return !file;
  });
  console.log('[PASS] iPhone discarded a canceled file even after every byte arrived.');
}

async function transferToIPhone(client, phone) {
  await cancelIPhoneFile(client, phone);
  const bytes = randomBytes(3 * MiB);
  const filename = 'matrix-' + randomUUID() + '.bin';
  const drop = iPhoneDrop(phone, filename);
  const stream = client.channel('file_drop').openStream(phone.peer_id, { filename, size: String(bytes.length) });
  const pluggedIn = () => command('ioreg', '-p', 'IOUSB', '-l', '-w', '0')
    .toLowerCase().replaceAll('-', '').includes(phone.serial.toLowerCase().replaceAll('-', ''));
  try {
    await stream.write(bytes.subarray(0, MiB));
    if (options.unplug) {
      await drop.pending(MiB);
      assert(pluggedIn(), 'iPhone USB serial not found in the Mac USB device list');
      console.log('UNPLUG the iPhone now. Keep the app open. Wait for the next prompt.');
      await waitFor('physical unplug', () => !pluggedIn(), 120000);
      await confirmLink(client, phone, 'lan');
    }
    await stream.write(bytes.subarray(MiB, 2 * MiB));
    if (options.unplug) {
      await confirmLink(client, phone, 'lan');
      console.log('RECONNECT the iPhone USB cable now.');
      await waitFor('physical reconnect', pluggedIn, 120000);
      await confirmLink(client, phone, 'usbmux');
    }
    await stream.write(bytes.subarray(2 * MiB));
    stream.close();
    await drop.verify(bytes);
    console.log('[PASS] iPhone file finalized and read back, SHA-256 verified.');
  } finally {
    if (!stream.isClosed) stream.abort('test ended');
  }
}

// With no Wi-Fi fallback the same interruption must instead suspend this phone.
// Keep one healthy receiver active through both a short outage and expiry.
async function checkOutage({ client }, switches, serials) {
  const [moving, stable] = await waitFor('both USB-only Android apps', async () => {
    const selected = selectAndroid(await client.refreshPeers(), serials);
    return selected.every(p => p?.transports.length === 1) && selected;
  });
  const { peer_id: id } = moving;
  const bridge = switches[0];
  const find = async () => (await client.refreshPeers()).find(p => p.peer_id === id);
  const suspended = async () => (await find())?.transports.length === 0;
  const restored = async () => (await find())?.transports.includes('adb');
  const echo = async (peer, text) => {
    const reply = await client.channel('echo').requestTo(peer.peer_id, text, 8000);
    assert.equal(reply.text, (peer === moving ? 'ConnektDemo' : 'appB') + '-echo:' + text);
  };
  const messages = [];
  const sub = client.channel('stream_receipt').onMessage(msg => {
    messages.push({ src: msg.src, body: JSON.parse(msg.text) });
  });
  const channel = client.channel('stream_demo');
  const receipt = randomUUID();
  const bytes = randomBytes(3 * MiB);
  const group = channel.openStream([id, stable.peer_id], { size: String(bytes.length), receipt_id: receipt });
  try {
    await group.write(bytes.subarray(0, MiB));
    await echo(moving, 'before-loss');
    bridge.pause();
    await waitFor('a suspended Android session', suspended);
    await group.write(bytes.subarray(MiB, 2 * MiB));
    await Promise.all([echo(moving, 'during-loss'), (async () => {
      await echo(stable, 'still-online');
      assert(await suspended(), 'Expected the first device to still be offline');
      bridge.resume();
    })()]);
    await waitFor('USB session resume', restored);
    await group.write(bytes.subarray(2 * MiB));
    group.close();
    await waitFor('both resumed file receipts', () => messages.filter(m => m.body.receipt_id === receipt).length >= 2);
    verifyReceipts(messages, receipt, [moving, stable], bytes);
    console.log('[PASS] Short outage: pending request and multicast file resumed, other phone stayed responsive.');

    const stale = randomUUID();
    const direct = channel.openStream(id, { size: String(bytes.length), receipt_id: stale });
    await direct.write(bytes.subarray(0, MiB));
    await echo(moving, 'before-expiry');
    bridge.pause();
    await waitFor('a second suspension', suspended);
    await waitFor('expired peer and remote file cancellation', async () => !await find() && direct.isClosed);
    await assert.rejects(direct.write(bytes), { code: 'PEER_OFFLINE' });
    await echo(stable, 'after-expiry');
    bridge.resume();
    await waitFor('a fresh USB session', restored);
    await echo(moving, 'new-session');
    verifyReceipts(messages, receipt, [moving, stable], bytes);
    assert(!messages.some(m => m.body.receipt_id === stale && m.body.ok), 'Truncated file reported success');
    console.log('[PASS] Expired file failed explicitly, both phones handled fresh requests.');
  } finally {
    sub.cancel();
  }
}

async function checkMixed({ client, ready }, switches, serials) {
  const web = new ConnektClient({ packageName: 'matrix.web', advanced: { autoReconnect: false, persistIdentity: false } });
  web.channel('echo').onRequest(req => 'web-echo:' + req.text);
  try {
    await web.connect(ready.device_ws_url);
    console.log('Waiting for two Android phones and one iPhone. Keep all three on USB and Wi-Fi.');
    const phones = await waitFor('three USB + LAN demos. Check the foreground apps, Wi-Fi and IOS_BUNDLE',
      async () => selectPhones(await client.refreshPeers(), serials, process.env.IOS_BUNDLE), 30000);
    for (const phone of phones) {
      assert.equal(phone.sdk_version, version, phone.model + ': install the candidate Demo');
      await confirmLink(client, phone, phone.active_transport);
    }
    await relayRound(client, web, phones);
    await transferDuringSwitch(client, web, phones, switches);
  } finally {
    web.disconnect();
  }
}

async function withHub(serials, config, verify) {
  const daemon = await spawnDaemon({ binaryPath: binary, adbReversePort: bridgePort,
    enableUdpDiscovery: false, enableBonjour: false, ...config });
  const switches = [];
  const allowLan = !config.transports || config.transports.includes('lan');
  try {
    assert.equal(daemon.ready.version, version, 'Hub version does not match VERSION');
    for (const serial of serials) switches.push(await usbSwitch(serial, adb, { appPort, bridgePort }, allowLan));
    await verify(daemon, switches, serials);
  } finally {
    try {
      for (const result of await Promise.allSettled(switches.map(async s => s.close()))) {
        if (result.status === 'rejected') throw result.reason;
      }
    } finally {
      await daemon.stop();
    }
  }
}

// Exit hooks remove only this run's mappings and stop its child Hub on Ctrl-C.
process.once('SIGINT', () => process.exit(130));
process.once('SIGTERM', () => process.exit(143));
try {
  const serials = preflight();
  checkAndroid(serials);
  const watchdog = setTimeout(() => {
    console.error('[FAIL] Device checks exceeded the overall deadline.');
    process.exit(1);
  }, options.unplug ? 480000 : 180000);
  watchdog.unref();
  await withHub(serials, { transports: ['usb'] }, checkOutage);
  await withHub(serials, { listen: '0.0.0.0:0', pairing: { mode: 'optional' } }, checkMixed);
  console.log('[PASS] Device matrix complete. iPhone cable:', options.unplug ? 'physically replugged' : 'not exercised (UNPLUG=1).');
} catch (error) {
  console.error('[FAIL]', error.message);
  process.exitCode = 1;
}
