// Réduit une capture anonymisée pour ne rien garder de la configuration de la
// machine (même traitement que t19) : serveurs MCP neutres (mcp-a, mcp-b) +
// `orchestrator`, outils mcp__* retirés sauf mcp__orchestrator__*, skills et
// plugins vidés, commandes réduites à clear/compact/init, agents à
// Explore/general-purpose, sorties des hooks SessionStart retirées.
// Usage : node tools/capture-tui/reduce-config.mjs <entree-anonymisee> <sortie>
import { readFileSync, writeFileSync } from 'node:fs';
const [inp, out] = process.argv.slice(2);
const KEEP_CMDS = ['clear', 'compact', 'init'];
const KEEP_AGENTS = ['Explore', 'general-purpose'];
const MCP = (orch) => [{ name: 'mcp-a', status: 'connected', source: 'user' }, { name: 'mcp-b', status: 'failed', source: 'user' }, ...orch];
const HOOK = '(sortie du hook retirée)';
const lines = readFileSync(inp, 'utf8').split(/\r?\n/);
if (lines.at(-1) === '') lines.pop();
const res = lines.map((l) => {
  let p = '';
  for (const x of ['>>> ', 'STDERR ', 'EXIT ']) if (l.startsWith(x)) { p = x; break; }
  if (p === 'STDERR ' || p === 'EXIT ') return l;
  let v; try { v = JSON.parse(l.slice(p.length)); } catch { return l; }
  const cmds = (a) => (a || []).filter((c) => KEEP_CMDS.includes(typeof c === 'string' ? c : c.name));
  if (v.type === 'system' && v.subtype === 'init') {
    v.mcp_servers = MCP((v.mcp_servers || []).filter((s) => s.name === 'orchestrator'));
    v.tools = (v.tools || []).filter((t) => !t.startsWith('mcp__') || t.startsWith('mcp__orchestrator__'));
    v.slash_commands = cmds(v.slash_commands);
    if (v.terminal_slash_commands) v.terminal_slash_commands = cmds(v.terminal_slash_commands);
    v.agents = (v.agents || []).filter((a) => KEEP_AGENTS.includes(a));
    v.skills = []; v.plugins = [];
  }
  if (v.type === 'system' && v.subtype === 'commands_changed') v.commands = cmds(v.commands);
  if (v.type === 'system' && /^hook_/.test(v.subtype || '') && v.hook_event === 'SessionStart') {
    for (const k of ['stdout', 'output']) if (v[k]) v[k] = HOOK;
  }
  if (v.type === 'control_response' && v.response?.response?.commands) {
    const r = v.response.response;
    r.commands = cmds(r.commands);
    r.agents = (r.agents || []).filter((a) => KEEP_AGENTS.includes(a.name));
  }
  const nv = JSON.stringify(v);
  return nv === JSON.stringify(JSON.parse(l.slice(p.length))) ? l : p + nv;
});
writeFileSync(out, res.join('\n') + '\n');
