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

await import(pathToFileURL(path.join(process.env.AGENTHUB_REPO, 'server/src/index.js')).href);
