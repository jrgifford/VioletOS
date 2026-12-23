// Private stdio IPC for violet_voice -> Codex app-server or Google Antigravity ACP server.
import { createInterface } from 'node:readline';
import { Antigravity } from './antigravity.mjs';
import { Codex } from './codex.mjs';
import { lifeResearchPolicy, publicPageReceipt } from './life-research.mjs';

const IS_ANTIGRAVITY = process.env.VIOLET_BRIDGE_PROVIDER === 'antigravity';
const Provider = IS_ANTIGRAVITY ? Antigravity : Codex;
const PROVIDER_LABEL = IS_ANTIGRAVITY ? 'Antigravity' : 'Codex';

const sessions = new Map();
const calls = new Map();
let nextCall = 0;
const send = value => process.stdout.write(JSON.stringify(value) + '\n');
const fail = () => ({ success: false, contentItems: [{ type: 'inputText', text: 'Tool unavailable or cancelled.' }] });
const cancelled = (session, callId) => send({ session, event: 'tool_cancelled', callId });

const cancelCalls = session => {
  for (const [id, call] of calls) {
    if (call.session === session) {
      clearTimeout(call.timer);
      call.resolve(fail());
      calls.delete(id);
      cancelled(session, id);
    }
  }
};

async function handle(m) {
  if (m.op === 'tool_result') {
    const call = calls.get(m.callId);
    if (call) {
      calls.delete(m.callId);
      clearTimeout(call.timer);
      call.resolve(m.result);
    }
    return;
  }
  if (m.op === 'open') {
    const ended = sessions.get(m.session);  // one whose Codex stopped may be opened again, for the same account only
    if (ended && !(m.reopen && ended.ended)) throw Error('Session already exists');
    const research = m.purpose === 'public_research';
    const character = m.purpose === 'character_life';
    if (research && (!Array.isArray(m.tools) || m.tools.length)) throw Error('Research cannot have phone tools');
    const registeredTools = new Set((m.tools || []).map(tool => tool.name));
    const toolTimeoutMs = 60000;
    const publish = event => {
      if (sessions.get(m.session) === c) send({ session: m.session, threadId: c.thread, ...event });
    };
    const c = new Provider(m.cwd, {
      publicResearch: research,
      characterLife: character,
      model: m.model,
      modelPerTurn: m.modelPerTurn === true && !research && !character,
      developerInstructions: research ? lifeResearchPolicy : m.instructions,
      dynamicTools: (m.tools || []).map(tool => ({ type: 'function', ...tool })),
      handleToolCall: params => {
        if (!registeredTools.has(params.tool)) {
          return Promise.resolve({
            success: false,
            contentItems: [{ type: 'inputText', text: JSON.stringify({ status: 'error', reason: 'unknown_tool' }) }],
          });
        }
        return new Promise(resolve => {
          const callId = String(++nextCall);
          const timer = setTimeout(() => {
            calls.delete(callId);
            resolve(fail());
            cancelled(m.session, callId);
          }, toolTimeoutMs);
          calls.set(callId, { resolve, timer, session: m.session });
          // The turn that asked, not the one running by the time the call is handled, decides what its work runs on.
          const route = c.runtime.modelPerTurn ? c.turnRoutes.get(params.turnId) : undefined;
          publish({ event: 'tool', callId, params, ...(route ? { route: { model: route.model, effort: route.effort } } : {}) });
        }).then(async result => {
          try {
            const images = (result.contentItems || []).filter(x => x.type === 'inputImage').length;
            const forwarded = await c.forwardToolImages(params, result);
            if (images) publish({ event: 'tool_image', turnId: params.turnId, callId: params.callId, images });
            return forwarded;
          } catch {
            publish({ event: 'failure', fatal: true, message: 'Screenshot delivery failed' });
            await c.interruptForModelSwitch().catch(() => {});
            return fail();
          }
        });
      },
    });
    if (m.sameAccountAs !== undefined) {  // work asked for in another thread stays with that thread's account
      const asker = [...sessions.values()].find(x => x.threads.includes(m.sameAccountAs));
      if (!asker) throw Error('The thread that asked is closed');
      c.identity = asker.identity;
    }
    if (ended) c.identity = ended.identity;
    c.threads = ended ? [...ended.threads] : [];  // every thread this chat has had, all of one account
    sessions.set(m.session, c);
    c.on('turnCreated', p => publish({ event: 'started', turnId: p.turnId }));
    c.on('route', p => publish({ event: 'route', ...p }));
    c.on('configured', p => publish({ event: 'configured', ...p }));
    c.on('rerouted', p => publish({ event: 'rerouted', ...p }));
    c.on('textDelta', p => publish({ event: 'delta', ...p }));
    c.on('message', (text, phase, turnId) => publish({ event: 'message', text, phase, turnId }));
    c.on('done', turn =>
      publish({
        event: 'done',
        turn: { id: turn.id, status: turn.status, error: turn.error ? { message: `${PROVIDER_LABEL} turn failed`, code: c.turnFailed(turn.error) } : null },
      })
    );
    c.on('failure', () => {
      // a call still running finishes for nobody: as after an interrupt, the chat hears later what it changed
      if (sessions.get(m.session) === c) cancelCalls(m.session);
      if (c.thread) publish({ event: 'failure', stopped: true, message: `${PROVIDER_LABEL} process stopped` });
    });
    if (research) {
      c.on('toolEvidence', item => {
        const source = publicPageReceipt(item);
        if (source) publish({ event: 'research_source', source });
      });
      let webCalls = 0;
      let refused = false;
      c.on('toolActivity', (method, params) => {
        if (refused || method !== 'item/started') return;
        const type = params.item?.type;
        if (type === 'webSearch' && ++webCalls <= 6) return;
        if (['agentMessage', 'reasoning', 'userMessage', 'plan'].includes(type)) return;
        refused = true;
        publish({ event: 'failure', message: 'Research tool boundary or budget exceeded' });
        c.interruptForModelSwitch().catch(() => {});
      });
    }
    if (character) {
      c.on('toolActivity', (method, params) => {
        if (method !== 'item/started') return;
        if (['agentMessage', 'reasoning', 'userMessage', 'plan', 'dynamicToolCall'].includes(params.item?.type)) return;
        publish({ event: 'failure', message: 'Character work requires registered app/memory tools' });
        c.interruptForModelSwitch().catch(() => {});
      });
    }
    try {
      await c.init();
      c.threads.push(c.thread);
      return { threadId: c.thread, model: c.selectedModel, serviceTier: c.actualServiceTier, authMode: c.authMode, client: c.clientVersion,
        account: c.accountHashes() };
    } catch (error) {
      if ((research || character) && !(await c.closeConfirmed())) {
        throw Object.assign(Error('Research process stop unconfirmed'), { code: 'research_stop_unconfirmed' });
      }
      if (!research && !character) c.close();
      if (ended) sessions.set(m.session, ended);
      else sessions.delete(m.session);
      throw error;
    }
  }
  const c = sessions.get(m.session);
  if (!c) throw Error('Unknown session');
  if (m.op === 'submit' && c.runtime.modelPerTurn) return c.submit(m.text, m.route ?? null);
  if (m.op === 'submit') return c.submit(m.text, { model: c.selectedModel, effort: 'medium', serviceTier: c.serviceTier });
  if (m.op === 'interrupt') {
    cancelCalls(m.session);
    return c.interruptForModelSwitch();
  }
  if (m.op === 'close') {
    cancelCalls(m.session);
    await new Promise(resolve => setImmediate(resolve));
    if (c.runtime.publicResearch || c.runtime.characterLife) {
      await c.interruptForModelSwitch().catch(() => {});
      if (!(await c.closeConfirmed())) throw Error('Research process stop unconfirmed');
      sessions.delete(m.session);
      return { stopped: true };
    }
    c.close();
    sessions.delete(m.session);
    return {};
  }
  throw Error('Unknown operation');
}

const KNOWN_CODES = [
  'antigravity_missing',
  'antigravity_login_required',
  'chatgpt_login_required',
  'account_changed',
  'model_required',
  'model_unavailable',
  'model_unsupported',
  'effort_unavailable',
  'turn_in_progress',
  'usage_limit',
  'rate_limit',
  'overloaded',
  'chat_too_long',
  'turn_failed',
  'fast_unavailable',
  'model_mode_mismatch',
  'voice_isolation_unavailable',
  'research_isolation_unavailable',
  'research_stop_unconfirmed',
];

createInterface({ input: process.stdin }).on('line', line => {
  let m;
  try {
    m = JSON.parse(line);
  } catch {
    return;
  }
  Promise.resolve()
    .then(() => handle(m))
    .then(result => {
      if (m.id !== undefined) send({ id: m.id, result: result ?? {} });
    })
    .catch(error => {
      if (m.id !== undefined) {
        send({ id: m.id, error: KNOWN_CODES.includes(error.code) ? error.code : 'codex_request_failed' });
      }
    });
});

let shuttingDown = false;
async function shutdown() {
  if (shuttingDown) return;
  shuttingDown = true;
  for (const session of sessions.keys()) cancelCalls(session);
  await new Promise(resolve => setImmediate(resolve));
  const stopped = await Promise.all(
    [...sessions.values()].map(c =>
      IS_ANTIGRAVITY || c.runtime.publicResearch || c.runtime.characterLife ? c.closeConfirmed() : (c.close(), true)
    )
  );
  process.exit(stopped.every(Boolean) ? 0 : 1);
}
process.stdin.on('end', shutdown);
process.on('SIGTERM', shutdown);
process.on('SIGINT', shutdown);
