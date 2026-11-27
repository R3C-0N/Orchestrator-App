<script module lang="ts">
  /** Messages `Form` dépliés, par id de ligne : survit au démontage de la ligne virtualisée. */
  const opened = new Set<string>();
</script>

<script lang="ts">
  // Message utilisateur (`02`, restylé J15) : « ❯ » en dégradé, texte blanc gras sur une bande
  // gris foncé pleine largeur, lignes suivantes en retrait de 2, markdown rendu.
  // J19 : message d'origine `Form` (réponses d'un formulaire remises au fil
  // principal, en-tête « Formulaire fN « titre » : ») replié en une ligne
  // dépliable, distinct d'un message tapé.
  import { untrack } from "svelte";
  import { markdownCached } from "../../render/markdown";
  import { PROMPT } from "../../render/glyphs";
  import { formMessageParts } from "../../forms/model";
  import type { UserRow } from "../../state/session.svelte";

  let { row }: { row: UserRow } = $props();
  const form = $derived(row.origin === "Form" ? formMessageParts(row.text) : null);
  const html = $derived(form ? "" : markdownCached(row.text));
  let open = $state(untrack(() => opened.has(row.id)));

  function toggle() {
    open = !open;
    if (open) opened.add(row.id);
    else opened.delete(row.id);
  }
</script>

{#if form}
  <div class="user-band form l" data-testid="form-user-message" data-open={open || undefined}>
    <button class="fold" aria-expanded={open} data-testid="form-user-toggle" onclick={toggle}>
      <span class="g">{open ? "▾" : "▸"}</span>
      <span class="what">{form.header}</span>
      <span class="dim">{form.lines.length} réponse{form.lines.length > 1 ? "s" : ""} envoyée{form.lines.length > 1 ? "s" : ""} à Claude</span>
    </button>
    {#if open}
      <ul class="lines" data-testid="form-user-lines">
        {#each form.lines as l, i (i)}<li>{l}</li>{/each}
      </ul>
    {/if}
  </div>
{:else}
  <div class="user-band l">
    <span class="g grad">{PROMPT}</span>
    <div class="md">{@html html}</div>
  </div>
{/if}

<style>
  /* Maquette J15 : bandeau arrondi, « ❯ » en dégradé, texte gras. */
  .user-band {
    background: var(--t-band);
    margin: 0 -1ch;
    padding: 6px 1ch;
    border-radius: 6px;
  }
  /* Réponses d'un formulaire : bande en retrait, filet d'accent, texte normal. */
  .user-band.form {
    background: transparent;
    border-left: 2px solid var(--accent);
    border-radius: 0;
    padding: 2px 1ch;
  }
  .fold {
    font: inherit;
    color: var(--t-fg);
    background: transparent;
    border: 0;
    padding: 0;
    cursor: pointer;
    display: flex;
    gap: 1ch;
    text-align: left;
  }
  .fold .g {
    color: var(--accent);
  }
  .what {
    color: var(--t-bold);
  }
  .dim {
    color: var(--t-dim);
  }
  .lines {
    margin: 2px 0 0 2ch;
    padding: 0;
    list-style: none;
    color: var(--t-dim);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
</style>
