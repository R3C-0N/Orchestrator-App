<script lang="ts">
  // Aperçu global (maquette « aperçu A · cartes », 2026-11-30) : une carte
  // par onglet, dans l'ordre de la barre. En-tête de la carte : pastille
  // d'état, nom, état en clair, chemin et nombre de lignes ; un filet (barre
  // indéterminée pendant un tour, jaune en attente) ; la dernière demande
  // (`❯`) et l'activité (`└`) ; en pied, un carré de couleur par agent actif
  // (cerclé de jaune s'il attend une réponse) et le nombre de terminés. Au
  // survol, les agents actifs se déplient sous la carte. Un clic ouvre
  // l'onglet. Modèle : `state/overview.ts`.
  import { overviewSummary, type OverviewCard } from "../state/overview";

  let { cards, onopen }: { cards: OverviewCard[]; onopen: (id: number) => void } = $props();

  const summary = $derived(overviewSummary(cards));
  const DOT = { running: "●", waiting: "◆", idle: "○" } as const;
</script>

<section class="overview" data-testid="overview" aria-label="Aperçu global">
  <header>
    <span class="title">── aperçu ──</span>
    <span class="summary" data-testid="overview-summary">{summary}</span>
    <span class="fill"></span>
    <span class="hint">clic sur un projet pour l'ouvrir · Échap pour revenir</span>
  </header>
  <div class="grid">
    {#each cards as c (c.id)}
      <div class="card-wrap">
        <button
          type="button"
          class="card {c.state}"
          data-testid="overview-card"
          data-state={c.state}
          aria-label="Ouvrir {c.name}"
          onclick={() => onopen(c.id)}
        >
          <span class="head">
            <span class="line1">
              <span class="dot {c.state}">{DOT[c.state]}</span>
              <span class="name">{c.name}</span>
              <span class="state {c.state}">{c.stateLabel}</span>
            </span>
            <span class="path">{c.path !== c.name ? `${c.path} · ` : ""}{c.lines}</span>
          </span>
          <span class="track {c.state}" aria-hidden="true">
            {#if c.state === "running"}<span class="indet"></span>{/if}
          </span>
          <span class="body">
            <span class="prompt"><span class="glyph">❯</span><span class="text">{c.prompt || "—"}</span></span>
            <span class="activity {c.state}">└ {c.activity}</span>
          </span>
          <span class="foot">
            {#each c.active as a (a.key)}
              <span class="sq" class:waiting={a.waiting} style:background={a.color} title="{a.title} · {a.waiting ? 'en attente' : 'en cours'}"
              ></span>
            {/each}
            {#if c.active.length === 0}
              <span class="none">aucun agent actif</span>
            {/if}
            <span class="fill"></span>
            <span class="done">{c.done} terminé{c.done > 1 ? "s" : ""}</span>
          </span>
        </button>
        {#if c.active.length > 0}
          <div class="drop" aria-hidden="true">
            {#each c.active as a, i (a.key)}
              <div class="mini" class:waiting={a.waiting} style:--i={i}>
                <div class="mini-head">
                  <span class="sq" class:waiting={a.waiting} style:background={a.color}></span>
                  <span class="mini-name">{a.name}</span>
                  <span class="mini-title">{a.title}</span>
                </div>
                <div class="mini-doing" class:waiting={a.waiting}>└ {a.doing}</div>
              </div>
            {/each}
          </div>
        {/if}
      </div>
    {/each}
  </div>
</section>

<style>
  .overview {
    position: absolute;
    inset: 0;
    z-index: 5;
    overflow: auto;
    padding: 18px 20px;
    display: flex;
    flex-direction: column;
    gap: 16px;
    background: var(--bg);
    color: var(--fg);
  }
  header {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: 8px 16px;
  }
  .title {
    color: var(--strong);
    font-weight: 700;
  }
  .summary {
    color: var(--muted);
  }
  .fill {
    flex: 1 1 auto;
  }
  .hint {
    color: var(--dim);
    font-size: 12px;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 420px), 1fr));
    grid-auto-rows: 1fr;
    gap: 14px;
    /* Place pour les agents dépliés sous la dernière rangée. */
    padding-bottom: 120px;
  }
  .card-wrap {
    position: relative;
  }
  .card-wrap:hover,
  .card-wrap:focus-within {
    z-index: 20;
  }
  .card {
    position: relative;
    z-index: 2;
    width: 100%;
    height: 100%;
    display: flex;
    flex-direction: column;
    padding: 0;
    border: 1px solid var(--rule);
    border-radius: 10px;
    background: var(--surface);
    color: var(--fg);
    font: inherit;
    text-align: left;
    cursor: pointer;
    overflow: hidden;
  }
  .card.waiting {
    border-color: var(--warn);
  }
  .card:focus-visible {
    outline: 1px solid var(--accent);
    outline-offset: 2px;
  }
  .head {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 12px 16px 10px;
  }
  .line1 {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .dot.running {
    background: var(--accent-grad);
    background-clip: text;
    -webkit-background-clip: text;
    color: transparent;
  }
  .dot.waiting {
    color: var(--warn);
  }
  .dot.idle {
    color: var(--dim);
  }
  .name {
    flex: 1 1 auto;
    min-width: 0;
    color: var(--strong);
    font-weight: 700;
    font-size: 15px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .state {
    flex: 0 0 auto;
    padding: 1px 8px;
    border: 1px solid currentColor;
    border-radius: 10px;
    font-size: 11px;
    color: var(--dim);
  }
  .state.running {
    color: var(--accent);
  }
  .state.waiting {
    color: var(--warn);
  }
  .path {
    padding-left: 18px;
    font-size: 12px;
    color: var(--dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .track {
    display: block;
    position: relative;
    height: 2px;
    background: var(--rule);
    overflow: hidden;
  }
  .track.waiting {
    background: var(--warn);
  }
  .indet {
    position: absolute;
    top: 0;
    bottom: 0;
    left: 0;
    width: 35%;
    background: var(--accent-grad);
    animation: indet 1.4s ease-in-out infinite;
  }
  @keyframes indet {
    0% {
      left: -35%;
    }
    100% {
      left: 100%;
    }
  }
  .body {
    flex: 1 1 auto;
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 12px 16px;
    min-width: 0;
  }
  .prompt {
    display: flex;
    gap: 8px;
    min-width: 0;
  }
  .glyph {
    background: var(--accent-grad);
    background-clip: text;
    -webkit-background-clip: text;
    color: transparent;
  }
  .prompt .text {
    color: var(--strong);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .activity {
    padding-left: 18px;
    color: var(--muted);
    font-size: 13px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .activity.waiting {
    color: var(--warn);
  }
  .foot {
    display: flex;
    align-items: center;
    gap: 7px;
    min-height: 40px;
    padding: 10px 16px;
    border-top: 1px solid var(--rule);
    background: var(--bg);
  }
  .sq {
    flex: 0 0 auto;
    width: 10px;
    height: 10px;
    border-radius: 2px;
  }
  .sq.waiting {
    box-shadow:
      0 0 0 1px var(--bg),
      0 0 0 3px var(--warn);
  }
  .none,
  .done {
    color: var(--dim);
    font-size: 12px;
  }
  .drop {
    position: absolute;
    top: calc(100% - 6px);
    left: 12px;
    right: 12px;
    z-index: 1;
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-top: 12px;
    pointer-events: none;
  }
  .mini {
    display: flex;
    flex-direction: column;
    gap: 3px;
    padding: 8px 10px;
    border: 1px solid var(--rule);
    border-radius: 8px;
    background: var(--surface);
    box-shadow: 0 8px 20px rgba(0, 0, 0, 0.18);
    opacity: 0;
    transform: translateY(-28px) rotate(-2deg) scale(0.96);
    transition:
      transform 0.38s cubic-bezier(0.2, 1.5, 0.4, 1),
      opacity 0.18s ease;
    transition-delay: calc(var(--i) * 70ms);
  }
  .mini.waiting {
    border-color: var(--warn);
  }
  .card-wrap:hover .mini,
  .card-wrap:focus-within .mini {
    opacity: 1;
    transform: none;
  }
  @media (prefers-reduced-motion: reduce) {
    .mini {
      transition: opacity 0.15s;
      transform: none;
    }
  }
  .mini-head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    white-space: nowrap;
  }
  .mini-name {
    font-size: 12px;
    color: var(--muted);
  }
  .mini-title {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--strong);
    font-size: 13px;
  }
  .mini-doing {
    padding-left: 18px;
    font-size: 12px;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mini-doing.waiting {
    color: var(--warn);
  }
</style>
