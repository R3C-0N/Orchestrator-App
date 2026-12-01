// Démarrage abandonné pour délai d'`initialize` : reconnaissance de l'erreur
// (`isStartTimeout`, préfixe `INIT_TIMEOUT_PREFIX` du cœur) et facteur de
// patience transmis par la reprise (`resumeSession`).
import { describe, expect, it } from "vitest";
import { INIT_TIMEOUT_PREFIX, isStartTimeout } from "../../src/lib/core/client";
import { SessionStore } from "../../src/lib/state/session.svelte";
import { resumeSession } from "../../src/lib/state/sessions.svelte";

describe("isStartTimeout", () => {
  it("reconnaît le délai d'initialize dépassé, et seulement lui", () => {
    const msg = `${INIT_TIMEOUT_PREFIX} : aucune sortie de claude.exe depuis 30 s ; abandon après 48 s`;
    expect(isStartTimeout({ kind: "spawn_failed", message: msg })).toBe(true);
    expect(isStartTimeout({ kind: "spawn_failed", message: "pas de réponse à initialize (not_running)" })).toBe(false);
    expect(isStartTimeout({ kind: "timeout", message: msg })).toBe(false);
    expect(isStartTimeout("spawn_failed")).toBe(false);
    expect(isStartTimeout(null)).toBe(false);
  });
});

describe("resumeSession : patience", () => {
  const run = async (patience?: number) => {
    const seen: unknown[] = [];
    await resumeSession(
      {
        stopSession: async () => ({ code: 0, killed: false }) as never,
        startSession: async (_cwd, _push, opts) => {
          seen.push(opts);
          return { session: "k", pid: 1, claude_path: "claude.exe" } as never;
        },
        loadHistory: async () => {
          throw new Error("sans historique");
        },
      },
      { current: null, cwd: "C:\\proj", sessionId: "s1", store: new SessionStore(), patience },
    );
    return seen;
  };

  it("sans patience (ou 1) : demande ordinaire", async () => {
    expect(await run()).toEqual([{ resume: "s1" }]);
    expect(await run(1)).toEqual([{ resume: "s1" }]);
  });

  it("patience transmise à start_session", async () => {
    expect(await run(4)).toEqual([{ resume: "s1", patience: 4 }]);
  });
});
