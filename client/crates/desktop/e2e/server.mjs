// Boots the real AgentHub server from the repository at AGENTHUB_REPO with server/src/runner.js swapped for
// ./runner.mjs, the way the repository's tests/e2e/mock/server.mjs does. The caller provides DATA_DIR, PORT, etc.
import { registerHooks } from 'node:module';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const runner = pathToFileURL(path.join(here, 'runner.mjs')).href;

registerHooks({
  load(url, context, next) {
    if (url.endsWith('/server/src/runner.js')) {
      return { format: 'module', shortCircuit: true, source: `export { runAgent } from ${JSON.stringify(runner)};` };
    }
    return next(url, context);
  },
});

// Counts WebSocket upgrade requests (the device link), so a run can check the app does not retry in a storm against
// a server without it. Printed once a minute and on SIGUSR1.
const http = await import('node:http');
let upgrades = 0;
const listen = http.Server.prototype.listen;
http.Server.prototype.listen = function (...args) {
  this.on('upgrade', () => { upgrades += 1; });
  return listen.apply(this, args);
};
const report = () => console.log(`[e2e] upgrade attempts so far: ${upgrades}`);
process.on('SIGUSR1', report);
setInterval(report, 60_000).unref();

await import(pathToFileURL(path.join(process.env.AGENTHUB_REPO, 'server/src/index.js')).href);
