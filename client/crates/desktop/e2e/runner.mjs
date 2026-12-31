// Scripted agent for the desktop app's end-to-end run: the AgentHub repository's mock runner
// (tests/e2e/mock/runner.mjs: streamed numbered words, `e2e:question`, `files=N`, …) plus two directives the desktop
// checks:
//   e2e:image   writes chart.png into the project's workspace and answers with a Markdown picture of it
//   e2e:tools   three tool calls before the answer, one with an output longer than the app shows at once
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { pathToFileURL } from 'node:url';

const shared = await import(pathToFileURL(path.join(process.env.AGENTHUB_REPO, 'tests/e2e/mock/runner.mjs')).href);
const requestOf = (prompt) => (prompt.split('<current-user-request>')[1] || prompt).split('</current-user-request>')[0].trim();

const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
const crc32 = (buf) => {
  let c = 0xffffffff;
  for (const b of buf) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};
const chunk = (type, data) => {
  const out = Buffer.alloc(12 + data.length);
  out.writeUInt32BE(data.length, 0);
  out.write(type, 4, 'ascii');
  data.copy(out, 8);
  out.writeUInt32BE(crc32(out.subarray(4, 8 + data.length)), 8 + data.length);
  return out;
};

// A 640×360 bar chart as a PNG, without any image library.
function chartPng() {
  const [w, h] = [640, 360];
  const bars = [0.35, 0.6, 0.45, 0.8, 0.7, 0.95];
  const rows = [];
  for (let y = 0; y < h; y++) {
    const row = Buffer.alloc(1 + w * 3);
    for (let x = 0; x < w; x++) {
      const bar = Math.floor((x - 40) / 95);
      const inBar = bar >= 0 && bar < bars.length && (x - 40) % 95 < 70 && y > h - 30 - bars[bar] * (h - 60) && y < h - 30;
      const [r, g, b] = inBar ? [101, 82, 245] : y === h - 30 ? [120, 120, 130] : [246, 247, 251];
      row.set([r, g, b], 1 + x * 3);
    }
    rows.push(row);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr.set([8, 2, 0, 0, 0], 8);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', zlib.deflateSync(Buffer.concat(rows))),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

export function runAgent(args) {
  const req = requestOf(args.prompt);
  const emit = (part) => args.onEvent?.({ type: 'part', part });
  if (/e2e:tools/.test(req)) {
    const long = Array.from({ length: 600 }, (_, i) => `line ${String(i + 1).padStart(3, '0')} of the build log: compiled module ${i}`).join('\n');
    emit({ id: 'tool-ls', type: 'tool', name: 'Bash', input: 'ls -la', output: 'README.md\nsrc\nCargo.toml', status: 'done' });
    emit({ id: 'tool-build', type: 'tool', name: 'Bash', input: 'cargo build --release', output: long, status: 'done' });
    emit({ id: 'tool-read', type: 'tool', name: 'Read', input: 'src/main.rs', output: 'fn main() {}', status: 'done' });
  }
  if (/e2e:image/.test(req) && args.cwd) {
    fs.writeFileSync(path.join(args.cwd, 'chart.png'), chartPng());
    emit({ id: 'picture', type: 'text', text: 'Here is the chart of the last six builds:\n\n![Build times](chart.png)\n\nThe **fourth** build was the slowest; see [the plan](docs/note-0.md) and [the website](https://example.org/agenthub).' });
  }
  return shared.runAgent(args);
}
