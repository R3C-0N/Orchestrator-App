<!--
  Fiche d'un fichier de l'orbe (J20 étape B, décision 29) : panneau latéral
  de l'onglet « Orbe ». Chemin, compteurs, visites (qui, quoi, quand ; couleur
  de l'agent ; visites déduites d'une commande signalées « probable »,
  visites de l'historique « historique »), recherches liées, et les actions :
  ouvrir dans l'éditeur (extensions de texte/code), afficher dans
  l'Explorateur, copier le chemin. Échap la ferme (géré par l'app).
-->
<script lang="ts">
  import { copyablePath, countsText, type FileCard } from "../../state/orb";

  let {
    card,
    onclose,
    onaction,
  }: {
    card: FileCard;
    onclose: () => void;
    /** `open` : éditeur associé ; `reveal` : Explorateur ; `copy` : presse-papiers. */
    onaction: (mode: "open" | "reveal" | "copy", card: FileCard) => void;
  } = $props();

  const heading = $derived(card.kind === "search" ? "Recherche" : card.aggregate ? "Dossier regroupé" : "Fichier");
</script>

<aside class="card" data-testid="orb-card" data-node={card.id} aria-label="Fiche de {card.label}">
  <header>
    <div class="kind dim">{heading}</div>
    <h2 class="name" title={card.label}>{card.label}</h2>
    <button type="button" class="close" aria-label="Fermer la fiche" title="Fermer (Échap)" data-testid="orb-card-close" onclick={onclose}>
      <svg width="9" height="9" viewBox="0 0 8 8" aria-hidden="true"><path d="M0.5 0.5l7 7M7.5 0.5l-7 7" /></svg>
    </button>
  </header>
  <div class="path" data-testid="orb-card-path" title={card.abs ?? card.path}>{card.kind === "search" ? card.path : copyablePath(card)}</div>
  {#if card.scope}
    <div class="scope dim">dans {card.scope}</div>
  {/if}
  {#if card.aggregate}
    <div class="note dim">Fichiers de ce dossier regroupés au-delà de la borne du graphe : leurs visites sont comptées ici.</div>
  {/if}
  <div class="counts" data-testid="orb-card-counts">{countsText(card.counts)}</div>

  {#if card.kind === "file" && !card.aggregate}
    <div class="actions">
      <button type="button" data-testid="orb-open" disabled={!card.openable} title={card.openable ? "Ouvrir avec l'application associée" : "Type de fichier non ouvert ici : l'afficher dans l'Explorateur"} onclick={() => onaction("open", card)}>Ouvrir dans l'éditeur</button>
      <button type="button" data-testid="orb-reveal" disabled={!card.revealable} onclick={() => onaction("reveal", card)}>Afficher dans l'Explorateur</button>
      <button type="button" data-testid="orb-copy" onclick={() => onaction("copy", card)}>Copier le chemin</button>
    </div>
  {:else}
    <div class="actions">
      <button type="button" data-testid="orb-copy" onclick={() => onaction("copy", card)}>Copier {card.kind === "search" ? "le motif" : "le chemin"}</button>
    </div>
  {/if}

  <h3>Visites</h3>
  <ol class="visits" data-testid="orb-visits">
    {#each card.visits as v, i (i)}
      <li class:probable={v.probable} class:replay={v.replay} data-testid="orb-visit" data-action={v.action} data-probable={v.probable}>
        <span class="time dim">{v.time}</span>
        <span class="dot" style:background={v.agent.color} aria-hidden="true"></span>
        <span class="who" title={v.agent.label}>{v.agent.label}</span>
        <span class="what">{v.actionLabel}{v.tool ? ` · ${v.tool}` : ""}</span>
        {#if v.probable}
          <span class="tag" title="Déduit d'une commande : elle a pu ne pas lire ce fichier">probable</span>
        {/if}
        {#if v.replay}
          <span class="tag dim" title="Visite reconstruite depuis l'historique">historique</span>
        {/if}
      </li>
    {:else}
      <li class="dim">Aucune visite détaillée.</li>
    {/each}
  </ol>
  {#if card.more > 0}
    <div class="dim more">… et {card.more} visite{card.more > 1 ? "s" : ""} plus ancienne{card.more > 1 ? "s" : ""}</div>
  {/if}

  {#if card.related.length > 0}
    <h3>{card.kind === "search" ? "Fichiers trouvés" : "Trouvé par"}</h3>
    <ul class="related">
      {#each card.related as r (r)}
        <li title={r}>{r}</li>
      {/each}
    </ul>
  {/if}
</aside>

<style>
  .card {
    flex: 0 0 auto;
    width: min(380px, 44%);
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 12px 14px;
    box-sizing: border-box;
    overflow-y: auto;
    background: var(--bar);
    border-left: 1px solid var(--rule);
    color: var(--fg);
    font-size: 13px;
  }
  header {
    display: grid;
    grid-template-columns: 1fr auto;
    align-items: start;
  }
  .kind {
    grid-column: 1;
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .name {
    grid-column: 1;
    margin: 0;
    font-size: 15px;
    color: var(--strong);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .close {
    grid-column: 2;
    grid-row: 1 / span 2;
    width: 24px;
    height: 24px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: 0;
    background: transparent;
    color: var(--dim);
    cursor: pointer;
  }
  .close:hover {
    color: var(--fg);
    background: var(--rule);
  }
  .close svg {
    stroke: currentColor;
    stroke-width: 1.2;
  }
  .path {
    font-family: ui-monospace, "Cascadia Mono", Consolas, monospace;
    font-size: 12px;
    word-break: break-all;
    color: var(--code);
  }
  .counts {
    color: var(--muted);
  }
  .note {
    font-size: 12px;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 4px 0;
  }
  .actions button {
    border: 1px solid var(--tree);
    background: var(--surface);
    color: var(--fg);
    font: inherit;
    font-size: 12px;
    padding: 2px 8px;
    border-radius: 3px;
    cursor: pointer;
  }
  .actions button:hover:not(:disabled) {
    border-color: var(--accent);
  }
  .actions button:disabled {
    opacity: 0.45;
    cursor: default;
  }
  button:focus-visible {
    outline: 1px solid var(--accent);
    outline-offset: 1px;
  }
  h3 {
    margin: 8px 0 0;
    font-size: 11px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--dim);
  }
  .visits,
  .related {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .visits li {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    white-space: nowrap;
  }
  .visits li.probable .who,
  .visits li.probable .what {
    opacity: 0.6;
  }
  .time {
    font-variant-numeric: tabular-nums;
    font-size: 12px;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex: 0 0 auto;
  }
  .who {
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 130px;
  }
  .what {
    color: var(--muted);
  }
  .tag {
    font-size: 10px;
    padding: 0 4px;
    border: 1px solid currentColor;
    border-radius: 2px;
    color: var(--warn);
  }
  .tag.dim {
    color: var(--dim);
  }
  .related li {
    font-family: ui-monospace, "Cascadia Mono", Consolas, monospace;
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .more {
    font-size: 12px;
  }
  .dim {
    color: var(--dim);
  }
</style>
