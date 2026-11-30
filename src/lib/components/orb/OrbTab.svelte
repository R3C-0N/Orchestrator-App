<!--
  Onglet « Orbe » (J20 étape B, décision 29) : la grande vue des fichiers vus
  par les Claude de la conversation suivie (règle : `orbScope` de
  `state/orb.ts`). En-tête : titre de la conversation suivie et légende des
  agents (couleur de leur pastille). Un clic sur un nœud ouvre sa fiche
  (`OrbFileCard`, panneau latéral) ; Échap la ferme (géré par l'app). Le rendu
  3D est chargé à l'ouverture (import dynamique de `three`) ; sans WebGL, une
  liste des fichiers le remplace (même fiche au clic).
-->
<script lang="ts">
  import type { AgentRef, GraphLink, GraphNode } from "../../graph/feed";
  import type { RecordedFeed } from "../../graph/record";
  import { fileCard, type FileCard } from "../../state/orb";
  import { loadOrb, type OrbModule } from "./lazy";
  import OrbFileCard from "./OrbFileCard.svelte";

  let {
    feed,
    label,
    title,
    busy = false,
    shown = true,
    notice = null,
    selected = $bindable(null),
    onaction,
  }: {
    /** Flux de la conversation suivie, `null` : aucune (sélecteur, amélioration). */
    feed: RecordedFeed | null;
    /** Nom de la conversation suivie (celui de son onglet). */
    label: string;
    /** Chemin de son dossier. */
    title: string;
    busy?: boolean;
    /** Onglet affiché (sinon gardé monté, caché et en pause). */
    shown?: boolean;
    /** Message bref (chemin copié, ouverture refusée). */
    notice?: string | null;
    /** Nœud dont la fiche est ouverte. */
    selected?: string | null;
    onaction: (mode: "open" | "reveal" | "copy", card: FileCard) => void;
  } = $props();

  let mod: OrbModule | null = $state.raw(null);
  let failed = $state(false);
  loadOrb().then(
    (m) => (mod = m),
    (err) => {
      console.warn("orbe : chargement impossible", err);
      failed = true;
    },
  );

  // Vue du flux pour l'en-tête, la fiche et la liste de repli, relue au plus une fois par image.
  let agents: AgentRef[] = $state.raw([]);
  let ended: ReadonlySet<string> = $state.raw(new Set());
  let nodes: ReadonlyMap<string, GraphNode> = $state.raw(new Map());
  let links: readonly GraphLink[] = $state.raw([]);
  let rev = $state(0);

  // Onglet caché : rien n'est relu (relecture complète quand il revient).
  $effect(() => {
    const f = shown ? feed : null;
    if (!shown && feed) return;
    let raf = 0;
    const read = () => {
      raf = 0;
      if (!f) {
        agents = [];
        nodes = new Map();
        links = [];
        ended = new Set();
        return;
      }
      const s = f.snapshot();
      agents = s.agents;
      nodes = new Map(s.nodes.map((n) => [n.id, n]));
      links = s.links;
      ended = new Set(s.agents.filter((a) => f.isEnded(a.id)).map((a) => a.id));
      rev = f.revision;
    };
    const later = () => {
      if (!raf) raf = requestAnimationFrame(read);
    };
    read();
    if (!f) return;
    const off1 = f.subscribe(later);
    const off2 = f.onChange(later);
    return () => {
      off1();
      off2();
      if (raf) cancelAnimationFrame(raf);
    };
  });

  // Flux changé (autre conversation suivie) : la fiche d'un nœud absent se ferme.
  $effect(() => {
    if (selected !== null && !nodes.has(selected)) selected = null;
  });

  const card: FileCard | null = $derived.by(() => {
    void rev;
    const n = selected !== null ? nodes.get(selected) : undefined;
    return n && feed ? fileCard(n, feed, links, nodes) : null;
  });

  const fileCount = $derived([...nodes.values()].filter((n) => n.kind === "file").length);
  const searchCount = $derived(nodes.size - fileCount);
  /** Liste de repli (sans WebGL) : fichiers puis recherches, par chemin. */
  const listed = $derived(
    [...nodes.values()].sort((a, b) => (a.kind === b.kind ? a.path.localeCompare(b.path) : a.kind === "file" ? -1 : 1)).slice(0, 500),
  );
</script>

<section class="orb-tab" class:hidden={!shown} data-testid="orb-tab" data-nodes={nodes.size} aria-label="Orbe des fichiers vus">
  <header class="head">
    <div class="who">
      <span class="dim">Orbe ·</span>
      <span class="conv" data-testid="orb-title" {title}>{label}</span>
      {#if busy}<span class="busy" aria-label="tour en cours" title="Les Claude travaillent"></span>{/if}
      <span class="dim stats" data-testid="orb-stats">{fileCount} fichier{fileCount > 1 ? "s" : ""} · {searchCount} recherche{searchCount > 1 ? "s" : ""}</span>
    </div>
    {#if notice}
      <span class="notice" role="status" data-testid="orb-notice">{notice}</span>
    {/if}
    <ul class="legend" data-testid="orb-legend" aria-label="Agents">
      {#each agents as a (a.id)}
        <li class:ended={ended.has(a.id)} title={ended.has(a.id) ? `${a.label} (terminé)` : a.label}>
          <span class="dot" style:background={a.color} aria-hidden="true"></span>{a.label}
        </li>
      {/each}
    </ul>
  </header>
  <div class="body">
  <div class="stage">
    {#if !feed}
      <div class="empty dim" data-testid="orb-empty">Aucune conversation à montrer : ouvrez un projet dans un onglet.</div>
    {:else if failed}
      <div class="fallback" data-testid="orb-fallback">
        <p class="dim">Rendu 3D indisponible : liste des fichiers vus.</p>
        <ul>
          {#each listed as n (n.id)}
            <li><button type="button" data-node={n.id} onclick={() => (selected = n.id)}>{n.path}</button></li>
          {/each}
        </ul>
      </div>
    {:else if mod}
      <mod.default
        {feed}
        size="full"
        paused={!shown}
        label="Orbe des fichiers vus par les agents de {label}"
        onNodeClick={(n: GraphNode) => (selected = n.id)}
        onerror={() => (failed = true)}
      />
      {#if nodes.size === 0}
        <div class="hint dim">Aucun fichier vu pour l'instant dans cette conversation.</div>
      {/if}
    {:else}
      <div class="empty dim">Chargement de l'orbe…</div>
    {/if}
  </div>
  {#if card}
    <OrbFileCard {card} onclose={() => (selected = null)} {onaction} />
  {/if}
  </div>
</section>

<style>
  .orb-tab {
    position: absolute;
    inset: 0;
    z-index: 4;
    display: flex;
    flex-direction: column;
    background: #0c0722;
  }
  .orb-tab.hidden {
    display: none;
  }
  .head {
    flex: 0 0 auto;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 18px;
    padding: 6px 12px;
    background: var(--bar);
    border-bottom: 1px solid var(--rule);
    font-size: 12px;
    color: var(--fg);
  }
  .who {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .conv {
    color: var(--strong);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .stats {
    margin-left: 8px;
  }
  .busy {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--accent);
  }
  .notice {
    color: var(--warn);
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    margin: 0;
    padding: 0;
    list-style: none;
    min-width: 0;
  }
  .legend li {
    display: flex;
    align-items: center;
    gap: 5px;
    max-width: 220px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .legend li.ended {
    opacity: 0.5;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex: 0 0 auto;
  }
  /* La fiche est à côté de la vue (qui se redimensionne), pas par-dessus. */
  .body {
    flex: 1 1 auto;
    min-height: 0;
    display: flex;
  }
  .stage {
    position: relative;
    flex: 1 1 auto;
    min-width: 0;
  }
  .empty,
  .hint {
    position: absolute;
    left: 0;
    right: 0;
    top: 45%;
    text-align: center;
    pointer-events: none;
  }
  .empty {
    color: #b9a8ff;
  }
  .hint {
    top: auto;
    bottom: 16px;
    color: #b9a8ff;
  }
  .fallback {
    position: absolute;
    inset: 0;
    overflow-y: auto;
    padding: 12px 16px;
    color: var(--fg);
    background: var(--bg);
  }
  .fallback ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .fallback button {
    border: 0;
    background: transparent;
    color: var(--code);
    font: 12px ui-monospace, "Cascadia Mono", Consolas, monospace;
    cursor: pointer;
    padding: 1px 0;
    text-align: left;
  }
  .fallback button:hover {
    text-decoration: underline;
  }
  .dim {
    color: var(--dim);
  }
</style>
