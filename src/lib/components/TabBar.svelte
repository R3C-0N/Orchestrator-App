<script lang="ts">
  // Barre des onglets, fine (même hauteur que la barre du bas), sous la barre
  // de titre : un onglet par conversation ouverte (un orchestrateur chacune),
  // puis « + » qui ouvre un onglet sur le sélecteur des projets. Un point
  // signale un tour en cours (accent) ou une question en attente (lavande)
  // dans un onglet. La croix ferme l'onglet (et sa session) ; absente quand il
  // n'en reste qu'un. J16 : l'onglet d'amélioration porte un badge d'étape
  // (« tour 1 », « tests · 1/3 », « en attente », « fusionné »…) ; sa croix
  // passe par l'app (confirmation dans la page pendant un cycle).
  // J18 : antenne de l'accès mobile après le nom (`TabView.remote`).
  // Aperçu global (2026-11-30) : bouton à quatre carrés avant les onglets
  // (`Overview.svelte`). Réorganisation : un onglet se glisse à sa place
  // (pointeur : le glisser HTML5 est pris par le dépôt de fichiers de Tauri),
  // ou se déplace au clavier par Ctrl+Maj+← / →.
  // J20 : onglet « Orbe » (`TabView.orb`), en fin de barre, toujours fermable,
  // ni glissé ni déplacé au clavier ; il ne compte pas pour la croix des autres.
  import { tick } from "svelte";
  import { dropIndex, type TabView } from "../state/tabs";

  let {
    tabs,
    active,
    onselect,
    onnew,
    onclose,
    overview = false,
    onoverview = () => {},
    onmove = () => {},
  }: {
    tabs: TabView[];
    active: number;
    onselect: (id: number) => void;
    onnew: () => void;
    onclose: (id: number) => void;
    /** Aperçu global affiché. */
    overview?: boolean;
    onoverview?: () => void;
    /** Déplace l'onglet `id` à la position `to` de la barre. */
    onmove?: (id: number, to: number) => void;
  } = $props();

  /** Onglets de conversation (l'onglet « Orbe » ne compte pas pour la croix). */
  const conversations = $derived(tabs.filter((t) => !t.orb).length);

  /** Distance (px) avant qu'un appui sur un onglet devienne un glisser. */
  const DRAG_THRESHOLD = 5;

  let tabsEl: HTMLDivElement | undefined = $state();
  /** Glisser en cours (ou appui pas encore assez déplacé : `moved` faux). */
  let drag: { id: number; from: number; x0: number; dx: number; mids: number[]; to: number; moved: boolean; pointer: number } | null =
    $state(null);
  /** Un glisser vient de finir : le clic qui suit ne sélectionne pas. */
  let swallowClick = false;

  function onpointerdown(e: PointerEvent, id: number, index: number): void {
    if (e.button !== 0 || !tabsEl) return;
    if (e.target instanceof Element && e.target.closest(".close")) return;
    // L'onglet « Orbe » ne se déplace pas (toujours en fin de barre).
    if (tabs[index]?.orb) return;
    const mids = Array.from(tabsEl.querySelectorAll<HTMLElement>("[data-testid='tab']")).map((el) => {
      const r = el.getBoundingClientRect();
      return r.left + r.width / 2;
    });
    drag = { id, from: index, x0: e.clientX, dx: 0, mids, to: index, moved: false, pointer: e.pointerId };
  }

  function onpointermove(e: PointerEvent): void {
    if (!drag || e.pointerId !== drag.pointer) return;
    const dx = e.clientX - drag.x0;
    if (!drag.moved) {
      if (Math.abs(dx) < DRAG_THRESHOLD) return;
      drag.moved = true;
      (e.currentTarget as Element | null)?.setPointerCapture?.(e.pointerId);
    }
    drag.dx = dx;
    // Au-delà du dernier onglet de conversation (sur l'onglet « Orbe », en fin
    // de barre) : la dernière place de conversation, et l'indication sur lui.
    drag.to = Math.min(dropIndex(drag.mids, drag.from, drag.mids[drag.from] + dx), conversations - 1);
  }

  function onpointerup(e: PointerEvent): void {
    if (!drag || e.pointerId !== drag.pointer) return;
    const d = drag;
    drag = null;
    if (!d.moved) return;
    swallowClick = true;
    setTimeout(() => (swallowClick = false), 0);
    if (d.to !== d.from) onmove(d.id, d.to);
  }

  function pick(id: number): void {
    if (swallowClick) return;
    onselect(id);
  }

  /** Ctrl+Maj+← / → sur un onglet : le déplace d'une place. */
  function onmovekey(e: KeyboardEvent, id: number, index: number): boolean {
    if (!e.ctrlKey || !e.shiftKey || e.altKey || e.metaKey) return false;
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return false;
    e.preventDefault();
    e.stopPropagation();
    onmove(id, index + (e.key === "ArrowLeft" ? -1 : 1));
    // Le nœud déplacé perd le focus : il le reprend pour enchaîner.
    void tick().then(() => tabsEl?.querySelector<HTMLElement>(`[data-tab-id="${id}"] .pick`)?.focus());
    return true;
  }

  /**
   * Entrée et Espace agissent ici : le gestionnaire global renverrait la
   * frappe vers la saisie avant le bouton (comme `TitleBar`).
   */
  function onkeydown(e: KeyboardEvent, run: () => void): void {
    if (e.key !== "Enter" && e.key !== " ") return;
    e.preventDefault();
    if (e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return;
    e.stopPropagation();
    run();
  }
</script>

<nav class="tab-bar" data-testid="tab-bar" aria-label="Conversations">
  <button
    type="button"
    class="overview"
    class:on={overview}
    aria-pressed={overview}
    aria-label="Aperçu global"
    title="Aperçu global"
    data-testid="tab-overview"
    onclick={onoverview}
    onkeydown={(e) => onkeydown(e, onoverview)}
  >
    <svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true">
      <rect x="1" y="1" width="4" height="4" rx="1" /><rect x="7" y="1" width="4" height="4" rx="1" />
      <rect x="1" y="7" width="4" height="4" rx="1" /><rect x="7" y="7" width="4" height="4" rx="1" />
    </svg>
  </button>
  <div class="tabs" role="tablist" bind:this={tabsEl}>
    {#each tabs as t, i (t.id)}
      {@const dragged = drag?.moved && drag.id === t.id}
      <!-- Le glisser se prend sur tout l'onglet ; au clavier : Ctrl+Maj+← / → sur son bouton. -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="tab"
        class:active={t.id === active && !overview}
        class:improve={!!t.improve}
        class:orb={!!t.orb}
        class:dragging={dragged}
        class:drop-before={drag?.moved && !dragged && drag.to === i && drag.to < drag.from}
        class:drop-after={drag?.moved && !dragged && drag.to === i && drag.to > drag.from}
        style:transform={dragged ? `translateX(${drag?.dx ?? 0}px)` : null}
        onpointerdown={(e) => !t.orb && onpointerdown(e, t.id, i)}
        onpointermove={onpointermove}
        onpointerup={onpointerup}
        onpointercancel={() => (drag = null)}
        data-testid="tab"
        data-tab-id={t.id}
        data-kind={t.orb ? "orb" : t.improve ? "improve" : "conversation"}
        data-step={t.improve?.step ?? null}
      >
        <button
          type="button"
          class="pick"
          role="tab"
          aria-selected={t.id === active && !overview}
          title={t.title}
          onclick={() => pick(t.id)}
          onkeydown={(e) => (!t.orb && onmovekey(e, t.id, i)) || onkeydown(e, () => onselect(t.id))}
        >
          {#if t.orb}
            <!-- J20 : petite sphère, qui respire pendant un tour de la conversation suivie. -->
            <span class="orb-dot" class:busy={t.busy} aria-hidden="true"></span>
          {:else if t.waiting}
            <span class="dot waiting" aria-label="question en attente"></span>
          {:else if t.busy}
            <span class="dot busy" aria-label="tour en cours"></span>
          {/if}
          <span class="label">{t.label}</span>
          {#if t.remote}
            <!-- J18 : accès mobile actif (gris : activation, accent : prêt, vert : téléphone connecté, rouge : échec). -->
            <svg
              class="antenna {t.remote.tone}"
              data-testid="tab-remote"
              data-tone={t.remote.tone}
              width="11"
              height="11"
              viewBox="0 0 12 12"
              role="img"
              aria-label={t.remote.title}
            >
              <title>{t.remote.title}</title>
              <circle cx="6" cy="5" r="1.3" />
              <path d="M6 6.3V11.5M3.4 2.6a3.6 3.6 0 0 0 0 4.8M8.6 2.6a3.6 3.6 0 0 1 0 4.8M1.6 0.9a6 6 0 0 0 0 8.2M10.4 0.9a6 6 0 0 1 0 8.2" />
            </svg>
          {/if}
          {#if t.improve?.badge}
            <span class="badge {t.improve.badge.tone}" data-testid="tab-badge">{t.improve.badge.text}</span>
          {/if}
        </button>
        {#if conversations > 1 || t.improve || t.orb}
          <button
            type="button"
            class="close"
            aria-label="Fermer l'onglet {t.label}"
            title="Fermer l'onglet"
            data-testid="tab-close"
            onclick={() => onclose(t.id)}
            onkeydown={(e) => onkeydown(e, () => onclose(t.id))}
          >
            <svg width="8" height="8" viewBox="0 0 8 8" aria-hidden="true"><path d="M0.5 0.5l7 7M7.5 0.5l-7 7" /></svg>
          </button>
        {/if}
      </div>
    {/each}
  </div>
  <button
    type="button"
    class="new"
    aria-label="Nouvel onglet"
    title="Nouvel onglet"
    data-testid="tab-new"
    onclick={onnew}
    onkeydown={(e) => onkeydown(e, onnew)}>+</button
  >
</nav>

<style>
  .tab-bar {
    flex: 0 0 auto;
    display: flex;
    align-items: stretch;
    height: 24px;
    font-size: 12px;
    background: var(--bar);
    border-top: 1px solid var(--rule);
    white-space: nowrap;
    user-select: none;
    min-width: 0;
  }
  .tabs {
    display: flex;
    min-width: 0;
    overflow: hidden;
  }
  .overview {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    padding: 0 10px;
    border-right: 1px solid var(--rule);
    color: var(--muted);
  }
  .overview svg {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.3;
  }
  .overview:hover,
  .overview.on {
    color: var(--fg);
  }
  .overview.on {
    background: var(--surface);
    box-shadow: inset 0 -2px 0 var(--accent);
  }
  .tab {
    touch-action: none;
  }
  .tab.dragging {
    position: relative;
    z-index: 1;
    background: var(--surface);
    opacity: 0.85;
    cursor: grabbing;
  }
  .tab.drop-before {
    box-shadow: inset 2px 0 0 var(--accent);
  }
  .tab.drop-after {
    box-shadow: inset -2px 0 0 var(--accent);
  }
  .tab {
    display: flex;
    align-items: stretch;
    min-width: 0;
    max-width: 220px;
    border-right: 1px solid var(--rule);
    color: var(--muted);
  }
  .tab.active {
    background: var(--surface);
    color: var(--fg);
    box-shadow: inset 0 -2px 0 var(--accent);
  }
  button {
    border: 0;
    padding: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    cursor: pointer;
  }
  button:focus-visible {
    outline: 1px solid var(--accent);
    outline-offset: -2px;
  }
  .pick {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding: 0 10px 0 12px;
  }
  .tab:not(.active) .pick:hover {
    color: var(--fg);
  }
  .label {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  /* Onglet d'amélioration (J16) : plus large pour le badge d'étape. */
  .tab.improve {
    max-width: 340px;
  }
  .badge {
    flex: 0 0 auto;
    padding: 0 5px;
    border: 1px solid currentColor;
    border-radius: 2px;
    font-size: 11px;
    line-height: 14px;
    color: var(--muted);
  }
  .badge.run {
    color: var(--accent);
  }
  .badge.wait {
    color: var(--t-lavender);
  }
  .badge.ok {
    color: var(--t-ok);
  }
  .badge.warn {
    color: var(--warn);
  }
  .badge.err {
    color: var(--danger);
  }
  .dot {
    width: 6px;
    height: 6px;
    flex: 0 0 auto;
    border-radius: 50%;
  }
  .dot.busy {
    background: var(--accent);
  }
  .dot.waiting {
    background: var(--t-lavender);
  }
  /* J20 : onglet « Orbe ». */
  .orb-dot {
    width: 9px;
    height: 9px;
    flex: 0 0 auto;
    border-radius: 50%;
    background: radial-gradient(circle at 35% 30%, #e9dcff 0, #9a7bff 45%, #2a1a63 100%);
  }
  .orb-dot.busy {
    animation: orb-dot 1.8s ease-in-out infinite;
  }
  @keyframes orb-dot {
    50% {
      box-shadow: 0 0 6px 1px rgba(185, 140, 255, 0.8);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .orb-dot.busy {
      animation: none;
      box-shadow: 0 0 5px 1px rgba(185, 140, 255, 0.7);
    }
  }
  /* J18 : antenne de l'accès mobile. */
  .antenna {
    flex: 0 0 auto;
    fill: currentColor;
    stroke: currentColor;
    stroke-width: 1.1;
    stroke-linecap: round;
  }
  .antenna path {
    fill: none;
  }
  .antenna.pending {
    color: var(--dim);
  }
  .antenna.ready {
    color: var(--accent);
  }
  .antenna.connected {
    color: var(--t-ok);
  }
  .antenna.error {
    color: var(--danger);
  }
  .close {
    width: 22px;
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--dim);
  }
  .close:hover {
    color: var(--fg);
    background: var(--rule);
  }
  .close svg {
    stroke: currentColor;
    stroke-width: 1.2;
  }
  .new {
    flex: 0 0 auto;
    width: 28px;
    font-size: 15px;
    line-height: 1;
    color: var(--muted);
  }
  .new:hover {
    color: var(--fg);
    background: var(--surface);
  }
</style>
