// Jauges d'usage de la barre d'état : magasin (`rate_limit`, `turn_result`)
// et mise en forme (`usage.ts`).
import { describe, expect, it } from "vitest";
import type { CoreEvent } from "../../src/lib/core/bindings/CoreEvent";
import type { EventBody } from "../../src/lib/core/bindings/EventBody";
import { EventFactory } from "../../src/lib/core/mock";
import { SessionStore } from "../../src/lib/state/session.svelte";
import { bar, contextFraction, cost, level, limitLabel, resetIn } from "../../src/lib/state/usage";

function setup() {
  const f = new EventFactory();
  const s = new SessionStore(() => {
    throw new Error("planificateur non attendu");
  });
  const ev = (...bodies: EventBody[]): CoreEvent[] => bodies.map((b) => f.make(b));
  return { s, ev };
}

const result = (cost_usd: number, context_used: number | null, context_window: number | null): EventBody => ({
  kind: "turn_result",
  subtype: "success",
  is_error: false,
  terminal_reason: "completed",
  duration_ms: 1000,
  cost_usd,
  num_turns: 1,
  context_used,
  context_window,
  permission_denials: [],
  result: "ok",
});

describe("usage", () => {
  it("rien tant qu'aucun événement n'a donné d'usage", () => {
    const { s } = setup();
    expect(s.usage).toEqual({ limit: null, contextUsed: null, contextWindow: null, costUsd: null });
  });

  it("suit le dernier rate_limit et le dernier turn_result", () => {
    const { s, ev } = setup();
    s.apply(
      ev(
        { kind: "rate_limit", status: "allowed", resets_at: 1794831600, limit_kind: "five_hour", utilization: 0.6 },
        result(0.12, 46000, 200000),
      ),
    );
    expect(s.usage.limit).toEqual({ kind: "five_hour", status: "allowed", utilization: 0.6, resetsAt: 1794831600 });
    expect(contextFraction(s.usage)).toBeCloseTo(0.23);
    expect(s.usage.costUsd).toBe(0.12);

    // Tour suivant : nouvelles valeurs ; un contexte inconnu garde le précédent.
    s.apply(
      ev(
        { kind: "rate_limit", status: "allowed_warning", resets_at: 1794831600, limit_kind: "five_hour", utilization: 0.78 },
        result(0.3, null, null),
      ),
    );
    expect(s.usage.limit?.utilization).toBe(0.78);
    expect(s.usage.contextUsed).toBe(46000);
    expect(s.usage.costUsd).toBe(0.3);
  });

  it("met en forme jauges, niveaux, délais et coût", () => {
    expect(bar(0.6)).toBe("▰▰▰▰▰▱▱▱");
    expect(bar(2, 4)).toBe("▰▰▰▰");
    expect(level(0.5)).toBe("ok");
    expect(level(0.75)).toBe("warn");
    expect(level(0.5, "allowed_warning")).toBe("warn");
    expect(level(0.95)).toBe("high");
    expect(level(0.1, "rejected")).toBe("high");
    expect(limitLabel("five_hour")).toBe("5h");
    expect(limitLabel("seven_day")).toBe("7j");
    expect(limitLabel(null)).toBe("forfait");
    expect(resetIn(1000 + 12 * 60, 1000_000)).toBe("12 min");
    expect(resetIn(1000 + 2 * 3600 + 5 * 60, 1000_000)).toBe("2h05");
    expect(resetIn(1000 + 3 * 86400 + 4 * 3600, 1000_000)).toBe("3j 4h");
    expect(cost(0.4219)).toBe("0,42 $");
    expect(cost(0.0512)).toBe("0,051 $");
  });
});
