import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createPrivateKey, randomUUID, X509Certificate } from 'node:crypto';
import tls from 'node:tls';
import { once } from 'node:events';
import { chmod, copyFile, mkdir, mkdtemp, readFile, readdir, realpath, rename, rm, writeFile } from 'node:fs/promises';
import { rpc } from './tui-tmux/native-rpc.mjs';
import { createConnection, createServer } from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';

const windows = process.platform === 'win32';
const suffix = windows ? '.exe' : '';
const debug = path.resolve(process.env.CARGO_TARGET_DIR || 'target', 'debug');
const cli = path.resolve(process.env.DIM_SHARING_TEST_CLI || path.join(debug, 'dimcode' + suffix));
const helper = path.join(path.dirname(cli), 'dim-sharing' + suffix);
const fixture = path.join(debug, 'examples', 'sharing-shutdown-fixture' + suffix);
const model = path.resolve(import.meta.dirname, '../crates/dim-agent-aimux/examples/offline.json');

async function environment(t) {
  const temp = await mkdtemp(path.join(os.tmpdir(), 'dim-net-'));
  const a = path.join(temp, 'a'), b = path.join(temp, 'b'), tmp = path.join(temp, 'tmp');
  const env = { ...process.env, HOME: temp, TMPDIR: tmp, DIMCODE_HOME: b, DIMCODE_UPDATE_CHECK: '0', DIMCODE_SHARING_LISTEN: '127.0.0.1:0' };
  const children = new Set();
  function start(args, program = cli, extraEnv) {
    const child = spawn(program, args, { env: { ...env, ...extraEnv }, cwd: temp, stdio: 'pipe' });
    children.add(child);
    child.on('close', () => children.delete(child));
    return child;
  }
  async function run(args, input = '', program = cli, extraEnv) {
    const child = start(args, program, extraEnv), out = [], err = [];
    child.stdout.on('data', chunk => out.push(chunk));
    child.stderr.on('data', chunk => err.push(chunk));
    child.stdin.end(input);
    const [code] = await once(child, 'close');
    return { code, out: Buffer.concat(out).toString(), err: Buffer.concat(err).toString() };
  }
  t.after(async () => {
    for (const child of children) child.kill();
    await Promise.allSettled([...children].map(child => once(child, 'close')));
    await rm(temp, { recursive: true, force: true });
  });
  await mkdir(tmp, { mode: 0o700 });
  return { temp, a, b, tmp, env, start, run };
}

async function rejectDifferentComputer(start, home, address, code) {
  const child = start(['--home', path.join(home, 'rust'), 'tunnel', address], helper);
  let diagnostic = '';
  child.stderr.on('data', data => { diagnostic += data; });
  const closed = once(child, 'close');
  child.stdin.write(JSON.stringify({identity: 'A'.repeat(32), code, remember: true}) + '\n');
  const [exit] = await closed;
  assert.notEqual(exit, 0);
  assert.match(diagnostic, /pin-mismatch/);
}

test('a remembered shared link carries independent native streams, large frames and revocation', { skip: windows, timeout: 90_000 }, async (t) => {
  const { temp, a, b, env, start, run } = await environment(t);
  for (const flag of ['--help', '--version']) {
    const local = await run([flag]);
    const targeted = await run(['--target', '127.0.0.1:1', flag]);
    assert.deepEqual(targeted, local);
  }
  const target = path.join(b, 'rust', 'daemon.sock');
  async function share(...args) {
    const result = await run(['--home', b, '--model-config', model, 'share', ...args]);
    assert.equal(result.code, 0, result.err);
    return JSON.parse(result.out);
  }
  await mkdir(path.dirname(target), { recursive: true, mode: 0o700 });
  await chmod(path.dirname(target), 0o700);
  const staging = path.join(path.dirname(target), 'dimcode.sqlite.web-uploads');
  const abandoned = path.join(staging, 'upload-abandoned');
  await mkdir(abandoned, {recursive: true, mode: 0o700});
  await writeFile(path.join(abandoned, 'upload'), 'partial upload');
  const disabled = await run(['--home', a, 'share', 'disable']);
  assert.equal(disabled.code, 0, disabled.err);
  assert.equal(JSON.parse(disabled.out).enabled, false);
  await assert.rejects(readFile(path.join(a, 'rust', 'daemon.sock')), { code: 'ENOENT' });
  const replacement = path.join(temp, 'sharing-helper');
  await writeFile(replacement, '', { mode: 0o600 });
  env.DIM_TEST_SHARING_HELPER = helper;
  const server = start(['app-server', '--sharing-helper', replacement, '--home', path.dirname(target), '--model-config', model, '--no-ws', '--unix', target]);
  const diagnostics = createInterface({ input: server.stderr })[Symbol.asyncIterator]();
  async function waitForDiagnostic(message) {
    for (;;) {
      const { value, done } = await diagnostics.next();
      assert.ok(!done, 'the sharing supervisor stopped before ' + message);
      if (value.includes(message)) return;
    }
  }
  await Promise.all([once(server.stdout, 'data'), waitForDiagnostic('Remote sharing could not start')]);
  const direct = await rpc(target);
  t.after(() => direct.stream.destroy());
  await writeFile(replacement, [
    '#!/bin/sh', 'if [ ! -e "$2/restart-check" ]; then',
    '  touch "$2/restart-check"', '  exit 1', 'fi',
    'echo $$ > "$2/sharing-supervisor.pid"', 'echo "starting repaired helper" >&2', 'exec "$DIM_TEST_SHARING_HELPER" "$@"', '',
  ].join('\n'));
  await chmod(replacement, 0o700);
  await waitForDiagnostic('starting repaired helper');
  assert.equal((await share('status')).enabled, false);
  const enabled = await share('enable');
  const { name, addresses: [address], types } = enabled;
  assert.ok(!('token' in enabled) && !('code' in enabled));
  const issue = async () => (await share('pair-code')).code;
  const code = await issue();
  assert.match(code, /^[0-9A-HJKMNP-TV-Z]{4}(-[0-9A-HJKMNP-TV-Z]{4}){3}$/);
  const {port, terminalPort} = types[0].config;
  assert.equal(port, Number(address.split(':').at(-1)));
  assert.ok(terminalPort > 0 && terminalPort !== port);
  assert.deepEqual(types[0], {id: 'lan', state: 'ready', routes: [address], config: {port, terminalPort}});
  assert.equal(types[1].id, 'tailscale');
  const runtime = path.join(b, 'rust', 'sharing', 'lan-runtime');
  const listener = (await readdir(runtime)).find(name => name.startsWith('listener-'));
  const ca = await readFile(path.join(runtime, listener, 'cert.pem'));
  const anonymous = tls.connect({host: '127.0.0.1', port: terminalPort, ca,
    servername: new X509Certificate(ca).subjectAltName.slice(4), ALPNProtocols: ['rutis-admit/1']});
  const [tlsError] = await once(anonymous, 'error');
  assert.match(tlsError.message, /certificate required|bad certificate/i);

  const clientDir = path.join(a, 'rust', 'sharing');
  const retired = path.join(clientDir, 'known.json');
  const knownFile = path.join(clientDir, 'devices.json');
  const legacyPin = 'A'.repeat(32);
  await mkdir(clientDir, { recursive: true, mode: 0o700 });
  await writeFile(retired, JSON.stringify({
    tokens: { [legacyPin]: { name, token: "retired" } }, routes: { [address]: legacyPin },
  }), { mode: 0o600 });
  const discovered = await run(['--home', a, 'share', 'discover']);
  assert.equal(discovered.code, 0, discovered.err);
  assert.deepEqual(JSON.parse(discovered.out).filter(device => device.verified), []);
  await assert.rejects(readFile(retired), { code: 'ENOENT' });
  const clientArgs = ['--home', a, 'share', 'connect', address];
  const unpaired = await run([...clientArgs, '--', 'mcp', 'list'], 'incorrect\n');
  assert.notEqual(unpaired.code, 0);
  assert.match(unpaired.err, /Pairing code: /);
  await assert.rejects(readFile(knownFile), { code: 'ENOENT' });
  await rejectDifferentComputer(start, a, address, code);
  await assert.rejects(readFile(knownFile), { code: 'ENOENT' });

  const hold = start(['--home', path.join(a, 'rust'), 'tunnel', address], helper);
  let tunnelError = '';
  hold.stderr.on('data', chunk => { tunnelError += chunk; });
  const ready = createInterface({ input: hold.stdout })[Symbol.asyncIterator]();
  hold.stdin.write(JSON.stringify({ code, remember: true }) + '\n');
  const { value, done } = await ready.next();
  assert.equal(done, false, tunnelError || 'the authenticated tunnel reports its private endpoint');
  assert.ok(JSON.parse(value).endpoint, value);
  const { endpoint: proxy, identity: pin } = JSON.parse(value);
  const paired = JSON.parse(await readFile(knownFile, 'utf8'));
  const clientCert = paired.devices[pin].certificate;
  const leaf = new X509Certificate(Buffer.from(clientCert.leaf, 'base64'));
  const issuer = new X509Certificate(Buffer.from(clientCert.issuer, 'base64'));
  assert.ok(leaf.verify(issuer.publicKey), 'the enrolled client certificate is signed by the sharing authority');
  assert.equal(paired.version, 3);
  assert.ok(!JSON.stringify(paired).includes(code));
  const savedSecret = paired.devices[pin].credential.secret;
  paired.devices[pin].credential.secret = Buffer.alloc(24).toString('base64');
  delete paired.devices[pin].certificate;
  await writeFile(knownFile, JSON.stringify(paired));
  const invalidEnrollment = await run([...clientArgs, '--', 'mcp', 'list']);
  assert.notEqual(invalidEnrollment.code, 0);
  assert.match(invalidEnrollment.err, /admission-denied/);
  assert.equal(invalidEnrollment.out, '');
  assert.equal(await readFile(knownFile, 'utf8'), JSON.stringify(paired));
  paired.devices[pin].certificate = clientCert;
  await writeFile(knownFile, JSON.stringify(paired));
  const certOnly = await run([...clientArgs, '--no-remember', '--', 'mcp', 'list']);
  assert.equal(certOnly.code, 0, certOnly.err);
  paired.devices[pin].credential.secret = savedSecret;
  await writeFile(knownFile, JSON.stringify(paired));
  const sharingDir = path.join(b, 'rust', 'sharing');
  const settingsFile = path.join(sharingDir, 'sharing.json');
  const originalSettings = await readFile(settingsFile, 'utf8');
  const supervisor = Number(await readFile(path.join(b, 'rust', 'sharing-supervisor.pid'), 'utf8'));
  const setSettings = async contents => {
    await writeFile(settingsFile + '.new', contents, {mode: 0o600});
    await rename(settingsFile + '.new', settingsFile);
  };
  process.kill(supervisor, 'SIGSTOP');
  try {
    await setSettings(JSON.stringify({...JSON.parse(originalSettings), enabled: false}));
    const disabled = await run([...clientArgs, '--', 'mcp', 'list']);
    assert.notEqual(disabled.code, 0);
    assert.match(disabled.err, /sharing-disabled/);
    assert.equal(disabled.out, '');
    assert.equal(await readFile(knownFile, 'utf8'), JSON.stringify(paired));
    const cert = `-----BEGIN CERTIFICATE-----\n${clientCert.leaf}\n-----END CERTIFICATE-----`;
    const key = createPrivateKey({key: {...leaf.publicKey.export({format: 'jwk'}),
      d: Buffer.from(clientCert.seed, 'base64').toString('base64url')}, format: 'jwk'});
    const directBusiness = tls.connect({host: '127.0.0.1', port: terminalPort, ca, cert,
      key: key.export({format: 'pem', type: 'pkcs8'}), servername: new X509Certificate(ca).subjectAltName.slice(4),
      ALPNProtocols: ['rutis-admit/1']});
    await assert.rejects(once(directBusiness, 'secureConnect'));
  } finally {
    try { await setSettings(originalSettings); } finally { process.kill(supervisor, 'SIGCONT'); }
  }
  const guest = path.join(temp, 'guest');
  const replay = await run(['--home', guest, 'share', 'connect', address, '--', 'mcp', 'list'], code + '\n');
  assert.notEqual(replay.code, 0);
  assert.match(replay.err, /invalid or expired/i);
  const guestCommand = await run(['--home', guest, 'share', 'connect', address, '--no-remember', '--', 'mcp', 'list'], (await issue()) + '\n');
  assert.equal(guestCommand.code, 0, guestCommand.err);
  await assert.rejects(readFile(path.join(guest, 'rust', 'sharing', 'devices.json')), { code: 'ENOENT' });
  const first = await rpc(proxy), second = await rpc(proxy);
  t.after(() => { first.stream.destroy(); second.stream.destroy(); });
  const database = path.join(temp, 'keyboard.sqlite');
  const localOutput = path.join(temp, 'timeline.json');
  await writeFile(database, 'local fixture');
  for (const args of [
    ['daemon', 'vacuum', '--database', database], ['export', 'fixture-session', '--database', database, '--output', localOutput],
    ['migration', 'list'], ['update'], ['web', 'install'], ['share', 'enable'], ['--fullscreen', 'default'],
  ]) {
    const refused = await run([...clientArgs, '--', ...args]);
    assert.notEqual(refused.code, 0);
    assert.match(refused.err, /unavailable through a shared connection/, args.join(' '));
  }
  assert.equal(await readFile(database, 'utf8'), 'local fixture');
  for (const file of [localOutput, path.join(a, 'config.json'), path.join(a, 'rust', 'daemon.sock')]) {
    await assert.rejects(readFile(file), { code: 'ENOENT' });
  }
  assert.equal(first.hello.instanceId, direct.hello.instanceId);
  assert.deepEqual(first.hello.features, direct.hello.features);
  for (let attempt = 0; attempt < 50; attempt++) {
    const { result } = await direct.call('mcp.catalog', {});
    if (result.userApplication.appliedRevision === result.userRevision && result.pluginApplication.appliedRevision) break;
    await delay(50);
  }
  for (const [method, params] of [['mcp.catalog', {}], ['plugin.list', {}], ['sharing.absent', {}]]) {
    const { id: _local, ...local } = await direct.call(method, params);
    const { id: _remote, ...remote } = await first.call(method, params);
    assert.deepEqual(remote, local);
  }
  const folder = path.join(temp, 'remote-only');
  await mkdir(folder);
  for (const dir of ['vendor', 'target', '.hidden']) await mkdir(path.join(folder, dir));
  const file = path.join(folder, 'readme.txt');
  await writeFile(file, 'file');
  const directories = await first.call('workspace.files.directories', { path: folder });
  assert.deepEqual(directories.result.directories.map(dir => dir.name), ['target', 'vendor']);
  assert.ok((await first.call('workspace.files.directories', { path: file })).error);
  assert.deepEqual((await first.call('session.active', {})).result, []);
  const { result: session } = await direct.call('session.create', { cwd: temp });
  assert.equal((await first.call('session.attach', { sessionId: session.sessionId })).result.sessionId, session.sessionId);
  const {sessionId} = session;
  assert.ok(!(await readdir(staging)).includes('upload-abandoned'), 'startup cleaned a previous interrupted reception');
  const complete = await second.call('workspace.files.complete', {cwd: folder, query: 'readme'});
  assert.deepEqual(complete.result.candidates.map(({insertText, absolutePath, dir, image}) =>
    [insertText, absolutePath, dir, image]), [['readme.txt', await realpath(file), false, false]]);
  const upload = 'native.uploadSessionFile';
  assert.ok(second.hello.features.includes(upload));
  const bytes = Buffer.alloc(16 * 1024 * 1024);
  for (let offset = 0; offset < bytes.length; offset++) bytes[offset] = offset % 251;
  const header = {sessionId, name: '记录 1.bin', byteLength: bytes.length, image: false};
  const refused = await rpc(proxy);
  const tooLarge = await refused.call(upload, {...header, byteLength: bytes.length + 1});
  assert.equal(tooLarge.error.data.appError, 'attachment_too_large');
  refused.stream.destroy();
  const short = await rpc(proxy);
  const shortReady = short.receive(message => message.method === upload + '.ready');
  short.stream.write(JSON.stringify({jsonrpc: '2.0', id: 2, method: upload, params: header}) + '\n');
  await shortReady;
  short.stream.end(bytes.subarray(0, 100));
  short.stream.destroy();
  const binary = await rpc(proxy);
  const admitted = binary.receive(message => message.method === upload + '.ready');
  binary.stream.write(JSON.stringify({jsonrpc: '2.0', id: 2, method: upload, params: header}) + '\n');
  await admitted;
  binary.stream.write(bytes.subarray(0, 17));
  assert.equal((await second.call('session.active', {})).result[0].sessionId, sessionId);
  binary.stream.write(bytes.subarray(17));
  const receipt = await binary.receive(message => message.id === 2);
  assert.ok(receipt.result, JSON.stringify(receipt.error));
  assert.equal(receipt.result.bytes, bytes.length);
  assert.deepEqual(await readFile(receipt.result.path), bytes);
  binary.stream.destroy();
  const active = (await second.call('session.active', {})).result;
  assert.deepEqual(active.map(s => [s.sessionId, s.cwd, s.running]), [[session.sessionId, await realpath(temp), false]]);
  const notice = first.receive(message => message.method === 'session.event' && message.params.sessionId === session.sessionId);
  assert.ok((await direct.call('session.submit', { sessionId: session.sessionId, text: 'Hello' })).result);
  await notice;
  const catalog = await second.call('session.catalog', { limit: 20, withPreview: true });
  assert.ok(
    catalog.result.sessions.some(row => row.sessionId === session.sessionId),
    'the shared entry serves the catalog the computer picker reads',
  );
  first.stream.destroy();
  const large = { key: 'x'.repeat(1024 * 1024) };
  const expected = await direct.call('sharing.absent', large);
  const actual = await second.call('sharing.absent', large);
  assert.deepEqual(actual.error, expected.error);
  const heldBin = path.join(temp, 'held-bin');
  await mkdir(heldBin);
  const heldHelper = path.join(heldBin, 'dim-sharing');
  await copyFile(helper, heldHelper);
  await writeFile(path.join(heldBin, 'dim-terminal-transport'), [
    '#!/bin/sh',
    'if [ "$1" = link ] && grep -q "go:link-tcp-dial" "$2" && grep -q "go:dim-terminal-sessions" "$2"; then',
    '  touch "$DIM_TEST_STAGE/dialing"',
    '  for i in $(seq 1 200); do [ -f "$DIM_TEST_STAGE/resume" ] && break; sleep 0.05; done',
    '  [ -f "$DIM_TEST_STAGE/drop" ] && exit 1',
    'fi',
    'exec "$DIM_TEST_TRANSPORT" "$@"', '',
  ].join('\n'), {mode: 0o700});
  async function holdBusinessDial() {
    const pairingCode = await issue();
    const stage = await mkdtemp(path.join(temp, 'handoff-'));
    const saved = await readFile(knownFile, 'utf8');
    const pending = run(['--home', path.join(a, 'rust'), 'connect', address, '--pair', '--', 'mcp', 'list'],
      pairingCode + '\n', heldHelper, {DIM_TEST_STAGE: stage, DIM_TEST_TRANSPORT: path.join(path.dirname(helper), 'dim-terminal-transport')});
    for (let i = 0; i < 100; i++) {
      if ((await readdir(stage)).includes('dialing')) break;
      await delay(50);
    }
    assert.ok((await readdir(stage)).includes('dialing'), 'registration completed before the business dial was held');
    return async reason => {
      if (reason === 'offline') await writeFile(path.join(stage, 'drop'), '');
      await writeFile(path.join(stage, 'resume'), '');
      const result = await pending;
      assert.notEqual(result.code, 0);
      assert.equal(result.out, '');
      if (reason === 'offline') {
        assert.match(result.err, /LAN link failed to start/);
        assert.doesNotMatch(result.err, /revoked|sharing-disabled|admission-denied/);
      } else {
        assert.ok(result.err.includes(reason), result.err);
      }
      assert.equal(await readFile(knownFile, 'utf8'), saved);
    };
  }
  const lostBusiness = await holdBusinessDial();
  await lostBusiness('offline');
  const resetHandoff = await holdBusinessDial();
  const pendingClose = once(second.stream, 'close');
  const handshake = createConnection({ host: '127.0.0.1', port: Number(address.split(':').at(-1)) });
  await once(handshake, 'connect');
  handshake.write(Buffer.from([22, 3]));
  const interrupted = new Promise(resolve => {
    handshake.on('error', () => {});
    handshake.once('close', resolve);
    handshake.resume();
  });
  const beforeReset = await readFile(knownFile, 'utf8');
  await share('reset');
  await resetHandoff('revoked');
  await Promise.all([pendingClose, interrupted]);
  hold.stdin.end();
  const stale = await run([...clientArgs, '--', 'mcp', 'list']);
  assert.notEqual(stale.code, 0);
  assert.match(stale.err, /--pair.*Pairing was reset.*revoked/);
  assert.equal(stale.out, '');
  assert.equal(await readFile(knownFile, 'utf8'), beforeReset);
  assert.doesNotMatch(stale.err, /Pairing code: /, 'reconnect must try its saved credential');
  const current = await share('status');
  assert.ok(!('token' in current) && !('code' in current));
  const repaired = await run([...clientArgs, '--pair', '--', 'mcp', 'list'], (await issue()) + '\n');
  assert.equal(repaired.code, 0, repaired.err);
  const reconnected = await run([...clientArgs, '--', 'mcp', 'list']);
  assert.equal(reconnected.code, 0, reconnected.err);
  assert.doesNotMatch(reconnected.err, /Pairing code: /);
  const selected = await run(['--home', path.join(a, 'rust'), 'known'], '', helper);
  assert.equal(JSON.parse(selected.out).find(device => device.verified).identity, pin);
  const beforeSelection = await readFile(knownFile, 'utf8');
  const otherPin = (pin[0] === 'a' ? 'b' : 'a') + pin.slice(1);
  const changed = await run(['--home', path.join(a, 'rust'), 'tunnel', address],
    JSON.stringify({ identity: otherPin, code: await issue(), remember: true }) + '\n', helper);
  assert.notEqual(changed.code, 0);
  assert.match(changed.err, /selected computer identity changed/);
  assert.equal(await readFile(knownFile, 'utf8'), beforeSelection);
  let staleDials = 0;
  const staleRoutes = [];
  for (let i = 0; i < 3; i++) {
    const withdrawn = createServer(socket => {
      staleDials++;
      socket.on('error', () => {});
      socket.resume();
    });
    withdrawn.listen(0, '127.0.0.1');
    await once(withdrawn, 'listening');
    t.after(() => withdrawn.close());
    staleRoutes.push({ type: 'lan', endpoint: `127.0.0.1:${withdrawn.address().port}` });
  }
  const staleAddress = staleRoutes[0].endpoint;
  const saved = JSON.parse(await readFile(knownFile, 'utf8'));
  saved.devices[pin].routes.unshift(...staleRoutes);
  await writeFile(knownFile, JSON.stringify(saved));
  const fallbackStarted = Date.now();
  const fallback = await run(['--home', a, 'share', 'connect', staleAddress, '--', 'mcp', 'list']);
  assert.equal(fallback.code, 0, fallback.err);
  assert.ok(Date.now() - fallbackStarted < 30_000, 'the next route connects within the picker deadline');
  assert.equal(staleDials, staleRoutes.length);
  const afterFallback = JSON.parse(await readFile(knownFile, 'utf8'));
  assert.equal(afterFallback.devices[pin].preferred, 'lan');
  assert.deepEqual(afterFallback.devices[pin].routes, [
    { type: 'lan', endpoint: address }, ...staleRoutes,
  ]);
  const named = await run(['--home', a, '--target', current.name, '--cwd', folder, 'mcp', 'list']);
  assert.equal(named.code, 0, named.err);
  assert.equal(named.out, reconnected.out);
  assert.equal(staleDials, staleRoutes.length, 'a named reconnect starts with the last successful route');
  const alternateAddress = address.replace('127.0.0.1', 'localhost');
  const alternate = await run(['--home', a, 'share', 'connect', alternateAddress, '--', 'mcp', 'list']);
  assert.equal(alternate.code, 0, alternate.err);
  assert.doesNotMatch(alternate.err, /Pairing code: /, 'a different route to the same authenticated instance can reconnect');
  const remembered = JSON.parse(await readFile(knownFile, 'utf8'));
  assert.deepEqual(remembered.devices[pin].routes[0], { type: 'lan', endpoint: alternateAddress });
  const disabledHandoff = await holdBusinessDial();
  const stopped = await share('disable');
  await disabledHandoff('sharing-disabled');
  assert.deepEqual(stopped.addresses, []);
  assert.deepEqual(stopped.types, []);
  const withdrawnPort = createConnection({host: '127.0.0.1', port: Number(address.split(':').at(-1))});
  await assert.rejects(once(withdrawnPort, 'connect'), { code: 'ECONNREFUSED' });
  const reopened = await share('enable');
  const previousCertificate = remembered.devices[pin].certificate;
  const restart = await run(['--home', a, 'share', 'connect', reopened.addresses[0], '--', 'mcp', 'list']);
  assert.equal(restart.code, 0, restart.err);
  assert.deepEqual(JSON.parse(await readFile(knownFile, 'utf8')).devices[pin].certificate, previousCertificate);
  const lastCode = await issue();
  const lastPair = await run(['--home', guest, 'share', 'connect', reopened.addresses[0], '--no-remember', '--', 'mcp', 'list'], lastCode + '\n');
  assert.equal(lastPair.code, 0, lastPair.err);
  process.kill(supervisor, 'SIGKILL');
  await waitForDiagnostic('starting repaired helper');
  assert.ok(!('pairing' in JSON.parse(await readFile(settingsFile, 'utf8'))));
  const recovered = await share('rename', name);
  const spent = await run(['--home', guest, 'share', 'connect', recovered.addresses[0], '--', 'mcp', 'list'], lastCode + '\n');
  assert.notEqual(spent.code, 0);
  assert.match(spent.err, /invalid or expired/i);
  await share('disable');
});

test('a saved address can be paired with a replacement after forgetting the old computer', {timeout: 90_000}, async t => {
  const {temp, a, start, run} = await environment(t);
  async function command(args, input = '', program = cli) {
    const result = await run(args, input, program);
    assert.equal(result.code, 0, result.err);
    return result.out;
  }
  async function host(label) {
    const home = path.join(temp, label, 'rust');
    await mkdir(home, {recursive: true, mode: 0o700});
    const endpoint = windows ? String.raw`\\.\pipe\dim-test-${randomUUID()}` : path.join(home, 'daemon.sock');
    const server = start(['app-server', '--home', home, '--model-config', model, '--sharing-helper', helper,
      windows ? '--pipe' : '--unix', endpoint, '--no-ws']);
    server.stderr.resume();
    await once(server.stdout, 'data');
    const share = async (...args) => JSON.parse(await command(['--home', home, ...args], '', helper));
    await share('rename', 'Office');
    const {addresses: [address]} = await share('enable');
    return {address, code: async () => (await share('pair-code')).code};
  }
  const old = await host('old'), other = await host('other'), replacement = await host('replacement');
  let destination = old.address;
  const proxy = createServer(incoming => {
    const outgoing = createConnection({host: '127.0.0.1', port: Number(destination.split(':').at(-1))});
    incoming.on('error', () => outgoing.destroy());
    outgoing.on('error', () => incoming.destroy());
    incoming.pipe(outgoing).pipe(incoming);
  });
  proxy.listen(0, '127.0.0.1');
  await once(proxy, 'listening');
  t.after(() => proxy.close());
  const address = '127.0.0.1:' + proxy.address().port;
  const args = (target, ...flags) => ['--home', a, 'share', 'connect', target, ...flags, '--', 'mcp', 'list'];
  const devices = async () => JSON.parse(await readFile(path.join(a, 'rust', 'sharing', 'devices.json'))).devices;
  assert.notEqual(other.address, '127.0.0.1:7443');
  const initialCode = await other.code();
  assert.equal(initialCode.split('-').length, 4);
  const wrongCode = (initialCode[0] === '0' ? '1' : '0') + initialCode.slice(1);
  const refused = await run(args('127.0.0.1'), wrongCode + '\n');
  assert.notEqual(refused.code, 0);
  assert.match(refused.err, /invalid or expired/);
  await assert.rejects(devices(), {code: 'ENOENT'});
  await command(args('127.0.0.1'), initialCode.toLowerCase().replaceAll('-', '') + '\n');
  const [first] = Object.values(await devices());
  assert.deepEqual(first.routes, [{type: 'lan', endpoint: other.address}]);
  await command(args('127.0.0.1'));
  const unrelated = await devices();
  await command(args(address, '--pair'), (await old.code()) + '\n');
  const before = await devices();
  assert.equal(Object.keys(before).length, 2);
  destination = replacement.address;
  const code = (await replacement.code()) + '\n';
  const rePair = await run(args(address, '--pair'), code);
  assert.notEqual(rePair.code, 0);
  assert.match(rePair.err, /pin-mismatch/);
  assert.match(rePair.err, /share forget/);
  const ambiguous = await run(['--home', a, 'share', 'forget', 'Office']);
  assert.notEqual(ambiguous.code, 0);
  assert.match(ambiguous.err, /multiple computers match/);
  assert.match(ambiguous.err, /Office-1/);
  assert.match(ambiguous.err, /Office-2/);
  assert.doesNotMatch(ambiguous.err, /127\.0\.0\.1:\d/);
  const ambiguousIP = await run(['--home', a, 'share', 'forget', '127.0.0.1']);
  assert.notEqual(ambiguousIP.code, 0);
  assert.deepEqual(await devices(), before);
  await command(['--home', a, 'share', 'forget', address]);
  assert.deepEqual(await devices(), unrelated);
  await command(args(address), code);
  const after = await devices();
  const newPin = Object.keys(after).find(pin => !(pin in before));
  assert.ok(newPin);
  assert.deepEqual(after[newPin].routes, [{type: 'lan', endpoint: address}]);
  assert.deepEqual(Object.keys(after).sort(), [...Object.keys(unrelated), newPin].sort());
  await command(args(other.address));
});

test('Windows status preserves the owner and permissions of an existing sharing directory', {skip: !windows}, async t => {
  const {a, run} = await environment(t);
  const status = () => run(['--home', a, 'status'], '', helper);
  const dir = path.join(a, 'sharing');
  const acl = async script => {
    const result = await run(['-NoProfile', '-NonInteractive', '-Command', "$ErrorActionPreference = 'Stop'; " + script],
      '', 'powershell.exe', { DIM_TEST_SHARING_DIR: dir });
    assert.equal(result.code, 0, result.err);
    return result.out.trim();
  };
  assert.equal((await status()).code, 0);
  const descriptor = () => acl('(Get-Acl -LiteralPath $env:DIM_TEST_SHARING_DIR).Sddl');
  const original = await descriptor();
  const existing = await status();
  assert.equal(existing.code, 0, existing.err);
  assert.equal(await descriptor(), original);
  const change = await run([dir, '/grant', '*S-1-1-0:(OI)(CI)R'], '', 'icacls.exe');
  assert.equal(change.code, 0, change.err);
  const elevated = await acl('([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)');
  if (elevated === 'True') {
    const otherOwner = await run([dir, '/setowner', '*S-1-5-32-544'], '', 'icacls.exe');
    assert.equal(otherOwner.code, 0, otherOwner.err);
  }
  const before = await descriptor();
  const refusal = await status();
  assert.notEqual(refusal.code, 0);
  assert.match(refusal.err, elevated === 'True' ? /different owner/ : /private inheritable access list/);
  assert.equal(await descriptor(), before);
});

test('a native file receipt arrives before the client closes the socket or named pipe', { timeout: 30_000 }, async (t) => {
  const { temp, b, start } = await environment(t);
  const native = path.join(b, 'rust');
  const endpoint = windows ? String.raw`\\.\pipe\dim-test-${randomUUID()}` : path.join(native, 'daemon.sock');
  await mkdir(native, { recursive: true, mode: 0o700 });
  const server = start(['app-server', '--home', native, '--model-config', model,
    windows ? '--pipe' : '--unix', endpoint, '--no-ws']);
  await once(server.stdout, 'data');
  const control = await rpc(endpoint);
  const binary = await rpc(endpoint);
  try {
    const { result: session } = await control.call('session.create', { cwd: temp });
    const bytes = Buffer.from([0, 10, 255, 0, 128]);
    const method = 'native.uploadSessionFile';
    const params = { sessionId: session.sessionId, name: '记录 1.bin', byteLength: bytes.length, image: false };
    binary.stream.write(JSON.stringify({ jsonrpc: '2.0', id: 2, method, params }) + '\n');
    await binary.receive(message => message.method === method + '.ready');
    binary.stream.write(bytes);
    const receipt = await binary.receive(message => message.id === 2);
    assert.ok(receipt.result, JSON.stringify(receipt.error));
    assert.deepEqual(await readFile(receipt.result.path), bytes);
  } finally {
    binary.stream.destroy();
    control.stream.destroy();
  }
});

test('daemon stop reports the same cleanup result through direct and shared connections', { timeout: 90_000 }, async (t) => {
  const { temp, a, start, run } = await environment(t);
  for (const fail of [false, true]) {
    await t.test(fail ? 'remote stop preserves a delayed cleanup error' : 'remote stop waits for successful cleanup', async () => {
      const results = [];
      for (const shared of [false, true]) {
        const home = path.join(temp, 'stop-' + Number(fail) + Number(shared));
        const native = path.join(home, 'rust');
        const endpoint = windows ? String.raw`\\.\pipe\dim-test-${randomUUID()}` : path.join(native, 'daemon.sock');
        await mkdir(native, { recursive: true, mode: 0o700 });
        const owner = start(['--home', native, '--model-config', model, windows ? '--pipe' : '--unix', endpoint,
          '--no-ws', '--sharing-helper', helper], fixture, fail ? { DIM_TEST_FAIL_CLEANUP: '1' } : {});
        const ended = once(owner, 'close');
        let diagnostics = '';
        owner.stderr.on('data', chunk => { diagnostics += chunk; });
        const ready = createInterface({ input: owner.stdout })[Symbol.asyncIterator]();
        assert.equal((await ready.next()).done, false, diagnostics);
        const setup = await rpc(endpoint);
        assert.ok((await setup.call('session.create', { cwd: temp })).result);
        setup.stream.destroy();
        let args = ['--home', home], input = '';
        if (shared) {
          const enabled = await run(['--home', native, 'enable'], '', helper);
          assert.equal(enabled.code, 0, enabled.err);
          const { addresses } = JSON.parse(enabled.out);
          const issued = await run(['--home', native, 'pair-code'], '', helper);
          assert.equal(issued.code, 0, issued.err);
          args = ['--home', a, 'share', 'connect', addresses[0], '--pair', '--'];
          input = JSON.parse(issued.out).code + '\n';
        }
        const directPipe = !shared && windows ? { DIMCODE_TERMINAL_PROXY: endpoint } : {};
        const result = await run([...args, 'daemon', 'stop'], input, cli, directPipe);
        assert.equal(result.code === 0, !fail, result.err);
        if (fail) assert.match(result.err, /shutdown_failed/);
        else assert.match(result.out, /Daemon stopped/);
        results.push(result);
        const [code] = await ended;
        assert.equal(code === 0, !fail);
      }
      const [direct, shared] = results;
      assert.equal(shared.code, direct.code);
      assert.equal(shared.out, direct.out);
      assert.equal(shared.err.replace('Pairing code: ', ''), direct.err);
    });
  }
});

test('paired LAN and tailnet routes reconnect to the same native server', {
  skip: !process.env.DIM_TEST_TAILNET, timeout: 120_000,
}, async t => {
  const {temp, a, b, env, start, run} = await environment(t);
  const busy = createServer();
  busy.listen(0, '127.0.0.1');
  await once(busy, 'listening');
  t.after(() => busy.close());
  env.DIMCODE_SHARING_LISTEN = '127.0.0.1:' + busy.address().port;
  async function share(home, ...args) {
    const result = await run(['--home', home, 'share', ...args]);
    assert.equal(result.code, 0, result.err);
    return JSON.parse(result.out);
  }
  await share(a, 'tailscale', 'backend', 'alpha');
  await share(b, 'tailscale', 'backend', 'bravo');
  await share(b, 'tailscale', 'allow', 'alpha-dial-1');
  const target = path.join(b, 'rust', 'daemon.sock');
  const supervisorHelper = path.join(temp, 'supervisor-helper');
  await writeFile(supervisorHelper, '#!/bin/sh\necho $$ > "$2/sharing-supervisor.pid"\nexec "$DIM_TEST_SHARING_HELPER" "$@"\n', {mode: 0o700});
  env.DIM_TEST_SHARING_HELPER = helper;
  const server = start(['app-server', '--sharing-helper', supervisorHelper, '--home', path.dirname(target), '--model-config', model, '--no-ws', '--unix', target]);
  server.stderr.resume();
  await once(server.stdout, 'data');
  const {name, types} = await share(b, 'enable');
  assert.equal(types.find(row => row.id === 'lan').state, 'unavailable');
  const status = types.find(row => row.id === 'tailscale');
  const {code} = await share(b, 'pair-code');
  assert.equal(status.state, 'ready', status.error);
  await new Promise(resolve => busy.close(resolve));
  const {addresses: [address]} = await share(b, 'rename', name);
  assert.ok(address);
  const ipv6 = await run(['--home', a, 'share', 'connect', 'tailscale://[fd7a:115c:a1e0::1]:7445', '--', 'mcp', 'list']);
  assert.notEqual(ipv6.code, 0);
  assert.match(ipv6.err, /enter its MagicDNS name/);
  assert.doesNotMatch(ipv6.err, /Pairing code:/);
  const candidates = await share(a, 'discover');
  const candidate = candidates.find(d => d.name === 'bravo' && !d.verified);
  assert.equal(candidate?.routes[0].type, 'tailscale');
  const entry = candidate.routes[0].endpoint;
  const remote = 'tailscale://' + entry;
  const connect = (addr, ...input) => run(['--home', a, 'share', 'connect', addr, '--', 'mcp', 'list'], ...input);
  await rejectDifferentComputer(start, a, remote, code);
  const wrongCode = (code[0] === 'A' ? 'B' : 'A') + code.slice(1);
  const denied = await connect(remote, wrongCode + '\n');
  assert.notEqual(denied.code, 0);
  assert.match(denied.err, /invalid or expired/i);
  await assert.rejects(readFile(path.join(a, 'rust', 'sharing', 'devices.json')), {code: 'ENOENT'});
  const paired = await connect(remote, code + '\n');
  assert.equal(paired.code, 0, paired.err);
  const [pin] = Object.keys(JSON.parse(await readFile(path.join(a, 'rust', 'sharing', 'devices.json'))).devices);
  const proxy = createServer(incoming => {
    const outgoing = createConnection({port: Number(address.split(':').at(-1)), host: '127.0.0.1'});
    incoming.on('error', () => outgoing.destroy());
    outgoing.on('error', () => incoming.destroy());
    incoming.pipe(outgoing).pipe(incoming);
  });
  proxy.listen(0, '127.0.0.1');
  await once(proxy, 'listening');
  t.after(() => proxy.close());
  const lan = '127.0.0.1:' + proxy.address().port;
  async function tunnel(addr, kind, use) {
    const child = start(['--home', path.join(a, 'rust'), 'tunnel', addr], helper);
    const exited = once(child, 'close');
    let diagnostics = '';
    child.stderr.on('data', chunk => { diagnostics += chunk; });
    child.stdin.write(JSON.stringify({identity: pin, remember: true}) + '\n');
    const {value, done} = await createInterface({input: child.stdout})[Symbol.asyncIterator]().next();
    assert.equal(done, false, diagnostics);
    const ready = JSON.parse(value);
    assert.equal(ready.identity, pin);
    assert.equal(ready.link, kind);
    const client = await rpc(ready.endpoint);
    try {
      return await use(client);
    } finally {
      client.stream.destroy();
      child.stdin.end();
      await exited;
    }
  }
  const sessionId = await tunnel(lan, 'lan', async client =>
    (await client.call('session.create', {cwd: temp})).result.sessionId);
  const list = await run(['--home', path.join(a, 'rust'), 'known'], '', helper);
  assert.deepEqual(JSON.parse(list.out), [{name, label: name, identity: pin, verified: true, routes: [
    {type: 'lan', endpoint: lan}, {type: 'tailscale', endpoint: entry},
  ]}]);
  await tunnel(remote, 'tailscale', client => client.call('session.attach', {sessionId}));
  await share(b, 'tailscale', 'allow', 'unlisted-client');
  await tunnel(name, 'lan', async client =>
    assert.equal((await client.call('session.attach', {sessionId})).result.sessionId, sessionId));
  await share(b, 'tailscale', 'allow', 'tag:dim-client');
  await new Promise(resolve => proxy.close(resolve));
  for (let i = 0; i < 2; i++) {
    await tunnel(name, 'tailscale', async client => {
      assert.equal((await client.call('session.attach', {sessionId})).result.sessionId, sessionId);
      const session = (await client.call('session.active', {})).result.find(s => s.sessionId === sessionId);
      assert.equal(await realpath(session.cwd), await realpath(temp));
    });
    const record = JSON.parse(await readFile(path.join(a,'rust','sharing','devices.json'))).devices[pin];
    assert.equal(record.preferred,'tailscale');
    assert.ok(record.certificate);
  }
  const supervisor = Number(await readFile(path.join(b, 'rust', 'sharing-supervisor.pid'), 'utf8'));
  const settings = path.join(b, 'rust', 'sharing', 'sharing.json');
  const before = await readFile(settings, 'utf8');
  process.kill(supervisor, 'SIGSTOP');
  const reset = share(b, 'reset');
  try {
    for (let i = 0; i < 100 && await readFile(settings, 'utf8') === before; i++) await delay(30);
    assert.notEqual(await readFile(settings, 'utf8'), before);
    const stale = await connect(remote);
    assert.notEqual(stale.code, 0);
    assert.match(stale.err, /revoked/);
  } finally {
    process.kill(supervisor, 'SIGCONT');
    await reset;
  }
  const fresh = await share(b, 'pair-code');
  const repaired = await run(['--home', a, 'share', 'connect', lan, '--pair', '--', 'mcp', 'list'], fresh.code + '\n');
  assert.equal(repaired.code, 0, repaired.err);
  const store = JSON.parse(await readFile(path.join(a, 'rust', 'sharing', 'devices.json')));
  assert.deepEqual(Object.keys(store.devices), [pin]);
  assert.equal(store.devices[pin].preferred, 'tailscale');
  await tunnel(name, 'tailscale', async client =>
    assert.equal((await client.call('session.attach', {sessionId})).result.sessionId, sessionId));
});
