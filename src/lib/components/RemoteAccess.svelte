<script lang="ts">
  // J18 : bulle de l'accès mobile d'un onglet (plan J18, étape C). Lien
  // claude.ai/code de la session, « Copier » (presse-papiers, avec repli :
  // lien sélectionné à copier à la main), QR code en SVG à scanner avec le
  // téléphone, « Ouvrir » (navigateur par défaut, `open_url`) et « Couper »
  // (`enabled:false` : la session reste listée sur claude.ai, déconnectée).
  // Échap ou « Fermer » ferment la bulle sans couper le pont.
  import {
    UNKNOWN_URL_TEXT,
    bridgeLabel,
    qrPath,
    shownUrl,
    translateRemoteError,
    type BridgeView,
  } from "../state/remoteControl";

  let {
    bridge,
    error = null,
    pending = false,
    onopen,
    oncut,
    onclose,
  }: {
    bridge: BridgeView | null;
    /** Refus de la dernière requête (texte du CLI, traduit ici). */
    error?: string | null;
    /** Requête `remote_control` en cours. */
    pending?: boolean;
    onopen: (url: string) => void;
    oncut: () => void;
    onclose: () => void;
  } = $props();

  // Seul un lien https://claude.ai/ est affiché, copiable et encodé en QR.
  const link = $derived(shownUrl(bridge?.sessionUrl));
  const url = $derived(link.url);
  const qr = $derived(url ? qrPath(url) : null);
  const shownError = $derived.by(() => {
    const raw = error ?? (bridge?.state === "failed" ? bridge.error : null);
    return raw ? translateRemoteError(raw) : null;
  });
  const cuttable = $derived(
    bridge !== null && (bridge.state === "connecting" || bridge.state === "ready" || bridge.state === "connected"),
  );

  /** Résultat de « Copier » : `null` (rien fait), copié, ou refusé (lien sélectionné). */
  let copied: "ok" | "refused" | null = $state(null);
  let input: HTMLInputElement | undefined = $state();
  let root: HTMLDivElement | undefined = $state();

  async function copy(): Promise<void> {
    if (!url) return;
    try {
      if (!navigator.clipboard?.writeText) throw new Error("presse-papiers indisponible");
      await navigator.clipboard.writeText(url);
      copied = "ok";
    } catch {
      // Repli : le lien est sélectionné, Ctrl+C le copie.
      copied = "refused";
      input?.focus();
      input?.select();
    }
  }

  function onkeydown(e: KeyboardEvent): void {
    if (e.key !== "Escape") return;
    e.preventDefault();
    e.stopPropagation();
    onclose();
  }

  $effect(() => {
    root?.focus();
  });
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div
  class="remote-access term"
  data-testid="remote-access"
  data-state={bridge?.state ?? "off"}
  role="dialog"
  aria-label="Accès mobile"
  tabindex="-1"
  bind:this={root}
  {onkeydown}
>
  <div class="head">
    <span class="title">Accès mobile</span>
    <span class="state" data-testid="remote-state">{bridge ? bridgeLabel(bridge.state) : pending ? bridgeLabel("connecting") : ""}</span>
    <button type="button" class="x" data-testid="remote-close" aria-label="Fermer" title="Fermer (Échap)" onclick={onclose}>×</button>
  </div>
  {#if shownError}
    <div class="error" data-testid="remote-error" role="alert">{shownError}</div>
  {/if}
  {#if url}
    <div class="body">
      {#if qr}
        <svg
          class="qr"
          data-testid="remote-qr"
          viewBox="-2 -2 {qr.size + 4} {qr.size + 4}"
          width="176"
          height="176"
          shape-rendering="crispEdges"
          role="img"
          aria-label="QR code du lien"
        >
          <rect x="-2" y="-2" width={qr.size + 4} height={qr.size + 4} fill="#fff" />
          <path d={qr.d} fill="#000" />
        </svg>
      {/if}
      <div class="side">
        <input
          class="url"
          data-testid="remote-url"
          readonly
          value={url}
          bind:this={input}
          aria-label="Lien claude.ai de la session"
          onfocus={(e) => e.currentTarget.select()}
        />
        <div class="actions">
          <button type="button" data-testid="remote-copy" onclick={() => void copy()}>Copier</button>
          <button type="button" data-testid="remote-open" onclick={() => onopen(url)}>Ouvrir</button>
          <button type="button" class="cut" data-testid="remote-cut" disabled={!cuttable || pending} onclick={oncut}>Couper</button>
        </div>
        {#if copied === "ok"}
          <div class="hint" data-testid="remote-copied">Lien copié</div>
        {:else if copied === "refused"}
          <div class="hint" data-testid="remote-copy-refused">Copie refusée : le lien est sélectionné, Ctrl+C pour le copier</div>
        {/if}
        <div class="hint">Scanner le QR code avec le téléphone, ou ouvrir le lien sur claude.ai/code.</div>
        <div class="hint warn">Le téléphone pilote cette conversation sans confirmation (bypassPermissions).</div>
      </div>
    </div>
  {:else if link.unknown}
    <div class="error" data-testid="remote-url-unknown">{UNKNOWN_URL_TEXT}</div>
    {#if cuttable}
      <div class="actions">
        <button type="button" class="cut" data-testid="remote-cut" disabled={pending} onclick={oncut}>Couper</button>
      </div>
    {/if}
  {:else if !shownError}
    <div class="hint">Activation du pont…</div>
    {#if cuttable}
      <div class="actions">
        <button type="button" class="cut" data-testid="remote-cut" disabled={pending} onclick={oncut}>Couper</button>
      </div>
    {/if}
  {/if}
</div>

<style>
  .remote-access {
    position: absolute;
    right: 1ch;
    bottom: calc(100% + 4px);
    z-index: 20;
    width: min(560px, calc(100% - 2ch));
    padding: 8px 1.5ch 10px;
    background: var(--surface);
    color: var(--fg);
    border: 1px solid var(--tree);
    border-radius: 6px;
    box-shadow: 0 6px 24px rgba(0, 0, 0, 0.35);
    outline: none;
  }
  .head {
    display: flex;
    align-items: baseline;
    gap: 2ch;
    margin-bottom: 6px;
  }
  .title {
    font-weight: 700;
  }
  .state {
    color: var(--muted);
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .body {
    display: flex;
    gap: 2ch;
    align-items: flex-start;
  }
  .qr {
    flex: 0 0 auto;
    border-radius: 4px;
  }
  .side {
    flex: 1 1 auto;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .url {
    width: 100%;
    box-sizing: border-box;
    font: inherit;
    color: var(--fg);
    background: var(--t-bg);
    border: 1px solid var(--tree);
    padding: 2px 1ch;
  }
  .actions {
    display: flex;
    gap: 1ch;
  }
  button {
    background: var(--t-bg);
    color: var(--t-fg);
    border: 1px solid var(--tree);
    font: inherit;
    padding: 0 1ch;
    cursor: pointer;
  }
  button:disabled {
    opacity: 0.5;
    cursor: default;
  }
  button:focus-visible {
    outline: 1px solid var(--accent);
  }
  .cut {
    color: var(--danger);
  }
  .x {
    border: 0;
    background: transparent;
    color: var(--dim);
  }
  .hint {
    color: var(--muted);
    font-size: 12px;
  }
  .hint.warn {
    color: var(--warn);
  }
  .error {
    color: var(--danger);
    margin-bottom: 6px;
  }
</style>
