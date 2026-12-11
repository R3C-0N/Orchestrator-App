<script lang="ts">
  // Jauges d'usage dans la barre d'état, mises à jour à chaque événement :
  //   « 5h ▰▰▰▰▰▱▱▱ 60 % · ↻ 2h05   ctx ▰▰▱▱▱▱▱▱ 23 %   0,42 $ »
  // Limite du forfait (`rate_limit`), contexte et coût (`turn_result`).
  // Une jauge sans donnée n'est pas affichée. Couleur : gris sous 70 %,
  // jaune sous 90 %, rouge au-delà (ou statut refusé).
  // Classes propres (`gauge`, `sub`, `cost`) : la barre d'état est dans `.term`,
  // dont les règles globales (`.term .g` = cellule de 1ch, `.term .ok`…)
  // écrasaient les jauges les unes sur les autres. Une jauge ne rétrécit pas ;
  // faute de place, la fin (coût) est coupée plutôt que superposée.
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
        class="gauge {level(limFrac, lim.status)}"
        data-testid="usage-limit"
        title="Usage du forfait, fenêtre {limitLabel(lim.kind)}{lim.resetsAt
          ? ` (réinitialisée le ${new Date(lim.resetsAt * 1000).toLocaleString()})`
          : ''} · statut {lim.status}"
        >{limitLabel(lim.kind)} {bar(limFrac)} {Math.round(limFrac * 100)} %{#if lim.resetsAt}<span class="sub">
            · ↻ {resetIn(lim.resetsAt, clock.now)}</span
          >{/if}</span
      >
    {/if}
    {#if ctx !== null}
      <span
        class="gauge {level(ctx)}"
        data-testid="usage-context"
        title="Contexte du dernier tour : {tokens(usage.contextUsed ?? 0)} / {tokens(usage.contextWindow ?? 0)} tokens"
        >ctx {bar(ctx)} {Math.round(ctx * 100)} %</span
      >
    {/if}
    {#if usage.costUsd !== null}
      <span class="cost" data-testid="usage-cost" title="Coût cumulé du processus claude.exe en cours">{cost(usage.costUsd)}</span>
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
    white-space: pre;
  }
  .gauge,
  .cost {
    flex: none;
  }
  .gauge.ok,
  .sub,
  .cost {
    color: var(--dim);
  }
  .gauge.warn {
    color: var(--warn);
  }
  .gauge.high {
    color: var(--danger);
  }
</style>
