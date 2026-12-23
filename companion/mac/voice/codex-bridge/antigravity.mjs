// Google Antigravity ACP stdio client (`agy acp --stdio`) for violet_voice.
// Implements the same session interface as `./codex.mjs` for `bridge.mjs`.
import { execFileSync, spawn } from 'node:child_process';
import { createHash, randomBytes, timingSafeEqual } from 'node:crypto';
import { EventEmitter } from 'node:events';
import http from 'node:http';
import { createInterface } from 'node:readline';

const EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];
const MAX_MCP_BODY = 8 * 1024 * 1024;
const refuse = (code, msg) => Object.assign(Error(msg), { code });
const hashId = v => (v ? createHash('sha256').update(String(v).trim().toLowerCase()).digest('hex').slice(0, 24) : null);

function safeEqual(a, b) {
  if (typeof a !== 'string' || typeof b !== 'string') return false;
  const ab = Buffer.from(a, 'utf8'), bb = Buffer.from(b, 'utf8');
  return ab.length === bb.length && timingSafeEqual(ab, bb);
}

function classifyError(err) {
  const m = String(err?.message || err || '').toLowerCase();
  if (err?.code === -32000 || /unauthenticated|not signed in|login required|auth/.test(m)) return 'antigravity_login_required';
  if (m.includes('model') && /not found|unavailable|unsupported/.test(m)) return 'model_unavailable';
  if (/quota|usage limit|credit/.test(m)) return 'usage_limit';
  if (/rate limit|429|too many requests/.test(m)) return 'rate_limit';
  if (/overloaded|503|unavailable/.test(m)) return 'overloaded';
  if (m.includes('context') && /length|limit|exceeded/.test(m)) return 'chat_too_long';
  return 'turn_failed';
}

function splitModelId(id) {
  for (const s of EFFORTS) if (id.endsWith(`-${s}`)) return { base: id.slice(0, -(s.length + 1)), effort: s };
  return { base: id, effort: null };
}

function toMcpResult(result) {
  const content = [];
  for (const item of Array.isArray(result?.contentItems) ? result.contentItems : []) {
    if (item?.type === 'inputText' && typeof item.text === 'string') content.push({ type: 'text', text: item.text });
    else if (item?.type === 'inputImage' && typeof item.imageUrl === 'string') {
      const m = /^data:([^;]+);base64,(.+)$/.exec(item.imageUrl);
      if (m) content.push({ type: 'image', mimeType: m[1], data: m[2] });
    }
  }
  if (!content.length) content.push({ type: 'text', text: JSON.stringify({ status: result?.success ? 'ok' : 'error' }) });
  return { content, isError: result?.success === false };
}

export class Antigravity extends EventEmitter {
  constructor(root, runtime = {}) {
    super();
    Object.assign(this, {
      root, runtime, nextId: 1, nextTurnSeq: 0, pending: new Map(), thread: null, active: null,
      ended: false, closing: false, turnRoutes: new Map(), switchingTurns: new Set(), endedTurns: new Set(),
      identity: null, clientVersion: null, authMode: 'google', selectedModel: runtime.model || 'gemini-4-hydrogen',
      currentModelId: null, serviceTier: 'default', actualServiceTier: 'default',
      catalog: new Map(), availableModels: [], mcpServer: null, mcpToken: randomBytes(24).toString('hex'), turnText: '',
    });
  }

  binary() { return process.env.VIOLET_AGY_BIN || 'agy'; }
  accountHashes() { return this.identity ? [...this.identity] : null; }
  turnFailed(error) { return error?.code || classifyError(error); }
  async forwardToolImages(_params, result) { return result; }

  verifyAccount() {
    if (process.env.VIOLET_AGY_SKIP_LOGIN_CHECK === '1') return this.checkIdentity(process.env.VIOLET_AGY_ACCOUNT_EMAIL || 'antigravity@local');
    try {
      const env = { ...process.env };
      delete env.SSH_CLIENT; delete env.SSH_TTY; delete env.SSH_CONNECTION;
      const out = execFileSync(this.binary(), ['login', '--status'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], timeout: 15000, env });
      const match = /Signed in as\s+([^\s(]+)/i.exec(out);
      const signedIn = Boolean(match || /signed in/i.test(out));
      if (!signedIn && !process.env.GEMINI_API_KEY) throw refuse('antigravity_login_required', 'Sign in with Google Antigravity is required');
      this.authMode = signedIn ? 'google' : 'api_key';
      this.checkIdentity(match ? match[1] : (process.env.GEMINI_API_KEY ? 'gemini-api-key' : 'google-oauth'));
    } catch (error) {
      if (['antigravity_login_required', 'account_changed', 'antigravity_missing'].includes(error?.code)) throw error;
      if (error?.code === 'ENOENT') throw refuse('antigravity_missing', 'Google Antigravity CLI (agy) is not installed on this Mac');
      if (process.env.GEMINI_API_KEY) { this.authMode = 'api_key'; return this.checkIdentity('gemini-api-key'); }
      throw refuse('antigravity_login_required', 'Sign in with Google Antigravity is required');
    }
  }

  checkIdentity(email) {
    const now = [hashId(email)];
    if (this.identity && this.identity[0] !== now[0]) throw refuse('account_changed', 'A different Google Antigravity account is signed in');
    this.identity = now;
  }

  async startMcpServer() {
    const tools = this.runtime.dynamicTools || [];
    if (!tools.length) return [];
    const registered = new Map(tools.map(t => [t.name, t]));
    const server = http.createServer((req, res) => {
      if (req.method !== 'POST' || req.url !== '/mcp') return (res.writeHead(404), res.end());
      if (!safeEqual(req.headers.authorization, `Bearer ${this.mcpToken}`)) return (res.writeHead(401), res.end());
      const chunks = [];
      let bytes = 0, overflow = false;
      req.on('data', chunk => {
        if ((bytes += chunk.length) > MAX_MCP_BODY) { overflow = true; res.writeHead(413); res.end(); req.destroy(); return; }
        chunks.push(chunk);
      });
      req.on('end', () => {
        if (overflow) return;
        let body;
        try { body = JSON.parse(Buffer.concat(chunks).toString('utf8')); } catch { return (res.writeHead(400), res.end()); }
        const { id, method, params } = body;
        if (method?.startsWith('notifications/')) return (res.writeHead(202), res.end());
        const reply = payload => {
          const data = JSON.stringify({ jsonrpc: '2.0', id, result: payload });
          res.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(data) });
          res.end(data);
        };
        if (method === 'initialize') return reply({ protocolVersion: '2024-11-05', capabilities: { tools: {} }, serverInfo: { name: 'violet', version: '1.0.0' } });
        if (method === 'tools/list') {
          return reply({ tools: [...registered.values()].map(t => ({ name: t.name, description: t.description || '', inputSchema: t.inputSchema || { type: 'object', properties: {} } })) });
        }
        if (method === 'tools/call') {
          const tool = params?.name;
          if (!registered.has(tool) || !this.runtime.handleToolCall) {
            return reply({ content: [{ type: 'text', text: JSON.stringify({ status: 'error', reason: 'unknown_tool' }) }], isError: true });
          }
          Promise.resolve(this.runtime.handleToolCall({ threadId: this.thread, turnId: this.active, callId: String(id ?? Date.now()), tool, arguments: params?.arguments || {} }))
            .then(r => reply(toMcpResult(r)))
            .catch(e => reply({ content: [{ type: 'text', text: JSON.stringify({ status: 'error', reason: e.message }) }], isError: true }));
          return;
        }
        reply({});
      });
    });
    server.headersTimeout = 10000;
    server.requestTimeout = 65000;
    await new Promise((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve); });
    this.mcpServer = server;
    return [{ type: 'http', name: 'violet', url: `http://127.0.0.1:${server.address().port}/mcp`, headers: [{ name: 'Authorization', value: `Bearer ${this.mcpToken}` }] }];
  }

  async init() {
    this.verifyAccount();
    const mcpServers = await this.startMcpServer();
    const extra = process.env.VIOLET_AGY_ACP_ARGS ? process.env.VIOLET_AGY_ACP_ARGS.split(' ').filter(Boolean) : [];
    this.child = spawn(this.binary(), ['acp', '--stdio', '--include-default-customizations=false', ...extra], { cwd: this.root, stdio: ['pipe', 'pipe', 'pipe'], env: process.env });
    this.child.stderr.on('data', () => {});
    this.child.stdin.on('error', () => {});
    this.child.on('error', () => this.emit('failure', 'Antigravity process failed to start'));
    this.child.on('exit', () => {
      this.ended = true;
      for (const p of this.pending.values()) { clearTimeout(p.timer); p.reject(new Error('Antigravity process stopped')); }
      this.pending.clear();
      const turn = this.active;
      this.active = null;
      if (turn) this.emit('turnEnded', { id: turn });
      if (!this.closing) this.emit('failure', 'Antigravity process stopped');
    });

    createInterface({ input: this.child.stdout }).on('line', line => {
      let e;
      try { e = JSON.parse(line); } catch { return; }
      if (e.id !== undefined && !e.method && this.pending.has(e.id)) {
        const p = this.pending.get(e.id);
        this.pending.delete(e.id);
        clearTimeout(p.timer);
        e.error ? p.reject(Object.assign(new Error(e.error.message || 'ACP request failed'), { code: e.error.code, data: e.error.data })) : p.resolve(e.result);
        return;
      }
      if (e.id !== undefined && e.method === 'session/request_permission') return this.handlePermission(e.id, e.params || {});
      if (e.id !== undefined) return this.write({ jsonrpc: '2.0', id: e.id, error: { code: -32000, message: 'Request not supported in voice sessions.' } });
      if (e.method === 'session/update') this.handleUpdate(e.params || {});
    });

    const hello = await this.rpc('initialize', { protocolVersion: 1, clientCapabilities: {}, clientInfo: { name: 'violet_voice', title: 'Violet Agent', version: '1.0.0' } });
    this.clientVersion = hello?.agentInfo?.version ? `antigravity-acp ${hello.agentInfo.version}` : 'antigravity-acp';
    const session = await this.rpc('session/new', {
      cwd: this.root,
      mcpServers,
      ...(this.runtime.developerInstructions ? { _meta: { antigravity: { systemPrompt: { append: this.runtime.developerInstructions } } } } : {}),
    });
    this.thread = session?.sessionId;
    if (!this.thread) throw refuse('turn_failed', 'Antigravity did not create a session');

    this.availableModels = session?.models?.availableModels || [];
    for (const entry of this.availableModels) {
      if (!entry?.modelId) continue;
      const { base, effort } = splitModelId(entry.modelId);
      const item = this.catalog.get(base) || { id: base, efforts: new Map(), standalone: null };
      effort ? item.efforts.set(effort, entry.modelId) : (item.standalone = entry.modelId);
      this.catalog.set(base, item);
    }
    this.currentModelId = session?.models?.currentModelId || null;
    if (!this.runtime.modelPerTurn && this.runtime.model) {
      const resolved = this.resolveModelId(this.runtime.model, null, true);
      if (resolved && resolved !== this.currentModelId) {
        await this.rpc('session/set_model', { sessionId: this.thread, modelId: resolved });
        this.currentModelId = resolved;
      }
      this.selectedModel = this.runtime.model;
    } else if (this.currentModelId) {
      this.selectedModel = splitModelId(this.currentModelId).base;
    }
  }

  handlePermission(id, params) {
    const tc = params.toolCall || {}, args = tc.args || tc.rawInput || {}, opts = Array.isArray(params.options) ? params.options : [];
    const allowViolet = (tc.name === 'call_mcp_tool' || String(tc.title || '').startsWith('MCP Tool ')) && args.ServerName === 'violet';
    const chosen = allowViolet
      ? (opts.find(o => o.kind === 'allow_once' || o.kind === 'allow_always') || opts[0])
      : opts.find(o => o.kind === 'reject_once' || o.kind === 'reject_always');
    this.write({ jsonrpc: '2.0', id, result: { outcome: chosen ? { outcome: 'selected', optionId: chosen.optionId } : { outcome: 'cancelled' } } });
  }

  handleUpdate(params) {
    if (params.sessionId && params.sessionId !== this.thread) return;
    const u = params.update || {};
    if (u.sessionUpdate === 'agent_message_chunk' && u.content?.type === 'text' && u.content.text) {
      this.turnText += u.content.text;
      this.emit('textDelta', { delta: u.content.text, turnId: this.active, itemId: u.messageId || this.active });
    } else if (u.sessionUpdate === 'tool_call' || u.sessionUpdate === 'tool_call_update') {
      this.emit('toolActivity', u.sessionUpdate, u);
    }
  }

  resolveModelId(model, effort, fallback = false) {
    if (!model) return null;
    if (this.availableModels.some(m => m.modelId === model)) {
      if (!effort) return model;
      const entry = this.catalog.get(splitModelId(model).base);
      if (entry?.efforts.has(effort)) return entry.efforts.get(effort);
      if (entry && !entry.efforts.size) return model;
      if (!fallback) throw refuse('effort_unavailable', `${model} does not offer ${effort} thinking`);
      return model;
    }
    const entry = this.catalog.get(model);
    if (!entry) {
      if (fallback || !this.catalog.size) return effort ? `${model}-${effort}` : model;
      throw refuse('model_unavailable', `${model} is not available on this Google Antigravity account`);
    }
    if (effort) {
      if (entry.efforts.has(effort)) return entry.efforts.get(effort);
      if (!entry.efforts.size) return entry.standalone || model;
      if (!fallback) throw refuse('effort_unavailable', `${model} does not offer ${effort} thinking`);
    }
    return entry.standalone || entry.efforts.get('medium') || entry.efforts.get('high') || entry.efforts.values().next().value || model;
  }

  async submit(text, route) {
    if (this.ended) throw refuse('turn_failed', 'Antigravity process stopped');
    if (this.active) throw refuse('turn_in_progress', 'A turn is already in progress');
    if (this.runtime.modelPerTurn && !route?.model) throw refuse('model_required', 'Choose a Google Antigravity model on your Mac.');
    const requestedModel = route?.model || this.selectedModel, requestedEffort = route?.effort ?? null;
    const target = this.resolveModelId(requestedModel, requestedEffort, !this.runtime.modelPerTurn);
    if (target && target !== this.currentModelId) {
      try { await this.rpc('session/set_model', { sessionId: this.thread, modelId: target }); this.currentModelId = target; }
      catch (err) { throw refuse(classifyError(err), err.message); }
    }
    const turnId = `agy-turn-${++this.nextTurnSeq}`;
    this.active = turnId;
    this.turnText = '';
    this.turnRoutes.set(turnId, { model: requestedModel, effort: requestedEffort, serviceTier: 'default' });
    this.emit('turnCreated', { turnId });
    this.emit('route', { turnId, requested: requestedModel, effort: requestedEffort, serviceTier: 'default' });
    this.emit('configured', { turnId, configured: requestedModel, effort: requestedEffort });

    this.rpc('session/prompt', { sessionId: this.thread, prompt: [{ type: 'text', text }] }, 300000)
      .then(res => {
        if (this.turnText) this.emit('message', this.turnText, 'final_answer', turnId);
        this.finishTurn(turnId, res?.stopReason === 'cancelled' ? 'interrupted' : 'completed', null);
      })
      .catch(err => this.finishTurn(turnId, 'failed', { message: err.message || 'Antigravity turn failed', code: classifyError(err) }));
    return { turn: { id: turnId } };
  }

  finishTurn(turnId, status, error) {
    this.endedTurns.add(turnId);
    if (this.endedTurns.size > 100) this.endedTurns.delete(this.endedTurns.values().next().value);
    if (this.active === turnId) this.active = null;
    const turn = { id: turnId, status, error };
    this.emit('turnEnded', turn);
    if (!this.switchingTurns.delete(turnId)) this.emit('done', turn);
  }

  async interruptForModelSwitch() {
    if (!this.active || !this.thread) return {};
    this.switchingTurns.add(this.active);
    this.write({ jsonrpc: '2.0', method: 'session/cancel', params: { sessionId: this.thread } });
    return {};
  }

  write(obj) { if (this.child && !this.ended) this.child.stdin.write(JSON.stringify(obj) + '\n'); }

  rpc(method, params, timeoutMs = 60000) {
    if (!this.child || this.ended) return Promise.reject(new Error('Antigravity process stopped'));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { this.pending.delete(id); reject(new Error(`Antigravity RPC timeout: ${method}`)); }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.write({ jsonrpc: '2.0', id, method, params });
    });
  }

  close() {
    this.closing = true;
    try { this.mcpServer?.close(); } catch {}
    this.mcpServer = null;
    if (this.child && !this.ended) try { this.child.kill('SIGTERM'); } catch {}
  }

  async closeConfirmed(timeoutMs = 3000) {
    this.close();
    if (!this.child || this.ended) return true;
    return new Promise(resolve => {
      const timer = setTimeout(() => { try { this.child.kill('SIGKILL'); } catch {} resolve(this.ended); }, timeoutMs);
      this.child.once('exit', () => { clearTimeout(timer); resolve(true); });
    });
  }
}
