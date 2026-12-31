// The stand-in's data, in memory, shaped like the real server's JSON answers (client/ci/compare-standin.mjs checks
// that). Seeded with one person, one project and two conversations: a short one and a long one for scroll tests.
import crypto from 'node:crypto';

export const uid = () => crypto.randomUUID();
export const now = () => Date.now();

export const ACCOUNT_ID = 'claude:standin';

export function createStore({ username, password, longTurns, tile }) {
  const created = now() - 86_400_000;
  const user = {
    id: uid(), username, displayName: 'Stand-in Person', role: 'admin', timezone: 'UTC',
    createdAt: created, lastLoginAt: null, mustChangePassword: false,
  };
  const store = {
    user, password,
    sessions: new Set(), // session cookie values
    projects: new Map(),
    conversations: new Map(),
    turns: new Map(), // id -> turn (with responses)
    attachments: new Map(), // id -> { meta, bytes, type }
    notifications: [],
    tile, // a JPEG: the pictures in answers and on the stand-in desktop
    sampleImage: null,
  };
  const project = addProject(store, 'Demo');
  const welcome = addConversation(store, project.id, 'Welcome');
  addFinishedTurn(store, welcome.id, 'What can you do?', sampleAnswer('What can you do?', store));
  const asking = addFinishedTurn(store, welcome.id, 'Ask me something', `I need one decision first.\n\n${questionBlock()}`, questionOf());
  addNotification(store, asking, questionOf());
  const long = addConversation(store, project.id, 'Long conversation');
  for (let i = 1; i <= longTurns; i++) addFinishedTurn(store, long.id, `Question number ${i}`, longAnswer(i, store));
  return store;
}

export function account() {
  return {
    id: ACCOUNT_ID, provider: 'claude', name: 'standin', label: 'Stand-in Claude', source: 'env',
    email: 'standin@example.invalid', plan: null, model: '', authMethod: 'none', apiKeyConfigured: false,
    status: { ok: true, detail: 'Ready (stand-in)', checkedAt: now() }, models: [], capabilitiesAt: now(), cliVersion: null,
    endpoint: { baseUrl: '', declaredModels: [], ompProvider: null, editable: false, extraEnv: [] }, pxpipe: null,
  };
}

export function meta(store, signedIn) {
  return {
    needsSetup: false, authed: signedIn, user: signedIn ? store.user : null,
    accounts: signedIn ? [account()] : [], ...(signedIn ? { allAccounts: [account()] } : {}),
    scheduler: signedIn ? { enabled: false, online: false } : null, serverTimezone: 'UTC', publicUrl: '',
    unreadNotifications: signedIn ? unread(store) : 0, siteName: 'AgentHub', house: signedIn,
    builtinPlugins: [], defaultTask: null, auto: { enabled: false },
  };
}

export function addProject(store, name) {
  const t = now();
  const row = {
    id: uid(), name, description: '', instructions: '', color: '#7c6cff', created_at: t, updated_at: t, owner_id: store.user.id,
    web_search: 'auto', plain_english: 1, run_mode: 'execute', output_schema: '', app_id: null, app_slug: null,
    app_conversation_id: null, runner: 'auto',
  };
  store.projects.set(row.id, row);
  return row;
}

export function projectView(store, p) {
  return {
    ...p, webSearch: p.web_search, runMode: p.run_mode, outputSchema: p.output_schema, plainEnglish: !!p.plain_english,
    appId: p.app_id, appSlug: p.app_slug,
    conversationCount: [...store.conversations.values()].filter((c) => c.project_id === p.id).length, taskCount: 0, postCount: 0,
  };
}

export function addConversation(store, projectId, title = 'New conversation') {
  const t = now();
  const row = { id: uid(), project_id: projectId, title, source: 'chat', created_at: t, updated_at: t };
  store.conversations.set(row.id, row);
  return row;
}

export function turnsOf(store, conversationId) {
  return [...store.turns.values()].filter((t) => t.conversation_id === conversationId).sort((a, b) => a.created_at - b.created_at);
}

export function conversationListItem(store, c) {
  const turns = turnsOf(store, c.id);
  const last = turns.at(-1);
  return { ...c, turnCount: turns.length, lastPrompt: last?.prompt ?? null, lastMode: last?.mode ?? null };
}

let clock = now() - 3_600_000;
const tick = () => (clock = Math.max(clock + 1, now() - 3_600_000));

export function newTurn(store, conversationId, prompt, { attachmentIds = [], status = 'running' } = {}) {
  const conversation = store.conversations.get(conversationId);
  const created = status === 'running' ? now() : tick();
  const turn = {
    id: uid(), conversation_id: conversationId, prompt, mode: 'single', evaluator: null, status, created_at: created,
    generated_files: '[]', accounts: JSON.stringify([ACCOUNT_ID]), options: '{}',
    // Who asked (the signed-in person), and that neither an agent nor a scheduled task started it.
    requested_by: store.user.id, started_by_agent: 0, task_name: null, task_written_by_agent: 0,
    attachments: attachmentIds.map((id) => store.attachments.get(id)?.meta).filter(Boolean), files: [],
    projectId: conversation.project_id,
    responses: [{
      id: uid(), kind: 'answer', accountId: ACCOUNT_ID, provider: 'claude', label: 'Stand-in Claude', meta: { effort: null },
      startedAt: created, finishedAt: null, position: 0, model: 'standin-model', status, parts: [{ id: 'answer', type: 'text', text: '' }],
      final: '', error: null, cold: 0, runId: `run_${uid().replaceAll('-', '')}`, runnerId: null,
    }],
  };
  store.turns.set(turn.id, turn);
  if (conversation.title === 'New conversation') conversation.title = prompt.slice(0, 80);
  conversation.updated_at = created;
  return turn;
}

function addFinishedTurn(store, conversationId, prompt, answer, question = null) {
  const turn = newTurn(store, conversationId, prompt, { status: 'done' });
  finishResponse(turn.responses[0], answer, { durationMs: 1200, question });
  turn.status = 'done';
  return turn;
}

export function finishResponse(response, text, { durationMs, question = null, status = 'done', error = null }) {
  response.parts[0].text = text;
  response.final = text;
  response.status = status;
  response.error = error;
  response.finishedAt = response.startedAt + durationMs;
  const usage = status === 'done' ? { usage: { input_tokens: 10, output_tokens: text.split(/\s+/).length }, costUsd: null } : {};
  response.meta = { durationMs, effort: null, contextSource: 'shared-history-v1', skills: [], ...usage, ...(question ? { question } : {}) };
}

export function addAttachment(store, { conversationId, name, bytes, type }) {
  const conversation = store.conversations.get(conversationId);
  const id = uid();
  const isImage = type.startsWith('image/');
  const meta = {
    id, name, size: bytes.length, conversationId,
    storagePath: `${store.user.id}/${conversation.project_id}/${conversationId}/${id}/${name}`,
    url: `/api/attachments/${id}/download`, previewUrl: isImage ? `/api/attachments/${id}/preview` : null,
  };
  store.attachments.set(id, { meta, bytes, type });
  return meta;
}

export function addNotification(store, turn, question) {
  const project = store.projects.get(turn.projectId);
  const n = {
    id: uid(), kind: 'question', title: project?.name ?? 'AgentHub', body: question.text, options: question.options,
    projectId: turn.projectId, conversationId: turn.conversation_id, turnId: turn.id, responseId: turn.responses[0].id,
    url: `/p/${turn.projectId}/c/${turn.conversation_id}`, status: 'unread', createdAt: now(),
  };
  store.notifications.unshift(n);
  return n;
}

export const unread = (store) => store.notifications.filter((n) => n.status === 'unread').length;

// ---------------------------------------------------------------- scripted answers

export function questionOf() {
  return { text: 'Which database should I use?', options: ['SQLite — single file, simplest', 'PostgreSQL — concurrent writers'] };
}

export function questionBlock() {
  const q = questionOf();
  return ['```agenthub-question', q.text, ...q.options.map((o) => `- ${o}`), '```'].join('\n');
}

export function sampleImageId(store) {
  if (!store.sampleImage) {
    const conversation = store.conversations.values().next().value;
    store.sampleImage = addAttachment(store, { conversationId: conversation.id, name: 'tile.jpg', bytes: store.tile, type: 'image/jpeg' }).id;
  }
  return store.sampleImage;
}

export function sampleAnswer(prompt, store) {
  return [
    `Here is what I found about **${prompt.replace(/\s+/g, ' ').slice(0, 60)}**.`,
    '## Summary',
    '- The first point, with `inline code` and a [link](https://example.invalid/).',
    '- The second point, which is a little longer so that it wraps onto a second line on a phone screen.',
    '```kotlin\nfun greet(name: String) = "Hello, $name"\n```',
    '| Column | Value |\n|---|---|\n| a | 1 |\n| b | 2 |',
    `![A picture](/api/attachments/${sampleImageId(store)}/preview)`,
    '> A quoted line to finish.',
  ].join('\n\n');
}

function longAnswer(i, store) {
  const paragraphs = Array.from({ length: 3 + (i % 4) }, (_, k) =>
    `Paragraph ${k + 1} of answer ${i}. ` + 'Every row of the list is one Markdown block, so scrolling stays smooth. '.repeat(2 + (k % 3)));
  if (i % 5 === 0) paragraphs.push('```rust\n' + Array.from({ length: 12 }, (_, k) => `let value_${k} = compute(${k}) * ${i};`).join('\n') + '\n```');
  if (i % 7 === 0) paragraphs.push(`![Picture ${i}](/api/attachments/${sampleImageId(store)}/preview)`);
  if (i % 3 === 0) paragraphs.push('- one\n- two\n- three');
  return paragraphs.join('\n\n');
}

export const words = (n) => Array.from({ length: n }, (_, i) => `w${String(i + 1).padStart(3, '0')}`);
