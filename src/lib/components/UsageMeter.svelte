<script lang="ts">
  // Jauges d'usage dans la barre d'état, mises à jour à chaque événement :
  //   « 5h ▰▰▰▰▰▱▱▱ 60 % · ↻ 2h05   7j ▰▰▱▱▱▱▱▱ 23 % · ↻ 3j 4h   0,42 $ »
  // Limites du forfait (`rate_limit`) et coût (`turn_result`). Le cœur ne
  // transmet que la fenêtre la plus contraignante : la jauge hebdomadaire
  // montre la dernière valeur `seven_day*` reçue (`usage.weekly`), la
  // première jauge le dernier `rate_limit` s'il n'est pas hebdomadaire.
  // Le contexte du dernier tour passe dans l'infobulle du coût.
  // Une jauge sans donnée n'est pas affichée. Couleur : gris sous 70 %,
  // jaune sous 90 %, rouge au-delà (ou statut refusé).
  // Classes propres (`gauge`, `sub`, `cost`) : la barre d'état est dans `.term`,
  // dont les règles globales (`.term .g` = cellule de 1ch, `.term .ok`…)
  // écrasaient les jauges les unes sur les autres. Une jauge ne rétrécit pas ;
  // faute de place, la fin (coût) est coupée plutôt que superposée.
  import { seconds as clock } from "../render/clock.svelte";
  import { tokens } from "../render/tools";
  import { bar, contextFraction, cost, isWeekly, level, limitLabel, resetIn, type LimitView, type UsageView } from "../state/usage";

  let { usage }: { usage: UsageView } = $props();

  /** Jauges à montrer : fenêtre courte puis hebdomadaire, chacune si connue. */
  const gauges = $derived.by(() => {
    const out: { lim: LimitView; testid: string }[] = [];
    const short = usage.limit;
    if (short && !isWeekly(short.kind)) out.push({ lim: short, testid: "usage-limit" });
    if (usage.weekly) out.push({ lim: usage.weekly, testid: "usage-weekly" });
    return out.filter((g) => g.lim.utilization !== null);
  });
  const ctx = $derived(contextFraction(usage));
  const costTitle = $derived(
    "Coût cumulé du processus claude.exe en cours" +
      (ctx !== null
        ? ` · contexte du dernier tour : ${tokens(usage.contextUsed ?? 0)} / ${tokens(usage.contextWindow ?? 0)} tokens (${Math.round(ctx * 100)} %)`
        : ""),
  );
</script>

{#if gauges.length > 0 || usage.costUsd !== null}
  <span class="usage" data-testid="usage-meter">
    {#each gauges as { lim, testid } (testid)}
      {@const frac = lim.utilization ?? 0}
      <span
        class="gauge {level(frac, lim.status)}"
        data-testid={testid}
        title="Usage du forfait, fenêtre {limitLabel(lim.kind)}{lim.resetsAt
          ? ` (réinitialisée le ${new Date(lim.resetsAt * 1000).toLocaleString()})`
          : ''} · statut {lim.status}"
        >{limitLabel(lim.kind)} {bar(frac)} {Math.round(frac * 100)} %{#if lim.resetsAt}<span class="sub">
            · ↻ {resetIn(lim.resetsAt, clock.now)}</span
          >{/if}</span
      >
    {/each}
    {#if usage.costUsd !== null}
      <span class="cost" data-testid="usage-cost" title={costTitle}>{cost(usage.costUsd)}</span>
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
