// Checks that the stand-in (client/ci/standin/server.mjs) answers like the real AgentHub: runs one scenario against
// both and compares the shape of every answer (keys and value types), the order of live-answer events, resuming a
// stream with Last-Event-ID, and the /device/ws frames between two devices. Run it privately, next to a real server
// started with its scripted mock runner; the stand-in is started here on a free port.
//
//   REAL_URL=http://127.0.0.1:PORT REAL_USERNAME=… REAL_PASSWORD=… node client/ci/compare-standin.mjs
//
// Exit code 1 when a key the real server sends is missing in the stand-in, or a value has another type.
import { spawn } from 'node:child_process';
import net from 'node:net';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const STANDIN_USER = { username: 'person', password: 'standin-password' };

const real = { name: 'real', url: required('REAL_URL'), username: required('REAL_USERNAME'), password: required('REAL_PASSWORD') };
const problems = [];
const notes = [];

function required(key) {
  const value = process.env[key];
  if (!value) { console.error(`compare-standin: set ${key}`); process.exit(2); }
  return value;
}

const freePort = () => new Promise((resolve, reject) => {
  const s = net.createServer();
  s.once('error', reject);
  s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => resolve(port)); });
});

async function startStandin() {
  const port = await freePort();
  const child = spawn(process.execPath, [path.join(here, 'standin/server.mjs')], {
    env: { ...process.env, STANDIN_PORT: String(port), STANDIN_LONG_TURNS: '3' }, stdio: ['ignore', 'pipe', 'inherit'],
  });
  await new Promise((resolve, reject) => {
    child.stdout.on('data', (d) => { if (String(d).includes('[standin]')) resolve(); });
    child.once('exit', (code) => reject(new Error(`stand-in exited with ${code}`)));
  });
  return { child, server: { name: 'standin', url: `http://127.0.0.1:${port}`, ...STANDIN_USER } };
}

// ---------------------------------------------------------------- shapes

function typeOf(value) {
  if (value === null) return 'null';
  if (Array.isArray(value)) return 'array';
  return typeof value;
}

/** Records differences between what the real server and the stand-in sent at `where`. */
function compare(where, realValue, standinValue) {
  const a = typeOf(realValue), b = typeOf(standinValue);
  if (a === 'null' || b === 'null') {
    if (a !== b) notes.push(`${where}: real ${a}, stand-in ${b}`);
    return;
  }
  if (a !== b) return problems.push(`${where}: real sends ${a}, stand-in ${b}`);
  if (a === 'array') {
    if (realValue.length && standinValue.length) compare(`${where}[0]`, realValue[0], standinValue[0]);
    return;
  }
  if (a !== 'object') return;
  for (const key of Object.keys(realValue)) {
    if (!(key in standinValue)) problems.push(`${where}.${key}: missing in the stand-in`);
    else compare(`${where}.${key}`, realValue[key], standinValue[key]);
  }
  for (const key of Object.keys(standinValue)) if (!(key in realValue)) notes.push(`${where}.${key}: only in the stand-in`);
}

// ---------------------------------------------------------------- HTTP

function client(server) {
  let cookie = '';
  async function call(method, url, body, headers = {}) {
    const isJson = body !== undefined && !(body instanceof Uint8Array);
    const r = await fetch(server.url + url, {
      method, headers: { cookie, ...(isJson ? { 'content-type': 'application/json' } : {}), ...headers },
      body: isJson ? JSON.stringify(body) : body,
    });
    const setCookie = r.headers.get('set-cookie');
    if (setCookie) cookie = setCookie.split(';')[0];
    const text = await r.text();
    let data = text;
    try { data = JSON.parse(text); } catch { /* not JSON */ }
    return { status: r.status, data, setCookie };
  }
  return { call, get cookie() { return cookie; }, server };
}

async function readEvents(c, turnId, { lastEventId, stopAfter } = {}) {
  const controller = new AbortController();
  const r = await fetch(`${c.server.url}/api/turns/${turnId}/stream`, {
    headers: { cookie: c.cookie, ...(lastEventId ? { 'last-event-id': lastEventId } : {}) }, signal: controller.signal,
  });
  const events = [];
  const decoder = new TextDecoder();
  let buffer = '';
  try {
    for await (const chunk of r.body) {
      buffer += decoder.decode(chunk, { stream: true });
      let end;
      while ((end = buffer.indexOf('\n\n')) >= 0) {
        const block = buffer.slice(0, end);
        buffer = buffer.slice(end + 2);
        const id = block.match(/^id: (.*)$/m)?.[1] ?? null;
        const data = block.match(/^data: (.*)$/m)?.[1];
        if (data) events.push({ id, event: JSON.parse(data) });
        if (stopAfter && events.length >= stopAfter) { controller.abort(); return events; }
      }
    }
  } catch (e) {
    if (e.name !== 'AbortError') throw e;
  }
  return events;
}

const kinds = (events) => events.map((e) => e.event.type).filter((t, i, all) => t !== 'delta' || all[i - 1] !== 'delta').join(' → ');

// ---------------------------------------------------------------- /device/ws

function openSocket(c) {
  const ws = new WebSocket(c.server.url.replace(/^http/, 'ws') + '/device/ws', { headers: { cookie: c.cookie } });
  ws.binaryType = 'arraybuffer';
  const frames = [];
  const waiting = [];
  ws.addEventListener('message', (m) => {
    const frame = typeof m.data === 'string' ? JSON.parse(m.data) : { binary: new Uint8Array(m.data) };
    const i = waiting.findIndex((w) => w.test(frame));
    if (i >= 0) waiting.splice(i, 1)[0].resolve(frame);
    else frames.push(frame);
  });
  const next = (test, ms = 5000) => {
    const i = frames.findIndex(test);
    if (i >= 0) return Promise.resolve(frames.splice(i, 1)[0]);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`${c.server.name}: no frame in ${ms} ms`)), ms);
      waiting.push({ test, resolve: (f) => { clearTimeout(timer); resolve(f); } });
    });
  };
  const opened = new Promise((resolve, reject) => { ws.addEventListener('open', resolve); ws.addEventListener('error', reject); });
  return { ws, next, opened, send: (f) => ws.send(typeof f === 'string' || f instanceof Uint8Array ? f : JSON.stringify(f)) };
}

const t = (type) => (f) => f.t === type;

async function deviceScenario(c) {
  const out = {};
  const viewer = openSocket(c), device = openSocket(c);
  await Promise.all([viewer.opened, device.opened]);
  const suffix = Math.random().toString(36).slice(2, 10);
  viewer.send({ t: 'hello', device: `compare-viewer-${suffix}`, name: 'Compare viewer', platform: 'mac', version: '1', caps: ['screen', 'input'], allowControl: false, allowAgents: false });
  out.welcome = await viewer.next(t('welcome'));
  device.send({ t: 'hello', device: `compare-device-${suffix}`, name: 'Compare device', platform: 'android', version: '1', caps: ['screen', 'input', 'elements'], allowControl: true, allowAgents: true });
  await device.next(t('welcome'));
  out.devices = await viewer.next((f) => f.t === 'devices' && f.devices.some((d) => d.id === `compare-device-${suffix}`));
  viewer.send({ t: 'open', req: 7, device: `compare-device-${suffix}`, control: true });
  out.request = await device.next(t('session.request'));
  device.send({ t: 'session.accept', session: out.request.session, screen: { width: 640, height: 480 } });
  out.opened = await viewer.next(t('session.opened'));
  const picture = new Uint8Array(12 + 12 + 3);
  const view = new DataView(picture.buffer);
  view.setUint8(0, 1);
  view.setUint32(4, out.request.session, true);
  view.setUint32(8, 1, true);
  view.setUint16(16, 1, true); view.setUint16(18, 1, true); view.setUint32(20, 3, true);
  device.send(picture);
  const received = await viewer.next((f) => f.binary);
  out.pictureBytes = received.binary.length;
  viewer.send({ t: 'ack', session: out.request.session, seq: 1 });
  out.ack = await device.next(t('ack'));
  viewer.send({ t: 'input', session: out.request.session, events: [{ k: 'move', x: 1, y: 2 }] });
  out.input = await device.next(t('input'));
  viewer.send({ t: 'session.close', session: out.request.session });
  out.closed = await device.next(t('session.closed'));
  viewer.ws.close();
  device.ws.close();
  return out;
}

// ---------------------------------------------------------------- the scenario

async function scenario(server) {
  const c = client(server);
  const out = {};
  out.wrongLogin = await c.call('POST', '/api/auth/login', { username: server.username, password: 'not-the-password' });
  out.login = await c.call('POST', '/api/auth/login', { username: server.username, password: server.password });
  out.cookieName = out.login.setCookie?.split('=')[0];
  out.cookieAttributes = out.login.setCookie?.split(';').slice(1).map((s) => s.trim().split('=')[0]).sort().join(';');
  out.me = await c.call('GET', '/api/me');
  out.meta = await c.call('GET', '/api/meta');
  out.accounts = await c.call('GET', '/api/accounts');
  const accountId = out.accounts.data[0]?.id;
  out.newProject = await c.call('POST', '/api/projects', { name: 'Compare' });
  out.projects = await c.call('GET', '/api/projects');
  const projectId = out.newProject.data.id;
  out.newConversation = await c.call('POST', `/api/projects/${projectId}/conversations`, {});
  const conversationId = out.newConversation.data.id;
  out.conversations = await c.call('GET', `/api/projects/${projectId}/conversations`);

  out.send = await c.call('POST', `/api/conversations/${conversationId}/turns`, { prompt: 'compare chunks=12 delay=40', accounts: [accountId] });
  const turnId = out.send.data.id;
  const firstPart = await readEvents(c, turnId, { stopAfter: 3 });
  const resumed = await readEvents(c, turnId, { lastEventId: firstPart.at(-1).id });
  out.streamFirst = firstPart;
  out.streamResumed = resumed;
  out.resumeLostOrRepeated = (() => {
    const text = [...firstPart, ...resumed].filter((e) => e.event.type === 'delta').map((e) => e.event.text).join('');
    return text.trim() === Array.from({ length: 12 }, (_, i) => `w${String(i + 1).padStart(3, '0')}`).join(' ') ? 'no' : `yes: ${text}`;
  })();
  out.streamAfterDone = await readEvents(c, turnId);

  out.conversation = await c.call('GET', `/api/conversations/${conversationId}`);
  out.earlier = await c.call('GET', `/api/conversations/${conversationId}/turns?before=${turnId}`);
  out.turn = await c.call('GET', `/api/turns/${turnId}`);
  out.part = await c.call('GET', `/api/turns/${turnId}/parts/answer`);
  out.search = await c.call('GET', '/api/search?q=compare');
  out.notifications = await c.call('GET', '/api/notifications?status=all');
  out.readAll = await c.call('POST', '/api/notifications/read-all');

  const running = await c.call('POST', `/api/conversations/${conversationId}/turns`, { prompt: 'long chunks=200 delay=50', accounts: [accountId] });
  await new Promise((r) => setTimeout(r, 300));
  out.cancel = await c.call('POST', `/api/turns/${running.data.id}/cancel`);
  await new Promise((r) => setTimeout(r, 500));
  out.cancelledTurn = await c.call('GET', `/api/turns/${running.data.id}`);

  out.upload = await c.call('POST', `/api/conversations/${conversationId}/attachments`, new TextEncoder().encode('hello'), {
    'content-type': 'application/octet-stream', 'x-file-name': 'hello.txt',
  });
  out.uploadStart = await c.call('POST', `/api/conversations/${conversationId}/attachments/uploads`, { name: 'big.txt', size: 5 });
  out.uploadState = await c.call('GET', `/api/attachment-uploads/${out.uploadStart.data.id}`);
  out.uploadChunk = await c.call('PUT', `/api/attachment-uploads/${out.uploadStart.data.id}?offset=0`, new TextEncoder().encode('12345'), { 'content-type': 'application/octet-stream' });
  out.uploadDone = await c.call('POST', `/api/attachment-uploads/${out.uploadStart.data.id}/complete`);
  out.download = await c.call('GET', out.upload.data.url);

  out.device = await deviceScenario(c);
  out.logout = await c.call('POST', '/api/auth/logout');
  out.afterLogout = await c.call('GET', '/api/me');
  return out;
}

function report(r, s) {
  for (const key of Object.keys(r)) {
    const a = r[key], b = s[key];
    if (a && typeof a === 'object' && 'status' in a && 'data' in a) {
      if (a.status !== b.status) problems.push(`${key}: status ${a.status} on the real server, ${b.status} on the stand-in`);
      compare(key, a.data, b.data);
    } else if (key.startsWith('stream')) {
      if (kinds(a) !== kinds(b)) problems.push(`${key}: events real [${kinds(a)}], stand-in [${kinds(b)}]`);
      const byType = (events) => Object.fromEntries(events.map((e) => [e.event.type, e.event]));
      compare(key, byType(a), byType(b));
      const ids = (events) => events.map((e) => (e.id === null ? 'none' : 'id')).join(',');
      if (ids(a) !== ids(b)) notes.push(`${key}: event ids real [${ids(a)}], stand-in [${ids(b)}]`);
    } else if (key === 'device') {
      compare(key, a, b);
    } else if (a !== b) {
      problems.push(`${key}: real ${JSON.stringify(a)}, stand-in ${JSON.stringify(b)}`);
    }
  }
}

const { child, server: standin } = await startStandin();
try {
  const [r, s] = [await scenario(real), await scenario(standin)];
  report(r, s);
} finally {
  child.kill();
}
for (const n of notes) console.log(`note: ${n}`);
for (const p of problems) console.log(`DIFFERENT: ${p}`);
console.log(problems.length ? `compare-standin: ${problems.length} difference(s)` : 'compare-standin: the stand-in answers like the real server');
process.exit(problems.length ? 1 : 0);
