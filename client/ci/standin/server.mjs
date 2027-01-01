// A scripted stand-in for AgentHub, for the native clients' tests on machines that must not see the real server. It
// answers the routes the apps use, streams live answers over SSE (with Last-Event-ID resume), and speaks the
// /device/ws frames of docs/DEVICES.md. Node built-ins only. client/ci/compare-standin.mjs checks it against the
// real server.
//
//   node client/ci/standin/server.mjs
//
// Environment: STANDIN_PORT (8787), STANDIN_HOST (127.0.0.1), STANDIN_USERNAME (person), STANDIN_PASSWORD
// (standin-password), STANDIN_LONG_TURNS (300, turns of the "Long conversation"), STANDIN_APP_KEY (none: when set,
// the stand-in plays Cloudflare's browser check, see appKeyMissing).
//
// Prompts may carry directives: `chunks=N delay=MS` streams N numbered words ("w001 w002 …") one every MS ms;
// `question` ends the answer with a question card and sends a notification; `fail` ends it with an error.
// Test control, from this computer only: GET /standin/state; POST /standin/open {device, control},
// /standin/input {session, events}, /standin/close {session}, /standin/call {device, op, args},
// /standin/notify {title, body, kind (question or house, as the real server's notifyUser), conversationId},
// /standin/status-frames {on} (off: like servers before `notification.status`, devices learn of read, dismissed and
// answered notifications only when they catch up).
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createDeviceHub, DESKTOP } from './devicehub.mjs';
import {
  ACCOUNT_ID, account, addAttachment, addConversation, addNotification, addProject, conversationListItem, createStore,
  finishResponse, meta, newTurn, now, projectView, questionBlock, questionOf, sampleAnswer, turnsOf, uid, unread, words,
} from './store.mjs';
import { refuseUpgrade, upgrade } from './websocket.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const PORT = Number(process.env.STANDIN_PORT || 8787);
const HOST = process.env.STANDIN_HOST || '127.0.0.1';
const COOKIE = 'ah_session';
const SESSION_MAX_AGE_S = 1_209_600;
const TURN_PAGE = 30;
const UPLOAD_CHUNK_BYTES = 4 * 1024 ** 2;

const tiles = [0, 1].map((i) => fs.readFileSync(path.join(here, `tile-${i}.jpg`)));
const store = createStore({
  username: process.env.STANDIN_USERNAME || 'person',
  password: process.env.STANDIN_PASSWORD || 'standin-password',
  longTurns: Number(process.env.STANDIN_LONG_TURNS || 300),
  tile: tiles[0],
});
const hub = createDeviceHub({ tiles });
const live = new Map(); // turn id -> { epoch, events: [[id, event]], listeners, timers }
const finishedEventIds = new Map(); // turn id -> id of its last live event, sent with the snapshot of a finished turn
const uploads = new Map(); // upload id -> { conversationId, name, size, chunks }
const assists = new Map(); // assist id -> { conn, device }

class HttpError extends Error {
  constructor(status, message) { super(message); this.status = status; }
}

// ---------------------------------------------------------------- HTTP helpers

const cookieOf = (req) => (req.headers.cookie || '').split(/;\s*/).map((c) => c.split('=')).find(([k]) => k === COOKIE)?.[1];
const signedIn = (req) => store.sessions.has(cookieOf(req));
// Cloudflare's browser check stops apps with a 403 and `cf-mitigated: challenge`; a rule on the server's zone lets a
// request through when it carries the app key. Checked before anything else, for HTTP and the WebSocket upgrade.
const APP_KEY = process.env.STANDIN_APP_KEY || '';
const APP_KEY_HEADER = 'x-agenthub-app-key';
const CHALLENGE_PAGE = '<!DOCTYPE html><html><head><title>Just a moment...</title></head><body>Checking your browser</body></html>';
const appKeyMissing = (req) => APP_KEY !== '' && req.headers[APP_KEY_HEADER] !== APP_KEY;
const challengeHead = (length) => ({ 'Content-Type': 'text/html; charset=utf-8', 'cf-mitigated': 'challenge', 'Content-Length': length });

const isLoopback = (req) => ['127.0.0.1', '::1', '::ffff:127.0.0.1'].includes(req.socket.remoteAddress);

function json(res, status, body, headers = {}) {
  const text = JSON.stringify(body);
  res.writeHead(status, { 'Content-Type': 'application/json; charset=utf-8', 'Content-Length': Buffer.byteLength(text), ...headers });
  res.end(text);
}

async function readBody(req, limit = 64 * 1024 ** 2) {
  const chunks = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size > limit) throw new HttpError(413, 'Too large');
    chunks.push(chunk);
  }
  return Buffer.concat(chunks);
}

async function readJson(req) {
  const body = await readBody(req, 1024 ** 2);
  if (!body.length) return {};
  try { return JSON.parse(body.toString('utf8')); } catch { throw new HttpError(400, 'Invalid JSON'); }
}

const own = (map, id, what) => {
  const row = map.get(id);
  if (!row) throw new HttpError(404, `${what} not found`);
  return row;
};

function turnPage(conversationId, before, limit) {
  const all = turnsOf(store, conversationId);
  let end = all.length;
  if (before) {
    end = all.findIndex((t) => t.id === before);
    if (end < 0) throw new HttpError(400, 'That turn is not in this conversation');
  }
  const start = Math.max(0, end - limit);
  // Only pages of a conversation say whether a turn is still running; single turns do not (as on the real server).
  return { turns: all.slice(start, end).map((t) => ({ ...t, live: live.has(t.id) })), hasMore: start > 0 };
}

const pageLimit = (v) => Math.min(Math.max(Number(v) || TURN_PAGE, 1), 200);

// ---------------------------------------------------------------- live answers

function startAnswer(turn) {
  const response = turn.responses[0];
  const run = { epoch: `${now().toString(36)}-1`, events: [], listeners: new Set(), timers: new Set(), started: now() };
  live.set(turn.id, run);
  const directive = (key, fallback) => Number((turn.prompt.match(new RegExp(`${key}=(\\d+)`)) || [])[1] ?? fallback);
  const asksQuestion = /\bquestion\b/.test(turn.prompt);
  const fails = /\bfail\b/.test(turn.prompt);
  const numbered = /chunks=\d+/.test(turn.prompt);
  const text = numbered ? words(directive('chunks', 6)).join(' ') : sampleAnswer(turn.prompt, store) + (asksQuestion ? `\n\n${questionBlock()}` : '');
  const pieces = numbered ? text.split(/(?= )/) : text.match(/\S+\s*/g);
  const delay = directive('delay', numbered ? 40 : 25);
  pieces.forEach((piece, i) => later(run, delay * (i + 1), () => {
    response.parts[0].text += piece;
    response.final = response.parts[0].text;
    emit(turn, { type: 'delta', id: 'answer', text: piece, responseId: response.id });
  }));
  later(run, delay * (pieces.length + 1), () => finishAnswer(turn, fails ? 'error' : 'done', asksQuestion ? questionOf() : null));
}

function later(run, ms, fn) {
  const timer = setTimeout(() => { run.timers.delete(timer); fn(); }, ms);
  run.timers.add(timer);
}

function emit(turn, event) {
  const run = live.get(turn.id);
  if (!run) return;
  const id = `${run.epoch}.${run.events.length + 1}`;
  run.events.push([id, event]);
  for (const listener of run.listeners) listener(event, id);
}

function finishAnswer(turn, status, question) {
  const run = live.get(turn.id);
  if (!run) return;
  for (const timer of run.timers) clearTimeout(timer);
  const response = turn.responses[0];
  const error = status === 'error' ? 'The stand-in was asked to fail' : status === 'cancelled' ? 'Cancelled' : null;
  finishResponse(response, response.parts[0].text, { durationMs: now() - run.started, question, status, error });
  turn.status = status;
  emit(turn, { type: 'status', status, final: response.final, meta: response.meta, finishedAt: response.finishedAt, responseId: response.id, ...(error ? { error } : {}) });
  emit(turn, { type: 'turn_done', status, files: [] });
  finishedEventIds.set(turn.id, run.events.at(-1)[0]);
  live.delete(turn.id);
  if (question) hub.notify(addNotification(store, turn, question));
}

function streamTurn(req, res, turn) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache', Connection: 'keep-alive', 'X-Accel-Buffering': 'no' });
  const send = (event, id) => res.write(`${id != null ? `id: ${id}\n` : ''}data: ${JSON.stringify(event)}\n\n`);
  const snapshot = () => ({ type: 'snapshot', turn });
  const finish = () => { send(snapshot()); res.end(); };
  const run = live.get(turn.id);
  if (!run) { send(snapshot(), finishedEventIds.get(turn.id)); send({ type: 'turn_done', status: turn.status }); return res.end(); }

  const url = new URL(req.url, 'http://standin');
  const lastId = String(req.headers['last-event-id'] ?? url.searchParams.get('lastEventId') ?? '').trim();
  const [epoch, n] = lastId.split('.');
  if (epoch === run.epoch && Number(n) <= run.events.length) {
    for (const [id, event] of run.events.slice(Number(n))) send(event, id);
  } else {
    send(snapshot(), run.events.at(-1)?.[0] ?? `${run.epoch}.0`);
  }
  const listener = (event, id) => {
    send(event, id);
    if (event.type === 'turn_done') { run.listeners.delete(listener); finish(); }
  };
  run.listeners.add(listener);
  const keepAlive = setInterval(() => res.write(': ping\n\n'), 15_000);
  req.on('close', () => { clearInterval(keepAlive); run.listeners.delete(listener); });
}

// ---------------------------------------------------------------- the live assistant (scripted)

async function onAssist(conn, f) {
  if (f.t === 'assist.start') {
    const target = String(f.device || '');
    if (target !== DESKTOP.id && !hub.isConnected(target)) {
      return hub.send(conn, { t: 'assist.event', req: f.req, assist: null, event: { type: 'stopped', reason: 'That device is not connected' } });
    }
    const id = uid();
    assists.set(id, { conn, device: target });
    hub.send(conn, { t: 'assist.event', req: f.req, assist: id, event: { type: 'started', account: f.account || ACCOUNT_ID, model: f.model || 'standin-model' } });
    return assistWork(id, f.text);
  }
  const assist = assists.get(f.assist);
  if (!assist || assist.conn !== conn) return;
  if (f.t === 'assist.say') return assistWork(f.assist, f.text);
  if (f.t === 'assist.stop') {
    assists.delete(f.assist);
    hub.send(conn, { t: 'assist.event', assist: f.assist, event: { type: 'stopped', reason: 'Stopped' } });
  }
}

async function assistWork(id, text) {
  const tell = (event) => { const a = assists.get(id); if (a) hub.send(a.conn, { t: 'assist.event', assist: id, event }); };
  const assist = assists.get(id);
  tell({ type: 'delta', text: `You asked: ${String(text || '').slice(0, 200)}. Looking at the screen. ` });
  tell({ type: 'action', tool: 'look', input: {} });
  let seen = 'the stand-in desktop';
  if (assist.device !== DESKTOP.id) {
    try {
      const { result } = await hub.callDevice(assist.device, 'look', { edge: 1280 }, 15_000);
      seen = `${(result.elements || []).length} elements`;
    } catch (e) {
      return tell({ type: 'idle', error: e.message });
    }
  }
  tell({ type: 'delta', text: `I can see ${seen}.` });
  tell({ type: 'idle' });
}

// ---------------------------------------------------------------- routes

const routes = [];
const route = (method, pattern, handler, { open = false } = {}) => routes.push({ method, pattern, handler, open });

route('GET', /^\/api\/health$/, () => ({ ok: true, time: now() }), { open: true });
route('GET', /^\/api\/meta$/, ({ req }) => meta(store, signedIn(req)), { open: true });
route('POST', /^\/api\/auth\/login$/, async ({ req, res }) => {
  const { username, password } = await readJson(req);
  if (String(username || '').trim().toLowerCase() !== store.user.username || password !== store.password) {
    return json(res, 401, { error: 'Wrong username or password' });
  }
  const session = uid();
  store.sessions.add(session);
  store.user.lastLoginAt = now();
  json(res, 200, store.user, { 'Set-Cookie': `${COOKIE}=${session}; HttpOnly; SameSite=Lax; Path=/; Max-Age=${SESSION_MAX_AGE_S}` });
}, { open: true });
route('POST', /^\/api\/auth\/logout$/, ({ req, res }) => {
  store.sessions.delete(cookieOf(req));
  json(res, 200, { ok: true }, { 'Set-Cookie': `${COOKIE}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0` });
}, { open: true });
route('GET', /^\/api\/me$/, () => store.user);
route('GET', /^\/api\/accounts$/, () => [account()]);

route('GET', /^\/api\/projects$/, () => [...store.projects.values()].sort((a, b) => b.updated_at - a.updated_at).map((p) => projectView(store, p)));
route('POST', /^\/api\/projects$/, async ({ req, res }) => {
  const { name } = await readJson(req);
  if (!String(name || '').trim()) throw new HttpError(400, 'Name is required');
  json(res, 201, projectView(store, addProject(store, String(name).trim())));
});
route('GET', /^\/api\/projects\/([^/]+)$/, ({ m }) => projectView(store, own(store.projects, m[1], 'Project')));
route('GET', /^\/api\/projects\/([^/]+)\/conversations$/, ({ m }) => {
  own(store.projects, m[1], 'Project');
  return [...store.conversations.values()].filter((c) => c.project_id === m[1]).sort((a, b) => b.updated_at - a.updated_at).map((c) => conversationListItem(store, c));
});
route('POST', /^\/api\/projects\/([^/]+)\/conversations$/, async ({ req, res, m }) => {
  own(store.projects, m[1], 'Project');
  const { title } = await readJson(req);
  json(res, 201, addConversation(store, m[1], title || 'New conversation'));
});
route('GET', /^\/api\/conversations\/([^/]+)$/, ({ m, url }) => {
  const c = own(store.conversations, m[1], 'Conversation');
  return { ...c, coldError: null, ...turnPage(c.id, null, pageLimit(url.searchParams.get('limit'))), turnCount: turnsOf(store, c.id).length };
});
route('GET', /^\/api\/conversations\/([^/]+)\/turns$/, ({ m, url }) => {
  const c = own(store.conversations, m[1], 'Conversation');
  return { ...turnPage(c.id, url.searchParams.get('before'), pageLimit(url.searchParams.get('limit'))), coldError: null };
});
route('POST', /^\/api\/conversations\/([^/]+)\/turns$/, async ({ req, res, m }) => {
  const c = own(store.conversations, m[1], 'Conversation');
  const { prompt = '', attachmentIds = [] } = await readJson(req);
  if (typeof prompt !== 'string' || (!prompt.trim() && !attachmentIds.length)) throw new HttpError(400, 'A message or file is required');
  const turn = newTurn(store, c.id, prompt.trim() || 'Please review the attached files.', { attachmentIds });
  // As the real server (orchestrator.js resolveConversation): a reply answers the conversation's pending questions.
  setStatus('answered', (n) => n.conversationId === c.id && (n.status === 'unread' || n.status === 'read'));
  startAnswer(turn);
  json(res, 201, { ...turn, queued: false });
});
route('GET', /^\/api\/turns\/([^/]+)$/, ({ m }) => own(store.turns, m[1], 'Turn'));
route('GET', /^\/api\/turns\/([^/]+)\/parts\/([^/]+)$/, ({ m }) => {
  const part = own(store.turns, m[1], 'Turn').responses.flatMap((r) => r.parts).find((p) => p.id === m[2]);
  if (!part) throw new HttpError(404, 'Part not found');
  return part;
});
route('GET', /^\/api\/turns\/([^/]+)\/stream$/, ({ req, res, m }) => streamTurn(req, res, own(store.turns, m[1], 'Turn')));
route('POST', /^\/api\/turns\/([^/]+)\/cancel$/, ({ m }) => {
  const turn = own(store.turns, m[1], 'Turn');
  const running = live.has(turn.id);
  if (running) finishAnswer(turn, 'cancelled', null);
  return { ok: running };
});

route('POST', /^\/api\/conversations\/([^/]+)\/attachments$/, async ({ req, res, m }) => {
  own(store.conversations, m[1], 'Conversation');
  if (!String(req.headers['content-type'] || '').startsWith('application/octet-stream')) throw new HttpError(415, 'Send the file as application/octet-stream');
  const name = decodeURIComponent(String(req.headers['x-file-name'] || 'file'));
  json(res, 201, addAttachment(store, { conversationId: m[1], name, bytes: await readBody(req), type: typeOf(name) }));
});
route('POST', /^\/api\/conversations\/([^/]+)\/attachments\/uploads$/, async ({ req, res, m }) => {
  own(store.conversations, m[1], 'Conversation');
  const { name, size } = await readJson(req);
  const id = uid();
  uploads.set(id, { id, conversationId: m[1], name: String(name || 'file'), size: Number(size) || 0, chunks: [] });
  json(res, 201, { id, offset: 0, chunkBytes: UPLOAD_CHUNK_BYTES });
});
const uploadedBytes = (u) => u.chunks.reduce((sum, c) => sum + c.length, 0);
route('GET', /^\/api\/attachment-uploads\/([^/]+)$/, ({ m }) => { const u = own(uploads, m[1], 'Upload'); return { id: u.id, offset: uploadedBytes(u), size: u.size }; });
route('PUT', /^\/api\/attachment-uploads\/([^/]+)$/, async ({ req, m, url }) => {
  const u = own(uploads, m[1], 'Upload');
  if (Number(url.searchParams.get('offset')) !== uploadedBytes(u)) throw new HttpError(409, 'Wrong offset');
  u.chunks.push(await readBody(req));
  return { offset: uploadedBytes(u) };
});
route('POST', /^\/api\/attachment-uploads\/([^/]+)\/complete$/, ({ res, m }) => {
  const u = own(uploads, m[1], 'Upload');
  uploads.delete(u.id);
  json(res, 201, addAttachment(store, { conversationId: u.conversationId, name: u.name, bytes: Buffer.concat(u.chunks), type: typeOf(u.name) }));
});
route('GET', /^\/api\/attachments\/([^/]+)\/(download|preview)$/, ({ res, m }) => {
  const a = own(store.attachments, m[1], 'File');
  res.writeHead(200, { 'Content-Type': a.type, 'Content-Length': a.bytes.length, 'Cache-Control': 'private, max-age=3600' });
  res.end(a.bytes);
});

route('GET', /^\/api\/notifications$/, ({ url }) => {
  const all = url.searchParams.get('status') === 'all';
  const limit = Math.min(Math.max(Number(url.searchParams.get('limit')) || 50, 1), 200);
  return { items: store.notifications.filter((n) => all || n.status === 'unread').slice(0, limit), unread: unread(store) };
});
route('POST', /^\/api\/notifications\/read-all$/, () => {
  setStatus('read', (n) => n.status === 'unread');
  return { ok: true };
});
route('POST', /^\/api\/notifications\/([^/]+)\/(read|dismiss)$/, ({ m }) => {
  const n = store.notifications.find((x) => x.id === m[1]);
  // As the real server: read only from unread, dismissed from anything else; either tells the person's devices.
  if (m[2] === 'read') setStatus('read', (x) => x === n && x.status === 'unread');
  else setStatus('dismissed', (x) => x === n && x.status !== 'dismissed');
  return { ok: !!n, unread: unread(store) };
});
route('GET', /^\/api\/devices$/, () => hub.devices());
route('GET', /^\/api\/search$/, ({ url }) => {
  const term = String(url.searchParams.get('q') || '').trim().toLowerCase();
  if (!term) return [];
  return [...store.conversations.values()]
    .filter((c) => c.title.toLowerCase().includes(term) || turnsOf(store, c.id).some((t) => t.prompt.toLowerCase().includes(term)))
    .sort((a, b) => b.updated_at - a.updated_at).slice(0, 30)
    .map((c) => { const p = store.projects.get(c.project_id); return { id: c.id, title: c.title, project_id: c.project_id, updated_at: c.updated_at, projectName: p.name, color: p.color }; });
});

route('GET', /^\/house\/?$/, ({ res }) => {
  res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
  res.end('<!doctype html><meta name="viewport" content="width=device-width"><title>The House</title><h1>The House (stand-in)</h1><p>Signed in.</p>'
    + '<p><a id="inside" href="/house/">The House again</a> · <a id="outside" href="https://example.invalid/elsewhere">A page elsewhere</a></p>');
});

route('GET', /^\/standin\/state$/, () => hub.state(), { open: true, local: true });
route('POST', /^\/standin\/open$/, async ({ req }) => { const { device, control } = await readJson(req); return { session: hub.viewerOpen(String(device), control) }; }, { open: true, local: true });
route('POST', /^\/standin\/input$/, async ({ req }) => { const { session, events } = await readJson(req); hub.viewerInput(Number(session), events); return { ok: true }; }, { open: true, local: true });
route('POST', /^\/standin\/close$/, async ({ req }) => { hub.viewerClose(Number((await readJson(req)).session)); return { ok: true }; }, { open: true, local: true });
route('POST', /^\/standin\/call$/, async ({ req }) => { const { device, op, args } = await readJson(req); return hub.callDevice(String(device), op, args || {}); }, { open: true, local: true });
route('POST', /^\/standin\/notify$/, async ({ req }) => {
  const { title = 'Stand-in', body = 'A notification from the stand-in', kind = 'question', conversationId = null } = await readJson(req);
  if (kind !== 'question' && kind !== 'house') throw new HttpError(400, 'kind is question or house');
  const projectId = conversationId ? own(store.conversations, conversationId, 'Conversation').project_id : null;
  // The address the real server gives it (server/src/notifications.js urlOf).
  const url = kind === 'house' ? '/house/' : conversationId ? `/p/${projectId}/c/${conversationId}` : '/';
  const n = { id: uid(), kind, title, body, options: [], projectId, conversationId, turnId: null, responseId: null, url, status: 'unread', createdAt: now() };
  store.notifications.unshift(n);
  hub.notify(n);
  return n;
}, { open: true, local: true });

// Sets `status` on the notifications `matches` selects and tells the person's devices which changed
// (server/src/notifications.js setStatus), unless the stand-in plays an older server.
let statusFrames = true;
function setStatus(status, matches) {
  const changed = store.notifications.filter(matches);
  for (const n of changed) n.status = status;
  if (statusFrames) hub.notifyStatus(changed.map((n) => ({ id: n.id, status })));
}

route('POST', /^\/standin\/status-frames$/, async ({ req }) => {
  statusFrames = (await readJson(req)).on !== false;
  return { on: statusFrames };
}, { open: true, local: true });

function typeOf(name) {
  const ext = path.extname(name).toLowerCase();
  return { '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.png': 'image/png', '.gif': 'image/gif', '.webp': 'image/webp', '.txt': 'text/plain', '.pdf': 'application/pdf' }[ext] || 'application/octet-stream';
}

// ---------------------------------------------------------------- server

async function handle(req, res) {
  const url = new URL(req.url, 'http://standin');
  for (const r of routes) {
    const m = r.method === req.method && url.pathname.match(r.pattern);
    if (!m) continue;
    if (r.local && !isLoopback(req)) return json(res, 403, { error: 'Test control is for this computer only' });
    if (!r.open && !signedIn(req)) return json(res, 401, { error: 'Login required' });
    const result = await r.handler({ req, res, m, url });
    if (result !== undefined && !res.headersSent) json(res, 200, result);
    return;
  }
  json(res, 404, { error: 'Not found' });
}

const server = http.createServer((req, res) => {
  if (appKeyMissing(req)) {
    res.writeHead(403, challengeHead(Buffer.byteLength(CHALLENGE_PAGE)));
    return res.end(CHALLENGE_PAGE);
  }
  handle(req, res).catch((e) => {
    if (res.headersSent) return res.destroy();
    json(res, e.status || 500, { error: e.message });
  });
});

// A client that resets the connection while it is refused must not take the stand-in down for the rest of a test run.
server.on('clientError', (_error, socket) => socket.destroy());

server.on('upgrade', (req, socket) => {
  socket.on('error', () => socket.destroy());
  if (appKeyMissing(req)) {
    const head = challengeHead(Buffer.byteLength(CHALLENGE_PAGE));
    const lines = Object.entries(head).map(([k, v]) => `${k}: ${v}\r\n`).join('');
    return socket.end(`HTTP/1.1 403 Forbidden\r\n${lines}Connection: close\r\n\r\n${CHALLENGE_PAGE}`);
  }
  const url = new URL(req.url, 'http://standin');
  if (url.pathname !== '/device/ws' || req.headers.upgrade?.toLowerCase() !== 'websocket') return refuseUpgrade(socket, 404, 'Not Found');
  if (!signedIn(req)) return refuseUpgrade(socket, 401, 'Unauthorized');
  const origin = req.headers.origin;
  if (origin && new URL(origin).host !== req.headers.host) return refuseUpgrade(socket, 403, 'Forbidden');
  hub.accept(upgrade(req, socket), onAssist);
});

server.listen(PORT, HOST, () => console.log(`[standin] AgentHub stand-in on http://${HOST}:${PORT} (sign in as ${store.user.username})`));
