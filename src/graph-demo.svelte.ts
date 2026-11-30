// Page de démonstration de l'orbe (`npm run demo:graph`) : vue agrandie,
// petite orbe dans un coin, réglages et légende. Non incluse dans le build
// de l'application (seul `index.html` y entre).
//
// Paramètres d'URL : `nodes` (fichiers connus au départ), `universe` (taille
// minimale de l'arborescence), `agents`, `speed`, `seed`, `bloom`,
// `bare=1` (sans panneau, pour les captures), `warm=<ms>` (avance le flux
// avant l'affichage).

import { mount } from "svelte";
import { FakeFeed } from "./lib/graph3d/fakeFeed";
import { DEFAULT_BLOOM, OrbView } from "./lib/graph3d/engine";
import Orb from "./lib/graph3d/Orb.svelte";

const q = new URLSearchParams(location.search);
const num = (k: string, d: number) => {
  const v = Number(q.get(k));
  return q.has(k) && Number.isFinite(v) ? v : d;
};

const cfg = {
  nodes: num("nodes", 40),
  universe: num("universe", 0),
  agents: num("agents", 4),
  speed: num("speed", 1),
  seed: num("seed", 7),
  bloom: num("bloom", DEFAULT_BLOOM),
  warm: num("warm", 0),
};
if (q.get("bare") === "1") document.body.classList.add("bare");

const byId = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const stage = byId("stage");
const miniHost = byId("mini");
const speed = byId<HTMLInputElement>("speed");
const agents = byId<HTMLInputElement>("agents");
const bloom = byId<HTMLInputElement>("bloom");
const pauseBtn = byId<HTMLButtonElement>("pause");
const resetBtn = byId<HTMLButtonElement>("reset");
const legend = byId("legend");
const stats = byId("stats");
const selected = byId("selected");

speed.value = String(cfg.speed);
agents.value = String(cfg.agents);
bloom.value = String(cfg.bloom);

let paused = false;
let feed = makeFeed();
const view = new OrbView(stage, {
  size: "full",
  bloom: cfg.bloom,
  onNodeClick: (n) => {
    selected.textContent = n.kind === "search" ? `recherche : ${n.path}` : n.path;
  },
});
view.setFeed(feed);
// Props réactives : la petite orbe suit flux, halo et pause sans être remontée.
const mini = $state<{ feed: FakeFeed; size: "mini"; bloom: number; paused: boolean }>({ feed, size: "mini", bloom: cfg.bloom, paused: false });
mount(Orb, { target: miniHost, props: mini });
feed.start();

function makeFeed(): FakeFeed {
  const f = new FakeFeed({
    seed: cfg.seed,
    agents: Number(agents.value),
    speed: Number(speed.value),
    initialNodes: cfg.nodes,
    universe: Math.max(cfg.universe, cfg.nodes + 60),
  });
  if (cfg.warm > 0) f.step(cfg.warm);
  return f;
}

function sync(): void {
  byId("speedOut").textContent = `× ${Number(speed.value).toFixed(2).replace(/\.?0+$/, "")}`;
  byId("agentsOut").textContent = agents.value;
  byId("bloomOut").textContent = Number(bloom.value).toFixed(2);
}
sync();

speed.addEventListener("input", () => {
  feed.setSpeed(Number(speed.value));
  sync();
});
agents.addEventListener("input", () => {
  feed.setAgentCount(Number(agents.value));
  sync();
});
bloom.addEventListener("input", () => {
  view.setBloom(Number(bloom.value));
  mini.bloom = Number(bloom.value);
  sync();
});
pauseBtn.addEventListener("click", () => {
  paused = !paused;
  pauseBtn.textContent = paused ? "Reprendre" : "Pause";
  if (paused) feed.stop();
  else feed.start();
  view.setPaused(paused);
  mini.paused = paused;
});
resetBtn.addEventListener("click", () => {
  feed.stop();
  feed = makeFeed();
  view.setFeed(feed);
  mini.feed = feed;
  selected.textContent = "";
  if (!paused) feed.start();
});

function refresh(): void {
  const list = feed.activeAgents();
  const html = list
    .map((a) => `<li><span class="dot" style="color:${a.color}"></span><span>${escapeHtml(a.label)}</span></li>`)
    .join("");
  if (legend.innerHTML !== html) legend.innerHTML = html;
  const s = view.stats;
  stats.textContent = `${s.fps} i/s · ${s.frameMs} ms CPU · ${s.nodes} nœuds · ${s.links} liens · ${s.agents} agents · ${s.visits} visites`;
}
setInterval(refresh, 500);
refresh();

function escapeHtml(s: string): string {
  return s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
}

// Accès pour les mesures automatisées (Playwright).
(window as unknown as { __orb: unknown }).__orb = {
  view,
  get feed() {
    return feed;
  },
};
