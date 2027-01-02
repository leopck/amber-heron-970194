// /device/ws of the stand-in, as docs/DEVICES.md describes it, plus two scripted parties so one app can be tested
// alone: a "Stand-in desktop" that shows a screen of tiles and takes input, and a "Stand-in viewer" that tests drive
// over HTTP (/standin/*) to open the app's own screen, send it input and call it like an agent.
import { now } from './store.mjs';

const DEVICE_ID = /^[A-Za-z0-9_-]{8,64}$/;
const CAPS = ['screen', 'input', 'elements'];
const PICTURE = 1, ANSWER = 2, HEADER_BYTES = 12;
const TILE = 128, COLUMNS = 10, ROWS = 6; // the stand-in desktop: 1280×768 in 128-pixel tiles
const MAX_IN_FLIGHT = 2;
const FRAME_INTERVAL_MS = 150;

export const DESKTOP = {
  id: 'standin-desktop-1', name: 'Stand-in desktop', platform: 'windows', caps: [...CAPS], online: true, version: 'standin',
  allowControl: true, allowAgents: true, lastSeen: now(),
};

export function createDeviceHub({ tiles }) {
  const connections = new Map(); // device id -> connection
  const sessions = new Map();
  const calls = new Map();
  const desktopInputs = []; // what the app sent to the stand-in desktop, oldest first
  let lastNumber = 0;
  const nextNumber = () => ++lastNumber;

  const send = (conn, frame) => conn?.ws.isOpen && conn.ws.sendText(JSON.stringify(frame));

  function deviceList() {
    const real = [...connections.values()].map(({ deviceId, info }) => ({
      id: deviceId, name: info.name, platform: info.platform, caps: info.caps, online: true, version: info.version,
      allowControl: info.allowControl, allowAgents: info.allowAgents, lastSeen: now(),
    }));
    return [DESKTOP, ...real].sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
  }

  const tellDevices = () => { for (const conn of connections.values()) send(conn, { t: 'devices', devices: deviceList() }); };

  function endSession(session, reason) {
    if (!sessions.delete(session.id)) return;
    clearTimeout(session.timer);
    for (const end of [session.viewer, session.device]) if (typeof end === 'object') send(end, { t: 'session.closed', session: session.id, reason });
  }

  // ------------------------------------------------ the stand-in desktop, viewed by the app

  function openDesktop(viewer, f) {
    const session = {
      id: nextNumber(), viewer, device: 'desktop', control: !!f.control, open: true, req: f.req, seq: 0, inFlight: 0,
      sentTiles: null, highlight: null, timer: null,
    };
    sessions.set(session.id, session);
    send(viewer, { t: 'session.opened', req: f.req, session: session.id, control: session.control, screen: { width: TILE * COLUMNS, height: TILE * ROWS } });
    sendDesktopPicture(session);
  }

  // The tile under the last pointer event shows the other picture, so a test sees its input arrive.
  function desktopTiles(session) {
    return Array.from({ length: COLUMNS * ROWS }, (_, i) => {
      const checker = (Math.floor(i / COLUMNS) + i) % 2;
      return i === session.highlight ? 1 - checker : checker;
    });
  }

  function sendDesktopPicture(session) {
    if (!sessions.has(session.id) || session.inFlight >= MAX_IN_FLIGHT) return;
    const wanted = desktopTiles(session);
    const changed = wanted.map((tile, i) => (session.sentTiles?.[i] === tile ? null : i)).filter((i) => i !== null);
    if (changed.length) {
      session.sentTiles = wanted;
      session.seq += 1;
      session.inFlight += 1;
      session.viewer.ws.sendBinary(picture(session.id, session.seq, changed.map((i) => ({
        x: (i % COLUMNS) * TILE, y: Math.floor(i / COLUMNS) * TILE, w: TILE, h: TILE, jpeg: tiles[wanted[i]],
      }))));
    }
    clearTimeout(session.timer);
    session.timer = setTimeout(() => sendDesktopPicture(session), FRAME_INTERVAL_MS);
  }

  function desktopInput(session, events) {
    if (!session.control) return;
    for (const e of events) {
      desktopInputs.push(e);
      if (Number.isFinite(e.x) && Number.isFinite(e.y)) {
        session.highlight = Math.min(ROWS - 1, Math.floor(e.y / TILE)) * COLUMNS + Math.min(COLUMNS - 1, Math.floor(e.x / TILE));
      }
    }
    sendDesktopPicture(session);
  }

  // ------------------------------------------------ frames from the app

  const handlers = {
    open(conn, f) {
      if (f.device === DESKTOP.id) return openDesktop(conn, f);
      const device = connections.get(String(f.device || ''));
      if (!device) return send(conn, { t: 'session.refused', req: f.req, reason: 'Device not found' });
      if (device === conn) return send(conn, { t: 'session.refused', req: f.req, reason: 'A device cannot open itself' });
      if (!device.info.allowControl) return send(conn, { t: 'session.refused', req: f.req, reason: `Turn on "Allow control" on ${device.info.name} first` });
      const session = { id: nextNumber(), viewer: conn, device, control: !!f.control && device.info.caps.includes('input'), open: false, req: f.req };
      sessions.set(session.id, session);
      send(device, { t: 'session.request', session: session.id, from: conn.info.name, control: session.control });
    },
    'session.accept'(conn, f) {
      const session = sessions.get(Number(f.session));
      if (!session || session.device !== conn || session.open) return;
      Object.assign(session, { open: true, screen: f.screen, frames: 0, pictureBytes: 0 });
      if (typeof session.viewer === 'object') send(session.viewer, { t: 'session.opened', req: session.req, session: session.id, control: session.control, screen: f.screen });
    },
    'session.refuse'(conn, f) {
      const session = sessions.get(Number(f.session));
      if (!session || session.device !== conn) return;
      sessions.delete(session.id);
      session.refused = String(f.reason || 'Refused on the device');
      if (typeof session.viewer === 'object') send(session.viewer, { t: 'session.refused', req: session.req, reason: session.refused });
    },
    'session.screen'(conn, f) {
      const session = sessions.get(Number(f.session));
      if (session?.device === conn) session.screen = f.screen;
      if (session?.device === conn && typeof session.viewer === 'object') send(session.viewer, { t: 'session.screen', session: session.id, screen: f.screen });
    },
    'session.close'(conn, f) {
      const session = sessions.get(Number(f.session));
      if (session && (session.viewer === conn || session.device === conn)) endSession(session, session.device === conn ? 'Ended on the device' : 'Ended by the viewer');
    },
    input(conn, f) {
      const session = sessions.get(Number(f.session));
      if (!session?.open || session.viewer !== conn || !Array.isArray(f.events)) return;
      if (session.device === 'desktop') desktopInput(session, f.events);
      else if (session.control) send(session.device, { t: 'input', session: session.id, events: f.events });
    },
    ack(conn, f) {
      const session = sessions.get(Number(f.session));
      if (!session?.open || session.viewer !== conn) return;
      if (session.device === 'desktop') {
        session.inFlight = Math.max(0, session.inFlight - 1);
        sendDesktopPicture(session);
      } else send(session.device, { t: 'ack', session: session.id, seq: f.seq });
    },
  };

  function onPicture(conn, data) {
    const session = sessions.get(data.readUInt32LE(4));
    if (!session?.open || session.device !== conn) return;
    if (typeof session.viewer === 'object') return session.viewer.ws.sendBinary(data);
    // The stand-in viewer: count the picture and acknowledge it at once.
    session.frames += 1;
    session.pictureBytes += data.length - HEADER_BYTES;
    send(conn, { t: 'ack', session: session.id, seq: data.readUInt32LE(8) });
  }

  function onAnswer(conn, data) {
    const call = calls.get(data.readUInt32LE(4));
    if (!call || call.conn !== conn) return;
    calls.delete(call.id);
    clearTimeout(call.timer);
    const jsonEnd = HEADER_BYTES + data.readUInt32LE(8);
    try {
      const pictureBytes = Math.max(0, data.length - jsonEnd);
      call.resolve({
        result: JSON.parse(data.toString('utf8', HEADER_BYTES, jsonEnd)), pictureBytes,
        // Base64 so a test can check the picture is a real one (its size, not all black).
        picture: pictureBytes > 0 ? data.subarray(jsonEnd).toString('base64') : null,
      });
    } catch {
      call.reject(new Error('The device sent a broken answer'));
    }
  }

  function onHello(conn, f) {
    const id = String(f.device || '');
    if (!DEVICE_ID.test(id)) return conn.ws.close(4400, 'bad device id');
    conn.deviceId = id;
    conn.info = {
      name: String(f.name || 'Device').slice(0, 60), platform: String(f.platform || '').slice(0, 20), version: String(f.version || '').slice(0, 20),
      caps: CAPS.filter((c) => Array.isArray(f.caps) && f.caps.includes(c)), allowControl: !!f.allowControl, allowAgents: !!f.allowAgents,
    };
    const previous = connections.get(id);
    if (previous !== conn) {
      connections.set(id, conn);
      if (previous) previous.ws.close(4409, 'replaced');
      send(conn, { t: 'welcome', devices: deviceList(), serverTime: now(), deviceControl: true });
    }
    tellDevices();
  }

  function release(conn) {
    for (const session of [...sessions.values()]) if (session.viewer === conn || session.device === conn) endSession(session, 'The connection was lost');
    for (const call of [...calls.values()]) if (call.conn === conn) { calls.delete(call.id); call.reject(new Error('The device disconnected')); }
    if (conn.deviceId && connections.get(conn.deviceId) === conn) connections.delete(conn.deviceId);
    tellDevices();
  }

  /** A new /device/ws connection of the signed-in person. `assist` answers assist.* frames. */
  function accept(ws, assist) {
    const conn = { ws, deviceId: null, info: null };
    const alive = setInterval(() => ws.ping(), 10_000);
    ws.on('text', (text) => {
      let f;
      try { f = JSON.parse(text); } catch { return; }
      if (typeof f?.t !== 'string') return;
      if (f.t === 'hello') return onHello(conn, f);
      if (!conn.deviceId) return;
      if (Object.hasOwn(handlers, f.t)) return handlers[f.t](conn, f);
      if (f.t.startsWith('assist.')) assist(conn, f);
    });
    ws.on('binary', (data) => {
      if (!conn.deviceId || data.length < HEADER_BYTES) return;
      if (data[0] === PICTURE) onPicture(conn, data);
      else if (data[0] === ANSWER) onAnswer(conn, data);
    });
    ws.on('close', () => { clearInterval(alive); release(conn); });
  }

  // ------------------------------------------------ the stand-in viewer and agent (driven by tests)

  function viewerOpen(deviceId, control) {
    const device = connections.get(deviceId);
    if (!device) throw Object.assign(new Error('Device not connected'), { status: 404 });
    const session = { id: nextNumber(), viewer: 'standin', device, control: !!control, open: false, req: null };
    sessions.set(session.id, session);
    send(device, { t: 'session.request', session: session.id, from: 'Stand-in viewer', control: session.control });
    return session.id;
  }

  function viewerInput(sessionId, events) {
    const session = sessions.get(sessionId);
    if (!session?.open || session.viewer !== 'standin') throw Object.assign(new Error('No open session'), { status: 404 });
    send(session.device, { t: 'input', session: session.id, events });
  }

  function viewerClose(sessionId) {
    const session = sessions.get(sessionId);
    if (session) endSession(session, 'Ended by the viewer');
  }

  function callDevice(deviceId, op, args, timeoutMs = 30_000) {
    const conn = connections.get(deviceId);
    if (!conn) return Promise.reject(Object.assign(new Error('Device not connected'), { status: 404 }));
    const id = nextNumber();
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { calls.delete(id); reject(Object.assign(new Error('The device did not answer'), { status: 504 })); }, timeoutMs);
      calls.set(id, { id, conn, resolve, reject, timer });
      send(conn, { t: 'call', id, op, args });
    });
  }

  function state() {
    return {
      devices: deviceList(),
      sessions: [...sessions.values()].map((s) => ({
        id: s.id, open: s.open, control: s.control,
        viewer: typeof s.viewer === 'object' ? s.viewer.deviceId : s.viewer,
        device: typeof s.device === 'object' ? s.device.deviceId : DESKTOP.id,
        screen: s.screen ?? null, frames: s.frames ?? null, pictureBytes: s.pictureBytes ?? null,
      })),
      desktopInputs,
    };
  }

  const notify = (notification) => { for (const conn of connections.values()) send(conn, { t: 'notification', notification }); };
  // As server/src/devices.js: notifications that became read, dismissed or answered, [{ id, status }].
  const notifyStatus = (notifications) => {
    if (!notifications.length) return;
    for (const conn of connections.values()) send(conn, { t: 'notification.status', notifications });
  };

  return { accept, viewerOpen, viewerInput, viewerClose, callDevice, state, devices: deviceList, notify, notifyStatus, send, isConnected: (id) => connections.has(id) };
}

/** A picture frame (kind 1): rectangles of the screen that changed, each with its JPEG. */
function picture(session, seq, rects) {
  const parts = [Buffer.alloc(HEADER_BYTES)];
  parts[0][0] = PICTURE;
  parts[0].writeUInt32LE(session, 4);
  parts[0].writeUInt32LE(seq, 8);
  for (const { x, y, w, h, jpeg } of rects) {
    const head = Buffer.alloc(12);
    head.writeUInt16LE(x, 0);
    head.writeUInt16LE(y, 2);
    head.writeUInt16LE(w, 4);
    head.writeUInt16LE(h, 6);
    head.writeUInt32LE(jpeg.length, 8);
    parts.push(head, jpeg);
  }
  return Buffer.concat(parts);
}
