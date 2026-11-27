<script lang="ts">
  // Agrandir et comparer (J19, moteur du skill) : une option sur une scène
  // de 760 px avec zoom, ou deux options superposées avec un curseur qui
  // découvre l'une sous l'autre. Rendu à la racine du document (hors de la
  // liste virtualisée, dont les lignes sont positionnées).
  import type { FormQuestion } from "../../core/bindings/FormQuestion";
  import { looksAnimated } from "../../forms/model";
  import type { FormEntry } from "../../state/forms.svelte";
  import VisualFrame from "./VisualFrame.svelte";

  let { entry, q }: { entry: FormEntry; q: FormQuestion } = $props();

  const ov = $derived(entry.overlay!);
  const o = $derived(q.options[ov.i]);
  const c = $derived(ov.comp !== null ? (q.options[ov.comp] ?? null) : null);
  let anim = $state(false);
  const animated = $derived(anim || looksAnimated(o?.visuel) || looksAnimated(c?.visuel ?? "") || o?.anime === true);
  let pile: HTMLElement | undefined = $state();
  let holding = false;

  /**
   * Rendu dans `<body>` : ni transformée ni rognée par la liste. Dialogue
   * modal (`aria-modal`) : le focus y entre, n'en sort pas (Tab, Maj+Tab,
   * clic ailleurs) et revient à l'élément d'origine à la fermeture.
   */
  function portal(el: HTMLElement) {
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    document.body.appendChild(el);
    el.querySelector<HTMLElement>("[data-autofocus]")?.focus();
    const keep = (e: FocusEvent) => {
      if (e.target instanceof Node && !el.contains(e.target)) (focusables(el)[0] ?? el).focus();
    };
    document.addEventListener("focusin", keep);
    return () => {
      document.removeEventListener("focusin", keep);
      el.remove();
      if (before?.isConnected) before.focus();
    };
  }

  /** Éléments atteignables au clavier dans l'agrandissement (iframes exclues : `tabindex="-1"`). */
  function focusables(root: HTMLElement): HTMLElement[] {
    const sel = 'button:not([disabled]), select:not([disabled]), input:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';
    return [...root.querySelectorAll<HTMLElement>(sel)].filter((x) => x.getClientRects().length > 0);
  }

  /** Tab et Maj+Tab bouclent dans le dialogue. */
  function trap(e: KeyboardEvent) {
    const root = e.currentTarget as HTMLElement;
    const all = focusables(root);
    if (!all.length) {
      e.preventDefault();
      return;
    }
    const first = all[0];
    const last = all[all.length - 1];
    const at = document.activeElement;
    const inside = at instanceof Node && root.contains(at) && at !== root;
    if (e.shiftKey && (!inside || at === first)) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && (!inside || at === last)) {
      e.preventDefault();
      first.focus();
    }
  }

  const close = () => (entry.overlay = null);
  const set = (patch: Partial<NonNullable<FormEntry["overlay"]>>) => {
    if (entry.overlay) entry.overlay = { ...entry.overlay, ...patch };
  };
  function step(d: number) {
    const n = q.options.length;
    let j = ov.i;
    do j = (j + d + n) % n;
    while (j === ov.comp && n > 1);
    set({ i: j });
  }
  const zoomTo = (z: number) => set({ zoom: Math.max(0.25, Math.min(4, z)) });
  const fit = () => Math.max(0.5, Math.min(2.5, (window.innerWidth - 64) / 760));
  const place = (x: number) => set({ x: Math.max(0, Math.min(100, x)) });
  function from(e: PointerEvent) {
    if (!pile) return;
    const r = pile.getBoundingClientRect();
    place(((e.clientX - r.left) / r.width) * 100);
  }

  function onkeydown(e: KeyboardEvent) {
    // L'agrandissement garde ses touches (Échap ne va pas à l'app).
    e.stopPropagation();
    if (e.key === "Tab") trap(e);
    else if (e.key === "Escape") {
      e.preventDefault();
      close();
    } else if (c && (e.key === "ArrowLeft" || e.key === "ArrowRight") && !(e.target instanceof Element && e.target.closest("select, input"))) {
      e.preventDefault();
      place(ov.x + (e.key === "ArrowLeft" ? -5 : 5));
    }
  }
</script>

<div class="overlay" data-testid="form-overlay" role="dialog" aria-modal="true" aria-label="Agrandissement" tabindex="-1" {@attach portal} {onkeydown}>
  <div class="bar">
    <button data-testid="form-ov-prev" title="Option précédente" onclick={() => step(-1)}>◀</button>
    <b><span class="k">{o.cle}</span>{o.titre}</b>
    {#if c}<span class="dim">comparée à</span><b><span class="k">{c.cle}</span>{c.titre}</b>{/if}
    <button data-testid="form-ov-next" title="Option suivante" onclick={() => step(1)}>▶</button>
    <span class="space"></span>
    <label class="dim">
      Comparer avec
      <select data-testid="form-ov-compare" value={ov.comp === null ? "" : String(ov.comp)} onchange={(e) => set({ comp: e.currentTarget.value === "" ? null : Number(e.currentTarget.value) })}>
        <option value="">—</option>
        {#each q.options as x, j (x.cle)}
          {#if j !== ov.i}<option value={String(j)}>{x.cle} — {x.titre}</option>{/if}
        {/each}
      </select>
    </label>
    {#if c}<button data-testid="form-ov-swap" title="Échanger les deux côtés" onclick={() => set({ i: ov.comp!, comp: ov.i })}>Inverser</button>{/if}
    <button title="Zoom arrière" onclick={() => zoomTo(ov.zoom - 0.25)}>−</button>
    <span data-testid="form-ov-zoom">{Math.round(ov.zoom * 100)} %</span>
    <button title="Zoom avant" onclick={() => zoomTo(ov.zoom + 0.25)}>+</button>
    <button onclick={() => zoomTo(fit())}>Ajuster</button>
    {#if animated}
      <button data-testid="form-ov-replay" onclick={() => set({ replay: ov.replay + 1 })}>Rejouer</button>
      <button data-testid="form-ov-slow" class:sel={ov.slow} onclick={() => set({ slow: !ov.slow })}>Ralenti ×4</button>
    {/if}
    <button class="choose" data-testid="form-ov-close" data-autofocus onclick={close}>Fermer (Échap)</button>
  </div>
  <div class="scene">
    <div
      class="pile"
      bind:this={pile}
      style:width="{760 * ov.zoom}px"
      style:--x="{ov.x}%"
      role="presentation"
      onpointerdown={(e) => {
        if (!c || !pile) return;
        holding = true;
        pile.setPointerCapture(e.pointerId);
        from(e);
      }}
      onpointermove={(e) => holding && from(e)}
      onpointerup={() => (holding = false)}
    >
      {#if c}
        <div class="layer" data-testid="form-ov-under">
          <VisualFrame html={c.visuel ?? ""} label={`Option ${c.cle}`} zoom={ov.zoom} slow={ov.slow} replay={ov.replay} minHeight={300} />
        </div>
      {/if}
      <div class="layer" class:top={!!c} data-testid="form-ov-main">
        <VisualFrame html={o.visuel ?? ""} label={`Option ${o.cle}`} zoom={ov.zoom} slow={ov.slow} replay={ov.replay} minHeight={300} onanim={(on) => (anim = on)} />
      </div>
      {#if c}<div class="line"></div>{/if}
    </div>
  </div>
  {#if c}
    <div class="slider">
      <span>◀ {o.cle}</span>
      <input type="range" data-testid="form-ov-x" min="0" max="100" value={ov.x} aria-label="Position de la séparation" oninput={(e) => place(Number(e.currentTarget.value))} />
      <span>{c.cle} ▶</span>
    </div>
  {/if}
</div>

<style>
  .overlay {
    position: fixed;
    inset: 0;
    z-index: 80;
    display: flex;
    flex-direction: column;
    background: color-mix(in srgb, var(--bg) 94%, transparent);
    color: var(--fg);
    font: var(--t-font-size, 14px) / var(--t-lh, 20px) var(--mono, ui-monospace, Consolas, monospace);
    outline: none;
  }
  .bar,
  .slider {
    display: flex;
    gap: 1ch;
    align-items: center;
    flex-wrap: wrap;
    padding: 6px 2ch;
    background: var(--surface);
    border-bottom: 1px solid var(--tree);
  }
  .slider {
    border-top: 1px solid var(--tree);
    border-bottom: 0;
  }
  .slider input {
    flex: 1;
    accent-color: var(--accent);
  }
  .space {
    flex: 1;
  }
  .dim {
    color: var(--dim);
  }
  .k {
    color: var(--accent);
    font-weight: bold;
    margin-right: 1ch;
  }
  button,
  select {
    font: inherit;
    color: var(--fg);
    background: transparent;
    border: 1px solid var(--tree);
    padding: 0 1ch;
    cursor: pointer;
  }
  button.sel {
    border-color: var(--accent);
    color: var(--accent);
  }
  button.choose {
    background: var(--accent);
    color: var(--on-accent);
    border-color: var(--accent);
    font-weight: bold;
  }
  .scene {
    flex: 1;
    overflow: auto;
    padding: 24px;
    display: flex;
    justify-content: center;
    align-items: flex-start;
  }
  .pile {
    position: relative;
    display: grid;
    flex: none;
    touch-action: none;
  }
  .layer {
    grid-area: 1 / 1;
    border: 1px solid var(--tree);
    background: var(--surface);
  }
  /* Les iframes ne prennent pas le pointeur : le curseur se tire sur la pile. */
  .layer :global(iframe) {
    pointer-events: none;
  }
  .layer.top {
    clip-path: inset(0 calc(100% - var(--x, 50%)) 0 0);
  }
  .line {
    position: absolute;
    top: 0;
    bottom: 0;
    left: var(--x, 50%);
    width: 2px;
    margin-left: -1px;
    background: var(--accent);
    pointer-events: none;
  }
</style>
