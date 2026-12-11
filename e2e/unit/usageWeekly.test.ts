// Jauge hebdomadaire de la barre d'état : le cœur ne transmet que la fenêtre
// la plus contraignante ; le magasin garde la dernière fenêtre `seven_day*`
// reçue (`usage.weekly`) quand le CLI repasse à la fenêtre de 5 h.
import { describe, expect, it } from "vitest";
import type { EventBody } from "../../src/lib/core/bindings/EventBody";
import { EventFactory } from "../../src/lib/core/mock";
import { SessionStore } from "../../src/lib/state/session.svelte";
import { isWeekly } from "../../src/lib/state/usage";

const limit = (limit_kind: string, utilization: number): EventBody => ({
  kind: "rate_limit",
  status: "allowed",
  resets_at: 1794831600,
  limit_kind,
  utilization,
});

describe("usage hebdomadaire", () => {
  it("garde la dernière fenêtre hebdomadaire reçue", () => {
    const f = new EventFactory();
    const s = new SessionStore(() => {
      throw new Error("planificateur non attendu");
    });
    s.apply([f.make(limit("five_hour", 0.6))]);
    expect(s.usage.weekly).toBeUndefined();

    s.apply([f.make(limit("seven_day", 0.42))]);
    expect(s.usage.weekly).toEqual({ kind: "seven_day", status: "allowed", utilization: 0.42, resetsAt: 1794831600 });

    // Retour à la fenêtre de 5 h : la valeur hebdomadaire reste affichable.
    s.apply([f.make(limit("five_hour", 0.65))]);
    expect(s.usage.limit?.kind).toBe("five_hour");
    expect(s.usage.weekly?.utilization).toBe(0.42);
  });

  it("reconnaît les fenêtres hebdomadaires", () => {
    expect(isWeekly("seven_day")).toBe(true);
    expect(isWeekly("seven_day_opus")).toBe(true);
    expect(isWeekly("five_hour")).toBe(false);
    expect(isWeekly(null)).toBe(false);
  });
});
