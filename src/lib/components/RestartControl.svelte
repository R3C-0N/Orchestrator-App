<script lang="ts">
  // J17 : compilation du cœur en arrière-plan et redémarrage, dans la ligne
  // d'état (à droite, sans gêner la saisie). Petit indicateur pendant la
  // compilation (« ⟳ Compilation du cœur… 2 min 05 s ») ; une fois prête,
  // bouton « Redémarrer » (rattachement) ou « Redémarrer au repos » (hôte
  // modifié) ; pendant l'attente du repos, « Redémarrer quand même (les
  // tours en cours seront perdus) » après `force_after_ms` ; en échec, la
  // raison et « Réessayer ». Jamais de boîte de dialogue : l'erreur d'une
  // commande s'affiche à côté du bouton. Libellés : `state/restart.ts`.
  import type { CoreUpdateView, RestartAction } from "../state/restart";

  let {
    view,
    pending = false,
    error = null,
    onaction,
  }: {
    view: CoreUpdateView;
    /** Commande en cours (`prepareRestart` / `restartNow` / `coreBuildRetry`) : bouton grisé. */
    pending?: boolean;
    /** Échec de la dernière commande, affiché à côté. */
    error?: string | null;
    onaction: (kind: RestartAction) => void;
  } = $props();
</script>

<span class="restart {view.tone}" data-testid="core-update" data-state={view.tone} title={view.title}>
  <span class="text" data-testid="core-update-text" role="status" aria-live="polite">{view.text}</span>
  {#if view.action}
    {@const kind = view.action.kind}
    <button
      type="button"
      data-testid="restart-button"
      data-action={kind}
      title={view.action.label}
      disabled={pending}
      onclick={() => onaction(kind)}>{view.action.label}</button
    >
  {/if}
  {#if error}
    <span class="error" data-testid="restart-error">{error}</span>
  {/if}
</span>

<style>
  .restart {
    display: inline-flex;
    align-items: baseline;
    gap: 1ch;
    min-width: 0;
    overflow: hidden;
  }
  .text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .run .text {
    color: var(--t-dim);
  }
  .ok .text {
    color: var(--t-ok);
  }
  .wait .text {
    color: var(--t-lavender, var(--warn));
  }
  .err .text,
  .error {
    color: var(--t-error);
  }
  .error {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  button {
    flex: 0 1 auto;
    min-width: 4ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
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
    outline: 1px solid var(--t-fg);
  }
</style>
