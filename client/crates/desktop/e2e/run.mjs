// End-to-end run of the desktop app against a server with a scripted agent.
//
//   AGENTHUB_REPO=<agenthub checkout> node client/crates/desktop/e2e/run.mjs <agenthub binary> <pictures dir>
//   E2E_SERVER=standin E2E_ON_SCREEN=1 node client/crates/desktop/e2e/run.mjs <agenthub binary> <pictures dir>
//
// The binary must be a debug build with `--features window-pictures`. The server is either the AgentHub server of
// the checkout at AGENTHUB_REPO (E2E_SERVER=repository, the default: temporary data, the agent of ./runner.mjs, seeded
// with a conversation that has tool calls, a long tool output, a picture and generated files) or client/ci/standin
// (E2E_SERVER=standin: its own fixed data, for machines without the repository; E2E_SERVER=standin-app-key: the same
// behind Cloudflare's browser check, which only lets requests with a fresh app key through). Then the app's tour
// (src/app/tour.rs) runs once per theme in E2E_THEMES (light,dark): the app signs in through `--sign-in`, lists,
// opens, sends, streams, stops, attaches, answers a question, searches, and goes offline and back when this script
// stops and restarts the server at the tour's request (repository server only). Pictures are rendered offscreen by
// the app, or with E2E_ON_SCREEN=1 (Windows CI) taken as screenshots of the real window when the tour asks.
import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const kind = process.env.E2E_SERVER || 'repository';
const onScreen = process.env.E2E_ON_SCREEN === '1';
const repo = process.env.AGENTHUB_REPO;
const [binary, picturesDir] = process.argv.slice(2);
if (!binary || !picturesDir || !['repository', 'standin', 'standin-app-key'].includes(kind) || (kind === 'repository' && !repo)) {
  console.error('usage: [E2E_SERVER=repository|standin|standin-app-key] [E2E_ON_SCREEN=1] AGENTHUB_REPO=<checkout> node run.mjs <agenthub binary> <pictures dir>');
  process.exit(2);
}
const ADMIN = { username: 'admin', temp: 'temp-pass-1', password: 'e2e-admin-password' };
const STANDIN = { username: 'person', password: 'standin-password' };
const login = kind === 'repository' ? { username: ADMIN.username, password: ADMIN.password } : STANDIN;
// The stand-in's app key, for the requests this script makes and for the app; none outside 'standin-app-key'.
const appKey = kind === 'standin-app-key' ? crypto.randomBytes(24).toString('base64url') : '';
const appKeyHeaders = appKey ? { 'x-agenthub-app-key': appKey } : {};

const freePort = () => new Promise((resolve, reject) => {
  const s = net.createServer();
  s.once('error', reject);
  s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => resolve(port)); });
});

const tmp = fs.mkdtempSync(path.join(fs.realpathSync(os.tmpdir()), 'agenthub-desktop-e2e-'));
// Each theme's tour gets a server with fresh data, so both start from the same seeded conversation.
let dataDir = '';
const bin = path.join(tmp, 'bin');
fs.mkdirSync(bin);
fs.writeFileSync(path.join(bin, 'claude'), `#!/bin/sh
case "$*" in
  *"auth status"*) echo '{"loggedIn":true,"authMethod":"mock","email":"e2e@example.invalid"}'; exit 0 ;;
  *--input-format*) echo '{"type":"control_response","response":{"response":{"models":[]}}}'; exit 0 ;;
esac
echo "fake claude: no real runs" >&2; exit 1
`, { mode: 0o755 });

const port = await freePort();
const url = `http://127.0.0.1:${port}`;
let server = null;
let serverLog = '';

function spawnServer() {
  if (kind !== 'repository') {
    const env = { ...process.env, STANDIN_PORT: String(port), STANDIN_HOST: '127.0.0.1', STANDIN_APP_KEY: appKey };
    return spawn(process.execPath, [path.join(here, '../../../ci/standin/server.mjs')], { env, stdio: ['ignore', 'pipe', 'pipe'] });
  }
  const env = {
    ...process.env, AGENTHUB_REPO: repo,
    PATH: `${bin}${path.delimiter}${process.env.PATH}`,
    DATA_DIR: dataDir, ATTACHMENTS_DIR: path.join(dataDir, 'uploads'), PORT: String(port),
    WEB_DIR: path.join(repo, 'web/dist'), SKILLS_DIR: path.join(repo, 'agent-skills'), PLUGINS_DIR: path.join(tmp, 'no-plugins'), APPS_DIR: path.join(repo, 'apps'),
    SESSION_SECRET: 'desktop-e2e-session-secret', N8N_INTERNAL_URL: 'http://127.0.0.1:1',
    CLAUDE_ACCOUNTS: 'e2e', CLAUDE_E2E_LABEL: 'Mock Claude', CODEX_ACCOUNTS: '', DEEPINFRA_ACCOUNTS: '', GEMINI_ACCOUNTS: '',
    AUTO_ROUTING: 'off', ADMIN_USERNAME: ADMIN.username, ADMIN_PASSWORD: ADMIN.temp,
  };
  for (const k of Object.keys(env)) if (/_(API_KEY|OAUTH_TOKEN)$/.test(k)) delete env[k];
  return spawn(process.execPath, [path.join(here, 'server.mjs')], { cwd: path.join(repo, 'server'), env, stdio: ['ignore', 'pipe', 'pipe'] });
}

async function startServer() {
  server = spawnServer();
  server.stdout.on('data', (d) => {
    serverLog += d;
    for (const line of String(d).split('\n')) if (line.startsWith('[e2e]')) console.log(line);
  });
  server.stderr.on('data', (d) => { serverLog += d; });
  for (let i = 0; i < 400; i++) {
    if (server.exitCode != null) break;
    try { if ((await fetch(url + '/api/health', { headers: appKeyHeaders })).ok) return; } catch {}
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`the server did not start (exit ${server.exitCode}, signal ${server.signalCode}):\n${serverLog.slice(-3000)}`);
}

async function stopServer() {
  if (!server || server.exitCode != null) return;
  await new Promise((resolve) => { server.once('exit', resolve); server.kill('SIGKILL'); });
}

let cookie = '';
async function call(method, route, body) {
  const r = await fetch(url + route, { method, headers: { cookie, ...(body ? { 'content-type': 'application/json' } : {}) }, body: body ? JSON.stringify(body) : undefined });
  const data = await r.json().catch(() => null);
  if (!r.ok) throw new Error(`${method} ${route} -> ${r.status} ${JSON.stringify(data)}`);
  return { data, setCookie: r.headers.get('set-cookie') };
}

async function finished(turnId) {
  for (let i = 0; i < 400; i++) {
    const { data } = await call('GET', `/api/turns/${turnId}`);
    if (!['running', 'queued'].includes(data.status)) return data;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`turn ${turnId} did not finish`);
}

// The repository server's data for the tour; the stand-in brings its own.
async function seed() {
  cookie = (await call('POST', '/api/auth/login', { username: ADMIN.username, password: ADMIN.temp })).setCookie.split(';')[0];
  cookie = (await call('PATCH', '/api/me', { newPassword: ADMIN.password })).setCookie.split(';')[0];
  const account = (await call('GET', '/api/meta')).data.accounts[0].id;
  const project = (await call('POST', '/api/projects', { name: 'Launch plan' })).data;
  await call('POST', '/api/projects', { name: 'Research' });
  const conversation = (await call('POST', `/api/projects/${project.id}/conversations`, { title: 'Release checklist' })).data;
  const prompts = [
    'What is left before the release? chunks=40 delay=5',
    'Run the build and show the log. e2e:tools chunks=12 delay=5',
    'Chart the build times and write the notes. e2e:image files=9 chunks=16 delay=5',
  ];
  for (const prompt of prompts) {
    const turn = (await call('POST', `/api/conversations/${conversation.id}/turns`, { prompt, accounts: [account] })).data;
    await finished(turn.id);
  }
  await call('POST', `/api/projects/${project.id}/conversations`, { title: 'Pricing questions' });
}

// The process's CPU use as `ps` reports it (percent of one core, averaged over its recent life).
function cpuPercent(pid) {
  const out = spawnSync('ps', ['-o', '%cpu=', '-p', String(pid)], { encoding: 'utf8' }).stdout.trim();
  return Number(out) || 0;
}

// A screenshot of the whole screen as `<dir>/<name>.png`, written under another name first so the tour, which waits
// for the file, never reads half of it. Only on Windows, which is where on-screen tours run (CI).
const SCREENSHOT_PS1 = `
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bitmap = New-Object System.Drawing.Bitmap $screen.Width, $screen.Height
[System.Drawing.Graphics]::FromImage($bitmap).CopyFromScreen($screen.Left, $screen.Top, 0, 0, $bitmap.Size)
$bitmap.Save($env:SHOT_PATH)
`;
function screenshot(name) {
  if (process.platform !== 'win32') throw new Error('on-screen pictures are taken on Windows only');
  const target = path.join(picturesDir, `${name}.png`);
  const partial = path.join(picturesDir, `${name}.partial.png`);
  const shot = spawnSync('powershell', ['-NoProfile', '-Command', SCREENSHOT_PS1], { env: { ...process.env, SHOT_PATH: partial }, encoding: 'utf8' });
  if (shot.status !== 0) throw new Error(`screenshot ${name}: ${shot.stderr}`);
  fs.renameSync(partial, target);
}

function tourArgs(theme) {
  const pictures = onScreen ? ['--tour-on-screen', picturesDir] : ['--tour', picturesDir];
  return ['--data-dir', path.join(tmp, `app-${theme}`), '--sign-in', url, login.username, ...pictures, '--tour-theme', theme, '--tour-scenario', kind];
}

// Runs the app's tour; stops and restarts the server and takes screenshots when the tour asks for it.
function tour(theme) {
  return new Promise((resolve, reject) => {
    const app = spawn(binary, tourArgs(theme), {
      env: { ...process.env, AGENTHUB_PASSWORD: login.password, AGENTHUB_APP_KEY: appKey, RUST_LOG: process.env.RUST_LOG || 'warn' },
      stdio: ['ignore', 'pipe', 'inherit'],
    });
    let sampler = null;
    const samples = [];
    readline.createInterface({ input: app.stdout }).on('line', async (line) => {
      console.log(`[app ${theme}] ${line}`);
      try {
        if (line.startsWith('tour: picture ')) screenshot(line.slice('tour: picture '.length));
        if (line === 'tour: stop the server') { await stopServer(); console.log('[e2e] server stopped'); }
        if (line === 'tour: start the server') { await startServer(); console.log('[e2e] server started'); }
        if (line.startsWith('tour: idling')) {
          server.kill('SIGUSR1');
          sampler = setInterval(() => samples.push(cpuPercent(app.pid)), 5000);
        }
        if (line === 'tour: idle over') {
          clearInterval(sampler);
          server.kill('SIGUSR1');
          const average = samples.reduce((a, b) => a + b, 0) / Math.max(samples.length, 1);
          console.log(`[e2e] app CPU while idle: average ${average.toFixed(1)}%, samples ${samples.map((s) => s.toFixed(1)).join(' ')}`);
        }
      } catch (e) { reject(e); }
    });
    app.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`the ${theme} tour failed with exit code ${code}`))));
  });
}

fs.mkdirSync(picturesDir, { recursive: true });
try {
  for (const theme of (process.env.E2E_THEMES || 'light,dark').split(',')) {
    await stopServer();
    dataDir = path.join(tmp, `data-${theme}`);
    fs.mkdirSync(dataDir);
    await startServer();
    if (kind === 'repository') await seed();
    await tour(theme);
  }
  console.log(`[e2e] passed; pictures in ${picturesDir}`);
} catch (e) {
  console.error(`[e2e] FAILED: ${e.message}`);
  console.error(serverLog.slice(-2000));
  process.exitCode = 1;
} finally {
  await stopServer();
  if (!process.env.E2E_KEEP_DATA) fs.rmSync(tmp, { recursive: true, force: true });
}
