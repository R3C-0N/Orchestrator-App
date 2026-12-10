<script lang="ts">
  // Jauges d'usage dans la barre d'état, mises à jour à chaque événement :
  //   « 5h ▰▰▰▰▰▱▱▱ 60 % · ↻ 2h05   ctx ▰▰▱▱▱▱▱▱ 23 %   0,42 $ »
  // Limite du forfait (`rate_limit`), contexte et coût (`turn_result`).
  // Une jauge sans donnée n'est pas affichée. Couleur : gris sous 70 %,
  // jaune sous 90 %, rouge au-delà (ou statut refusé).
  import { seconds as clock } from "../render/clock.svelte";
  import { tokens } from "../render/tools";
  import { bar, contextFraction, cost, level, limitLabel, resetIn, type UsageView } from "../state/usage";

  let { usage }: { usage: UsageView } = $props();

  const lim = $derived(usage.limit);
  const limFrac = $derived(lim?.utilization ?? null);
  const ctx = $derived(contextFraction(usage));
</script>

{#if (lim && limFrac !== null) || ctx !== null || usage.costUsd !== null}
  <span class="usage" data-testid="usage-meter">
    {#if lim && limFrac !== null}
      <span
        class="g {level(limFrac, lim.status)}"
        data-testid="usage-limit"
        title="Usage du forfait, fenêtre {limitLabel(lim.kind)}{lim.resetsAt
          ? ` (réinitialisée le ${new Date(lim.resetsAt * 1000).toLocaleString()})`
          : ''} · statut {lim.status}"
        >{limitLabel(lim.kind)} {bar(limFrac)} {Math.round(limFrac * 100)} %{#if lim.resetsAt}<span class="dim">
            · ↻ {resetIn(lim.resetsAt, clock.now)}</span
          >{/if}</span
      >
    {/if}
    {#if ctx !== null}
      <span
        class="g {level(ctx)}"
        data-testid="usage-context"
        title="Contexte du dernier tour : {tokens(usage.contextUsed ?? 0)} / {tokens(usage.contextWindow ?? 0)} tokens"
        >ctx {bar(ctx)} {Math.round(ctx * 100)} %</span
      >
    {/if}
    {#if usage.costUsd !== null}
      <span class="dim" data-testid="usage-cost" title="Coût cumulé du processus claude.exe en cours">{cost(usage.costUsd)}</span>
    {/if}
  </span>
{/if}

<style>
  .usage {
    display: flex;
    gap: 2ch;
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
  }
  .g.ok {
    color: var(--dim);
  }
  .g.warn {
    color: var(--warn);
  }
  .g.high {
    color: var(--danger);
  }
  .dim {
    color: var(--dim);
  }
</style>
