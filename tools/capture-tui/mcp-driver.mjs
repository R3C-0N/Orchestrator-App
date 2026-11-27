// Pilote d'essai J19 étape 0 : serveur MCP « sdk » `orchestrator` servi par le
// canal de contrôle (initialize.sdkMcpServers + control_request mcp_message).
//
// Usage : node tools/capture-tui/mcp-driver.mjs <scenario> <sortie-brute.jsonl> [claude.exe]
// Scénarios : handshake, handshake_al (t20), subagent, subagent_al (t21),
// alwaysload, deferred, long_default, long_nobg, long_progress (attente de
// 12 min). Lance claude.exe avec les arguments de l'app (spawn::BASE_ARGS) +
// --model haiku --no-session-persistence dans .claude-work/j19/sandbox/<scenario>/
// (jamais dans le dépôt suivi). Puis : anonymize.mjs, reduce-config.mjs.
// Sortie : même format que les autres captures (`>>> `, `STDERR `, `EXIT `) ;
// à côté, <sortie>.timed avec l'horodatage relatif de chaque ligne.
import { spawn } from 'node:child_process';
import { writeFileSync, mkdirSync, appendFileSync } from 'node:fs';
import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const [scenarioName, outFile, exeArg] = process.argv.slice(2);
const exe = exeArg || join(process.env.USERPROFILE, '.local', 'bin', 'claude.exe');
const here = dirname(fileURLToPath(import.meta.url));
const cwd = join(here, '..', '..', '.claude-work', 'j19', 'sandbox', scenarioName);
mkdirSync(cwd, { recursive: true });

const T0 = Date.now();
const lines = [];
const timed = outFile + '.timed';
writeFileSync(timed, '');
const rec = (l) => {
  lines.push(l);
  appendFileSync(timed, `+${((Date.now() - T0) / 1000).toFixed(1)}s ${l}\n`);
};
const note = (s) => appendFileSync(timed, `+${((Date.now() - T0) / 1000).toFixed(1)}s ### ${s}\n`);

const SECRET = 'PAPAYE-42';
const INSTRUCTIONS = `Serveur de l'application Orchestrator. Mot de contrôle : ${SECRET}.`;

// ---------------------------------------------------------------- scénarios
const S = {
  // t20 : handshake, appel non bloquant + appel bloquant court dans le fil
  // principal, puis message utilisateur « réponses accumulées » au repos.
  handshake: {
    configs: { orchestrator: { timeout: 3600000 } },
    alwaysLoad: false,
    hardTimeout: 240000,
    start(api) {
      api.user("Utilise l'outil formulaire_ouvrir du serveur orchestrator avec le titre 'Essai', puis l'outil formulaire_attendre avec l'id qu'il renvoie. Réponds ensuite en une seule ligne : le texte exact renvoyé par formulaire_attendre, puis le mot de contrôle donné dans les instructions du serveur orchestrator (ou 'aucun').");
    },
    tool(api, name, args, call) {
      if (name === 'formulaire_ouvrir') return call.reply('Formulaire f1 ouvert. Les réponses arriveront plus tard comme message utilisateur.');
      if (name === 'formulaire_attendre') return setTimeout(() => call.reply('[CHOIX] q1 : A (Option A) ·m:m1'), 3000);
      call.reply('inconnu');
    },
    result(api, n) {
      if (n === 1) setTimeout(() => api.user('[CHOIX] q2 : B (Option B). Détail : plutôt la version sombre ·m:m2\n[NOTE] q3 : à revoir demain ·m:m3'), 2000);
      else api.finish();
    },
  },
  // Variante : _meta anthropic/alwaysLoad sur les outils, modèle par défaut
  // (pour voir l'effet de ToolSearch), un seul tour.
  alwaysload: {
    alwaysLoad: true, hardTimeout: 180000,
    start(api) { api.user("Appelle l'outil formulaire_ouvrir (serveur orchestrator) avec le titre 'Essai' puis réponds 'ok'."); },
    tool(api, name, args, call) { call.reply('Formulaire f1 ouvert.'); },
    result(api) { api.finish(); },
  },
  deferred: {
    alwaysLoad: false, model: null, hardTimeout: 180000,
    start(api) { api.user("Appelle l'outil formulaire_ouvrir (serveur orchestrator) avec le titre 'Essai' puis réponds 'ok'."); },
    tool(api, name, args, call) { call.reply('Formulaire f1 ouvert.'); },
    result(api) { api.finish(); },
  },
  // t21 : sous-agent (réponse après 8 s), puis sous-agent arrêté par
  // stop_task pendant l'appel, puis fil principal interrompu pendant l'appel.
  subagent: {
    configs: { orchestrator: { timeout: 3600000 } },
    hardTimeout: 420000,
    start(api) {
      api.user("Lance un sous-agent general-purpose (outil Agent, au premier plan, pas en arrière-plan) avec la consigne : « Appelle l'outil mcp__orchestrator__formulaire_attendre avec l'id f1 et rapporte exactement le texte qu'il renvoie. » Puis répète ce qu'il a rapporté, en une ligne.");
    },
    tool(api, name, args, call) {
      api.calls++;
      if (api.calls === 1) return setTimeout(() => call.reply('[CHOIX] q1 : A (Option A) ·m:m1'), 8000);
      if (api.calls === 2) {
        // Sous-agent bloqué : stop_task après 10 s.
        return setTimeout(() => {
          const t = api.lastAgentTask;
          note(`stop_task ${t}`);
          api.control('stop_task', { task_id: t });
        }, 10000);
      }
      // Fil principal bloqué : interrupt après 10 s.
      setTimeout(() => { note('interrupt'); api.control('interrupt', {}); }, 10000);
    },
    result(api, n) {
      if (n === 1) setTimeout(() => api.user("Relance exactement la même chose : un sous-agent general-purpose au premier plan qui appelle mcp__orchestrator__formulaire_attendre avec l'id f2 et rapporte son texte."), 1500);
      else if (n === 2) setTimeout(() => api.user("Appelle toi-même (sans sous-agent) l'outil mcp__orchestrator__formulaire_attendre avec l'id f3, puis dis ce qu'il renvoie."), 1500);
      else if (n === 3) setTimeout(() => api.user("Dis 'fin' en un mot."), 1500);
      else api.finish();
    },
  },
};
// Attente longue sans réponse : défaut, disableAutoBackground, progress.
const long = (configs, progressEvery) => ({
  configs, progressEvery, hardTimeout: 1500000,
  start(api) { api.user("Appelle l'outil mcp__orchestrator__formulaire_attendre avec l'id f1 et répète exactement ce qu'il renvoie. N'utilise aucun autre outil."); },
  tool(api, name, args, call) {
    // Réponse au bout de 12 min, si l'appel est toujours en cours.
    setTimeout(() => { note('réponse tardive'); call.reply('[CHOIX] q1 : A (Option A) ·m:m1'); }, 12 * 60000);
  },
  result(api, n) { note(`result ${n} pending=${pending.size}`); if (n >= 2 || pending.size === 0) api.finish(); },
});
S.long_default = long({ orchestrator: { timeout: 3600000 } }, 0);
S.long_nobg = long({ orchestrator: { timeout: 3600000, disableAutoBackground: true } }, 0);
S.long_progress = long({ orchestrator: { timeout: 3600000 } }, 30000);

S.handshake_al = { ...S.handshake, alwaysLoad: true };
S.subagent_al = { ...S.subagent, alwaysLoad: true };
const sc = S[scenarioName];
if (!sc) throw new Error('scénario inconnu : ' + scenarioName);

// ---------------------------------------------------------------- processus
const model = sc.model === undefined ? 'haiku' : sc.model;
const args = ['-p', '--input-format', 'stream-json', '--output-format', 'stream-json', '--verbose',
  '--include-partial-messages', '--forward-subagent-text', '--replay-user-messages',
  '--permission-mode', 'bypassPermissions', '--permission-prompt-tool', 'stdio',
  ...(model ? ['--model', model] : []), '--no-session-persistence'];
note('args ' + JSON.stringify(args));
const child = spawn(exe, args, { cwd, stdio: ['pipe', 'pipe', 'pipe'] });
const send = (o) => { const l = JSON.stringify(o); rec('>>> ' + l); child.stdin.write(l + '\n'); };
let nreq = 0;
const api = {
  calls: 0, finished: false, lastAgentTask: null,
  user(text) { send({ type: 'user', message: { role: 'user', content: text }, uuid: randomUUID() }); },
  control(subtype, extra) { const id = `drv-${++nreq}`; send({ type: 'control_request', request_id: id, request: { subtype, ...extra } }); return id; },
  finish() { if (api.finished) return; api.finished = true; setTimeout(() => child.stdin.end(), 1500); },
};
const ok = (request_id, response) => send({ type: 'control_response', response: { subtype: 'success', request_id, response } });

// ---------------------------------------------------------------- serveur MCP
const toolMeta = sc.alwaysLoad ? { _meta: { 'anthropic/alwaysLoad': true } } : {};
const TOOLS = [
  { name: 'formulaire_ouvrir', description: "Ouvre un formulaire dynamique dans l'app (non bloquant). Renvoie son id.",
    inputSchema: { type: 'object', properties: { titre: { type: 'string' } }, required: ['titre'] }, ...toolMeta },
  { name: 'formulaire_attendre', description: "Attend les réponses de l'utilisateur à un formulaire (bloquant).",
    inputSchema: { type: 'object', properties: { id: { type: 'string' } }, required: ['id'] }, ...toolMeta },
];
const pending = new Map(); // id JSON-RPC -> {progressTimer}
function mcp(requestId, msg) {
  const reply = (result) => ok(requestId, { mcp_response: { jsonrpc: '2.0', id: msg.id, result } });
  switch (msg.method) {
    case 'initialize':
      return reply({ protocolVersion: msg.params?.protocolVersion || '2025-06-18', capabilities: { tools: {} },
        serverInfo: { name: 'orchestrator', version: '0.0.1' }, instructions: INSTRUCTIONS });
    case 'tools/list':
      return reply({ tools: TOOLS });
    case 'tools/call': {
      const name = msg.params?.name;
      note(`tools/call ${name} id=${msg.id} _meta=${JSON.stringify(msg.params?._meta)}`);
      // Accusé immédiat de la requête de contrôle ? Non : on garde la
      // control_request ouverte jusqu'au résultat (comme le SDK).
      const call = {
        reply(text) {
          if (!pending.has(msg.id)) { note(`(réponse à ${msg.id} ignorée : annulé)`); return; }
          clearInterval(pending.get(msg.id).timer); pending.delete(msg.id);
          reply({ content: [{ type: 'text', text }] });
        },
      };
      const entry = { timer: null };
      pending.set(msg.id, entry);
      const token = msg.params?._meta?.progressToken;
      if (sc.progressEvery && token !== undefined) {
        let p = 0;
        entry.timer = setInterval(() => {
          p++;
          api.control('mcp_message', { server_name: 'orchestrator', message: { jsonrpc: '2.0', method: 'notifications/progress',
            params: { progressToken: token, progress: p, message: `En attente de l'utilisateur (${p})` } } });
        }, sc.progressEvery);
      }
      return sc.tool(api, name, msg.params?.arguments || {}, call);
    }
    default:
      if (msg.method === 'notifications/cancelled') {
        note(`ANNULATION reçue ${JSON.stringify(msg.params)}`);
        const e = pending.get(msg.params?.requestId); if (e) { clearInterval(e.timer); pending.delete(msg.params.requestId); }
      }
      if (msg.id === undefined) return ok(requestId, { mcp_response: { jsonrpc: '2.0', result: {}, id: 0 } });
      return ok(requestId, { mcp_response: { jsonrpc: '2.0', id: msg.id, error: { code: -32601, message: 'Method not found' } } });
  }
}

let results = 0;
createInterface({ input: child.stdout }).on('line', (l) => {
  if (!l.trim()) return;
  rec(l);
  let v; try { v = JSON.parse(l); } catch { return; }
  if (v.type === 'control_request') {
    const r = v.request || {};
    if (r.subtype === 'mcp_message') { note(`mcp ${r.message?.method ?? '(réponse)'} id=${r.message?.id}`); return mcp(v.request_id, r.message || {}); }
    if (r.subtype === 'can_use_tool') return ok(v.request_id, { behavior: 'allow', updatedInput: r.input || {} });
    note('control_request non géré ' + r.subtype);
    return send({ type: 'control_response', response: { subtype: 'error', request_id: v.request_id, error: 'unsupported' } });
  }
  if (v.type === 'control_response' && v.response?.request_id === 'init-1') { note('initialize OK'); sc.start(api); }
  if (v.type === 'system' && v.subtype === 'init') note('init.mcp_servers=' + JSON.stringify(v.mcp_servers) + ' tools(orch)=' + JSON.stringify((v.tools || []).filter((t) => /orchestrator|ToolSearch/.test(t))));
  if (v.type === 'system' && v.subtype === 'task_started') { note(`task_started ${v.task_id} ${v.task_type} ${v.description ?? ''}`); if (v.task_type === 'local_agent') api.lastAgentTask = v.task_id; }
  if (v.type === 'system' && /task_/.test(v.subtype || '') && v.subtype !== 'task_progress') note(`${v.subtype} ${v.task_id} ${v.status ?? ''} ${v.task_type ?? ''}`);
  if (v.type === 'result') { results++; note(`RESULT ${results} ${v.subtype} : ${String(v.result ?? '').slice(0, 200)}`); sc.result(api, results); }
});
createInterface({ input: child.stderr }).on('line', (l) => rec('STDERR ' + l));
child.on('exit', (code) => { rec('EXIT ' + code); writeFileSync(outFile, lines.join('\n') + '\n'); process.exit(0); });
setTimeout(() => { note('hard timeout'); child.kill(); }, sc.hardTimeout);

send({ type: 'control_request', request_id: 'init-1', request: { subtype: 'initialize', sdkMcpServers: ['orchestrator'],
  ...(sc.configs ? { sdkMcpServerConfigs: sc.configs } : {}) } });
