<script lang="ts">
  // Ligne sous la saisie, celle de Claude Code **par défaut** (sans
  // `statusLine` réglée) :
  //   « ⏵⏵ auto mode on (shift+tab to cycle) · ← 2 agents » (`02`, `03`…).
  //
  // Écarts assumés (rien d'inventé) :
  // - « (shift+tab to cycle) » n'est pas affiché : l'app ne change pas le
  //   mode de permission au clavier (décision 7, toujours `bypassPermissions`) ;
  // - « ← N agents » et « /tasks to see subagents » renvoient à des vues du
  //   TUI que l'app remplace par la colonne des agents (décision 4, J9).
  // Mode `default` : « ? for shortcuts », comme le TUI hors mode spécial.
  //
  // J15 (maquette) : le hash de l'interface passe dans la barre d'état et ses
  // écarts dans un bandeau en haut (`UiNotice`).
  // J17 : à droite, la compilation du cœur et le bouton de redémarrage
  // (`RestartControl`), seulement quand `core_update` n'est pas au repos.
  // J18 : bouton « Accès mobile » de l'onglet (active ou coupe le pont), et
  // « lien » qui rouvre la bulle (`RemoteAccess`) tant que le pont est actif.
  // Grisé (raison en infobulle) si le CLI ne le propose pas, si la session
  // est arrêtée, ou dans l'onglet d'amélioration.
  // Usage : jauges du forfait, du contexte et du coût (`UsageMeter`).
  import type { SessionStore } from "../state/session.svelte";
  import { isExposed } from "../state/remoteControl";
  import type { CoreUpdateView, RestartAction } from "../state/restart";
  import RestartControl from "./RestartControl.svelte";
  import UsageMeter from "./UsageMeter.svelte";

  let {
    store,
    core = null,
    corePending = false,
    coreError = null,
    oncore = () => {},
    remoteDisabled = null,
    remotePending = false,
    onremote = () => {},
    onremoteshow = () => {},
  }: {
    store: SessionStore;
    /** J17 : ce qu'il faut montrer de `UiInfo.core_update` (`null` au repos). */
    core?: CoreUpdateView | null;
    corePending?: boolean;
    coreError?: string | null;
    oncore?: (kind: RestartAction) => void;
    /** J18 : raison du grisage du bouton « Accès mobile », ou `null`. */
    remoteDisabled?: string | null;
    /** J18 : requête `remote_control` en cours (bouton grisé). */
    remotePending?: boolean;
    onremote?: () => void;
    onremoteshow?: () => void;
  } = $props();

  const exposed = $derived(isExposed(store.bridge));

  /**
   * Libellé et couleur de chaque mode (seul `auto` est mesuré ; les autres
   * suivent le thème `dark` du TUI). Couleurs en variables (`--mode-*` dans
   * app.css) : le thème clair les assombrit.
   */
  const MODES: Record<string, { label: string; color: string }> = {
    auto: { label: "auto mode on", color: "var(--mode-auto)" },
    bypassPermissions: { label: "bypass permissions on", color: "var(--danger)" },
    acceptEdits: { label: "accept edits on", color: "var(--mode-accept)" },
    plan: { label: "plan mode on", color: "var(--mode-plan)" },
  };

  const mode = $derived(store.meta.permissionMode ? MODES[store.meta.permissionMode] : undefined);
</script>

<div class="status-line term" data-testid="status-line">
  {#if mode}
    <span style:color={mode.color}>⏵⏵ {mode.label}</span>
  {:else}
    <span class="dim">? for shortcuts</span>
  {/if}
  <span class="right">
    <UsageMeter usage={store.usage} />
    <span class="remote">
      {#if exposed}
        <button
          type="button"
          class="rc show"
          data-testid="remote-show"
          title="Afficher le lien et le QR code"
          onclick={onremoteshow}>lien</button
        >
      {/if}
      <button
        type="button"
        class="rc"
        class:on={exposed}
        data-testid="remote-toggle"
        data-state={store.bridge?.state ?? "off"}
        disabled={remoteDisabled !== null || remotePending}
        title={remoteDisabled ?? (exposed ? "Couper l'accès mobile (la session reste listée sur claude.ai, déconnectée)" : "Piloter cette conversation depuis claude.ai/code (téléphone)")}
        onclick={onremote}>{exposed ? "couper l'accès mobile" : "accès mobile"}</button
      >
    </span>
    {#if core}
      <RestartControl view={core} pending={corePending} error={coreError} onaction={oncore} />
    {/if}
  </span>
</div>

<style>
  .status-line {
    display: flex;
    padding: 8px 1ch 8px 30px;
    white-space: pre;
    overflow: hidden;
  }
  .right {
    margin-left: auto;
    padding-left: 2ch;
    min-width: 0;
    display: flex;
    gap: 2ch;
    overflow: hidden;
  }
  .remote {
    display: flex;
    gap: 1ch;
    flex: 0 0 auto;
  }
  .rc {
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--dim);
    font: inherit;
    cursor: pointer;
  }
  .rc:hover:not(:disabled) {
    color: var(--fg);
  }
  .rc.on {
    color: var(--accent);
  }
  .rc.show {
    text-decoration: underline;
  }
  .rc:disabled {
    cursor: default;
    opacity: 0.5;
  }
  .rc:focus-visible {
    outline: 1px solid var(--accent);
  }
</style>
