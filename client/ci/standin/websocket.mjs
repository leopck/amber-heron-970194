// The server side of RFC 6455 with Node's built-ins only, enough for the stand-in's /device/ws: text and binary
// messages, fragmented messages, ping/pong and close. No extensions (no compression).
import crypto from 'node:crypto';
import { EventEmitter } from 'node:events';

const GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';
const MAX_MESSAGE_BYTES = 16 * 1024 ** 2;
const OP = { continuation: 0, text: 1, binary: 2, close: 8, ping: 9, pong: 10 };

export function acceptKey(key) {
  return crypto.createHash('sha1').update(key + GUID).digest('base64');
}

/** Finishes the HTTP upgrade on `socket` and returns the connection. The caller checked the request already. */
export function upgrade(req, socket) {
  socket.write([
    'HTTP/1.1 101 Switching Protocols',
    'Upgrade: websocket',
    'Connection: Upgrade',
    `Sec-WebSocket-Accept: ${acceptKey(req.headers['sec-websocket-key'])}`,
    '', '',
  ].join('\r\n'));
  return new WebSocketConnection(socket);
}

export function refuseUpgrade(socket, status, text) {
  socket.end(`HTTP/1.1 ${status} ${text}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`);
}

/** Emits `text` (string), `binary` (Buffer) and `close` (code, reason). */
class WebSocketConnection extends EventEmitter {
  #socket;
  #pending = Buffer.alloc(0);
  #fragments = [];
  #fragmentOp = null;
  #closed = false;

  constructor(socket) {
    super();
    this.#socket = socket;
    socket.setNoDelay(true);
    socket.on('data', (chunk) => this.#receive(chunk));
    socket.on('close', () => this.#finish(1006, 'connection lost'));
    socket.on('error', () => socket.destroy());
  }

  get isOpen() { return !this.#closed; }
  get bufferedBytes() { return this.#socket.writableLength; }

  sendText(text) { this.#send(OP.text, Buffer.from(text, 'utf8')); }
  sendBinary(data) { this.#send(OP.binary, data); }
  ping() { this.#send(OP.ping, Buffer.alloc(0)); }

  close(code = 1000, reason = '') {
    if (this.#closed) return;
    const reasonBytes = Buffer.from(reason, 'utf8').subarray(0, 120);
    const payload = Buffer.alloc(2 + reasonBytes.length);
    payload.writeUInt16BE(code, 0);
    reasonBytes.copy(payload, 2);
    this.#send(OP.close, payload);
    this.#socket.end();
    this.#finish(code, reason);
  }

  #finish(code, reason) {
    if (this.#closed) return;
    this.#closed = true;
    this.emit('close', code, reason);
  }

  #send(opcode, payload) {
    if (this.#closed) return;
    const length = payload.length;
    const header = length < 126 ? Buffer.alloc(2) : length < 65536 ? Buffer.alloc(4) : Buffer.alloc(10);
    header[0] = 0x80 | opcode;
    if (length < 126) header[1] = length;
    else if (length < 65536) { header[1] = 126; header.writeUInt16BE(length, 2); }
    else { header[1] = 127; header.writeBigUInt64BE(BigInt(length), 2); }
    this.#socket.write(Buffer.concat([header, payload]));
  }

  #receive(chunk) {
    this.#pending = this.#pending.length ? Buffer.concat([this.#pending, chunk]) : chunk;
    for (;;) {
      const frame = readFrame(this.#pending);
      if (!frame) return;
      this.#pending = this.#pending.subarray(frame.size);
      if (frame.error) return this.close(1002, frame.error);
      this.#onFrame(frame);
      if (this.#closed) return;
    }
  }

  #onFrame({ fin, opcode, payload }) {
    if (opcode === OP.ping) return this.#send(OP.pong, payload);
    if (opcode === OP.pong) return;
    if (opcode === OP.close) return this.close(payload.length >= 2 ? payload.readUInt16BE(0) : 1000);
    if (opcode !== OP.continuation) { this.#fragmentOp = opcode; this.#fragments = []; }
    this.#fragments.push(payload);
    if (!fin) return;
    const message = Buffer.concat(this.#fragments);
    this.#fragments = [];
    if (message.length > MAX_MESSAGE_BYTES) return this.close(1009, 'message too big');
    if (this.#fragmentOp === OP.text) this.emit('text', message.toString('utf8'));
    else if (this.#fragmentOp === OP.binary) this.emit('binary', message);
  }
}

/** One frame from the front of `data`, or null when it is not complete yet. Clients must mask their frames. */
function readFrame(data) {
  if (data.length < 2) return null;
  const fin = (data[0] & 0x80) !== 0;
  const opcode = data[0] & 0x0f;
  const masked = (data[1] & 0x80) !== 0;
  let length = data[1] & 0x7f;
  let offset = 2;
  if (length === 126) {
    if (data.length < 4) return null;
    length = data.readUInt16BE(2);
    offset = 4;
  } else if (length === 127) {
    if (data.length < 10) return null;
    const big = data.readBigUInt64BE(2);
    if (big > BigInt(MAX_MESSAGE_BYTES)) return { size: data.length, error: 'frame too big' };
    length = Number(big);
    offset = 10;
  }
  if (!masked) return { size: data.length, error: 'client frames must be masked' };
  if (data.length < offset + 4 + length) return null;
  const mask = data.subarray(offset, offset + 4);
  const payload = Buffer.from(data.subarray(offset + 4, offset + 4 + length));
  for (let i = 0; i < payload.length; i++) payload[i] ^= mask[i & 3];
  return { fin, opcode, payload, size: offset + 4 + length };
}
