// The release checker must not go green when a required device or receipt is missing.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createConnection, createServer } from 'node:net';
import test from 'node:test';
import { crc32 } from 'node:zlib';
import {
  androidDevices, appPort, bridgePort, iPhoneFile, mapping, packages, selectPhones, usbSwitch, verifyReceipts,
} from './device-lab.mjs';

const serials = ['one', 'two'];
const android = serials.map((serial, i) => ({
  serial, platform: 'android', package_name: packages[i], peer_id: 'android-' + i,
  active_transport: 'adb', transports: ['adb', 'lan'],
}));
const ios = {
  serial: 'three', platform: 'ios', package_name: 'dev.mobra.connekt.demo',
  peer_id: 'ios', active_transport: 'usbmux', transports: ['usbmux', 'lan'],
};

test('only the two USB phones may be online when the Hub takes over the ADB ports', () => {
  const one = 'one device usb:0-1\ntwo offline usb:0-2';
  assert.throws(() => androidDevices(one));
  const two = one.replace('offline', 'device');
  assert.deepEqual(androidDevices(two), serials);
  assert.throws(() => androidDevices(two, ['one', 'one']));
  assert.deepEqual(androidDevices(two, ['two', 'one']), ['two', 'one']);
  for (const extra of ['three device usb:0-3', 'emulator-1 device', '10.0.0.1:5555 device']) {
    assert.throws(() => androidDevices(two + '\n' + extra, serials));
  }
  assert.throws(() => androidDevices(one + '\nemulator-1 device'));
});

test('all bytes present on iPhone do not prove that the transfer finished', () => {
  const name = 'uuid_file.bin';
  const final = { name, relativePath: name, metadata: { size: 42 } };
  const partial = { ...final, name: 'incoming/' + name, relativePath: 'incoming/' + name };
  assert.equal(iPhoneFile([partial], 'file.bin').complete, false);
  assert.equal(iPhoneFile([final], 'file.bin').complete, true);
  assert.equal(iPhoneFile([final], 'another.bin'), undefined);
  assert.throws(() => iPhoneFile([partial, final], 'file.bin'));
  assert.throws(() => iPhoneFile([{ ...final, relativePath: 'other/' + name }], 'file.bin'));
});

test('a suspended session, LAN-only phone or two apps on one device cannot cover a missing phone', () => {
  assert.deepEqual(selectPhones([ios, ...android], serials), [...android, ios]);
  for (const transports of [[], ['lan'], ['adb']]) {
    assert.equal(selectPhones([{ ...android[0], transports }, android[1], ios], serials), undefined);
  }
  assert.equal(selectPhones([android[0], { ...android[1], serial: 'one' }, ios], serials), undefined);
  assert.equal(selectPhones([...android, { ...ios, transports: ['lan'] }], serials), undefined);
  assert.throws(() => selectPhones([...android, { ...ios, peer_id: android[0].peer_id }], serials));
});

test('select the iPhone by bundle when multiple demos are active', () => {
  const other = { ...ios, package_name: 'qa.connekt.demo', peer_id: 'other' };
  assert.throws(() => selectPhones([...android, ios, other], serials), /Multiple/);
  assert.deepEqual(selectPhones([...android, ios, other], serials, other.package_name), [...android, other]);
});

test('phone selection survives identical names, changed models and reversed discovery order', () => {
  const [a, b, i] = [...android, ios].map((p, j) => ({
    ...p, serial: 'new-' + j, app_name: 'same', model: 'same', manufacturer: 'same',
  }));
  const otherApp = { ...a, serial: b.serial, peer_id: 'different-app' };
  const order = [a.serial, b.serial];
  assert.deepEqual(selectPhones([otherApp, i, b, a], order), [a, b, i]);
  a.model = 'renamed';
  b.app_name = 'renamed';
  assert.deepEqual(selectPhones([b, a, i], order).map(p => p.peer_id), [a.peer_id, b.peer_id, i.peer_id]);
});

test('each intended receiver must confirm this exact transfer once', () => {
  const bytes = Buffer.from([0, 255, 1, 7]);
  const body = { receipt_id: 'id', ok: true, status: 'EOF', bytes: 4, crc32: crc32(bytes).toString(16).padStart(8, '0') };
  const [a, b] = android.map(p => ({ src: p.peer_id, body }));
  const old = { ...b, body: { ...body, receipt_id: 'old' } };
  const check = messages => verifyReceipts(messages, 'id', android, bytes);
  check([old, b, a]);
  for (const wrong of [[a, old], [a, a], [a, b, b], [a, { ...b, src: 'wrong' }]]) {
    assert.throws(() => check(wrong));
  }
  for (const change of [{ crc32: 'wrong' }, { bytes: 3 }, { ok: false }, { status: 'ERROR' }]) {
    assert.throws(() => check([a, { ...b, body: { ...body, ...change } }]));
  }
});

test('USB interruption drops real TCP connections, allows reconnect and preserves a new owner', { timeout: 5000 }, async t => {
  const echo = createServer(socket => socket.pipe(socket));
  echo.listen(0, '127.0.0.1');
  await once(echo, 'listening');
  t.after(() => echo.close());
  const forwards = new Map([['tcp:' + bridgePort, 'tcp:' + echo.address().port]]);
  const fake = (serial, cmd, flag, source, target) => {
    assert.equal(cmd, 'reverse');
    if (flag === '--list') return [...forwards].map(([s, d]) => 'UsbFfs ' + s + ' ' + d).join('\n');
    if (flag === '--remove') return forwards.delete(source);
    assert.equal(flag, '--no-rebind');
    assert(!forwards.has(source));
    forwards.set(source, target);
  };
  const relay = await usbSwitch('mock', fake);
  const connect = async () => {
    const port = mapping(fake('', 'reverse', '--list'), appPort).slice(4);
    const sock = createConnection(Number(port), '127.0.0.1');
    t.after(() => sock.destroy());
    sock.write('ping');
    assert.equal(String((await once(sock, 'data'))[0]), 'ping');
    return sock;
  };
  try {
    const dropped = once(await connect(), 'close');
    relay.pause();
    await dropped;
    relay.resume();
    await connect();
    forwards.set('tcp:' + appPort, 'tcp:1');
  } finally {
    relay.close();
  }
  assert.equal(forwards.get('tcp:' + appPort), 'tcp:1');
  const failed = usbSwitch('mock', fake);
  await assert.rejects(failed);
  assert.equal(forwards.get('tcp:' + appPort), 'tcp:1');
  forwards.delete('tcp:' + appPort);
  (await usbSwitch('mock', fake)).close();
  assert.equal(forwards.size, 1);
});
