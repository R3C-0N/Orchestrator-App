<script lang="ts">
  // Rappel des formulaires qui attendent une réponse, au-dessus de la
  // saisie (J19, décision 27 choix 3) : un clic ramène à l'encart dans la
  // conversation.
  import type { AgentEvent } from "../../core/bindings/AgentEvent";
  import type { FormEntry } from "../../state/forms.svelte";

  let {
    forms,
    agents = [],
    onreveal,
  }: { forms: FormEntry[]; agents?: AgentEvent[]; onreveal: (formId: string) => void } = $props();

  const label = (f: FormEntry) => {
    if (f.thread === "main") return "";
    const a = agents.find((x) => x.tool_use_id === f.thread);
    return a ? ` · ${a.description || a.agent_type}` : " · sous-agent";
  };
</script>

{#if forms.length}
  <div class="reminder" data-testid="form-reminder">
    {#each forms as f (f.id)}
      {@const p = f.progress}
      <button class="item" data-testid="form-reminder-item" data-form={f.id} class:waiting={f.waiting} onclick={() => onreveal(f.id)}>
        <span class="glyph">{f.waiting ? "⏳" : "▣"}</span>
        Formulaire « {f.titre} »{label(f)} · {p.done}/{p.total}{f.waiting ? " · l'agent attend ta réponse" : ""}
        <span class="go">Ouvrir ↑</span>
      </button>
    {/each}
  </div>
{/if}

<style>
  .reminder {
    display: flex;
    flex-direction: column;
    padding: 0 1ch;
  }
  .item {
    font: inherit;
    text-align: left;
    color: var(--t-fg);
    background: transparent;
    border: 0;
    border-left: 2px solid var(--accent);
    padding: 0 1ch;
    cursor: pointer;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .item.waiting {
    border-left-color: var(--warn);
  }
  .item:hover .go,
  .item:focus-visible .go {
    color: var(--accent);
  }
  .glyph {
    color: var(--accent);
  }
  .waiting .glyph {
    color: var(--warn);
  }
  .go {
    color: var(--t-dim);
    margin-left: 1ch;
  }
</style>
