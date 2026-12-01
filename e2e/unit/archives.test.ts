// J21 (décision 30) : textes et calculs de l'archivage des fils d'agents
// (`src/lib/state/archives.ts`) et cache de `archived_threads`.
import { describe, expect, it } from "vitest";
import type { SessionFootprint } from "../../src/lib/core/bindings/SessionFootprint";
import {
  archivableBadge,
  archiveConfirmText,
  clearConfirmText,
  diskBytes,
  megabytes,
  purgeText,
  shortDate,
} from "../../src/lib/state/archives";

const MB = 1024 * 1024;
const DAY = 86_400_000;

const fp = (o: Partial<SessionFootprint> = {}): SessionFootprint => ({
  session_id: "00000000-0000-4000-8000-000000000000",
  main_bytes: 2 * MB,
  subagents_bytes: 40 * MB,
  agents: 12,
  tool_results_bytes: MB,
  archivable_bytes: 0,
  archivable_agents: 0,
  archived_bytes: 0,
  archived_agents: 0,
  archive_bytes: 0,
  archives: 0,
  pending_archives: 0,
  purge_at: null,
  blocked: null,
  ...o,
});

describe("archivage : textes", () => {
  it("tailles en Mo", () => {
    expect(megabytes(100)).toBe("< 1 Mo");
    expect(megabytes(5 * MB)).toBe("5,0 Mo");
    expect(megabytes(38.4 * MB)).toBe("38 Mo");
    expect(diskBytes(fp())).toBe(43 * MB);
  });

  it("badge seulement s'il y a des fils archivables", () => {
    expect(archivableBadge(undefined)).toBeNull();
    expect(archivableBadge(fp())).toBeNull();
    expect(archivableBadge(fp({ archivable_agents: 3, archivable_bytes: 12 * MB }))).toBe("12 Mo archivables");
  });

  it("purge estimée : date, imminente, passée, désactivée", () => {
    const now = Date.UTC(2026, 11, 1, 12);
    expect(purgeText(null, 30, now)).toBeNull();
    const far = purgeText(now + 20 * DAY, 30, now)!;
    expect(far.soon).toBe(false);
    expect(far.text).toBe(`purge par Claude Code vers le ${shortDate(now + 20 * DAY)} (30 j sans activité)`);
    expect(shortDate(Date.UTC(2026, 11, 21, 12))).toBe("21 déc. 2026");
    expect(purgeText(now + 2 * DAY, 30, now)!.soon).toBe(true);
    expect(purgeText(now - DAY, 30, now)!.text).toContain("dès le prochain démarrage");
    expect(purgeText(now, 0, now)!.text).toContain("cleanupPeriodDays = 0");
  });

  it("la confirmation dit ce qu'on perd", () => {
    const t = archiveConfirmText(fp({ archivable_agents: 1, archivable_bytes: 3 * MB })).join("\n");
    expect(t).toContain("1 fil d'agent terminé depuis plus de 7 jours (3,0 Mo)");
    expect(t).toContain("SendMessage vers ces agents échoue");
    expect(t).toContain("claude.ai");
    expect(t).toContain("Restaurer");
    expect(archiveConfirmText(fp({ archivable_agents: 4, archivable_bytes: MB })).join("\n")).toContain("4 fils d'agents terminés");
    expect(clearConfirmText(20 * MB, false)).toContain("les archives terminées de ce projet (20 Mo)");
    expect(clearConfirmText(20 * MB, true)).toContain("tous les projets");
    expect(clearConfirmText(20 * MB, false)).not.toContain("à terminer");
    expect(clearConfirmText(20 * MB, false, 3 * MB)).toContain("Les archives « à terminer » (3,0 Mo) sont gardées.");
  });

  it("terminer un archivage en attente : pas de « 0 fil »", () => {
    const t = archiveConfirmText(fp({ pending_archives: 1 })).join("\n");
    expect(t).toContain("Terminer l'archivage en attente (1 archive déjà écrite et vérifiée)");
    expect(t).not.toMatch(/Archiver 0/);
    expect(t).toContain("SendMessage");
    // Agents archivables et archive en attente : texte d'archivage habituel.
    expect(archiveConfirmText(fp({ pending_archives: 1, archivable_agents: 2, archivable_bytes: MB })).join("\n")).toContain("Archiver 2 fils");
  });
});
