// Accès mobile (J18, `src/lib/state/remoteControl.ts`) : nom de la session
// claude.ai, table de reconnexion (`localStorage`, try/catch, effacement),
// états du pont, grisage, traduction des refus, plan de reconnexion, QR code.
import { describe, expect, it } from "vitest";
import qrcode from "qrcode-generator";
import {
  DISABLE_REQUEST,
  NEW_CONVERSATION,
  REMOTE_KEY,
  REMOTE_NAME_MAX,
  antennaTone,
  bridgeLabel,
  enableRequest,
  forgetRemote,
  isClaudeUrl,
  isExposed,
  loadRemoteTable,
  migrateRemote,
  OnceAtATime,
  REMOTE_TTL_MS,
  shownUrl,
  qrPath,
  reattachPlan,
  rememberRemote,
  remoteDisabled,
  remoteEntry,
  remoteName,
  translateRemoteError,
  withinMs,
} from "../../src/lib/state/remoteControl";
import type { BridgeState } from "../../src/lib/core/bindings/BridgeState";

/** `localStorage` en mémoire. */
function memory(init: Record<string, string> = {}) {
  const m = new Map(Object.entries(init));
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    raw: () => m.get(REMOTE_KEY) ?? null,
  };
}

/** Stockage qui lève à chaque accès (quota, navigation privée…). */
const broken = {
  getItem: () => {
    throw new Error("refusé");
  },
  setItem: () => {
    throw new Error("refusé");
  },
};

describe("remoteName", () => {
  it("« <projet> · <titre> » avec le titre de la session", () => {
    expect(remoteName("orchestrator", "Accès mobile J18", "dernier prompt")).toBe("orchestrator · Accès mobile J18");
  });

  it("sans titre : dernier prompt tronqué à 40 caractères", () => {
    const n = remoteName("app", null, "a".repeat(60));
    const title = n.slice("app · ".length);
    expect([...title].length).toBe(40);
    expect(title.endsWith("…")).toBe(true);
  });

  it("sans titre ni prompt : « nouvelle conversation »", () => {
    expect(remoteName("app", null, null)).toBe(`app · ${NEW_CONVERSATION}`);
    expect(remoteName("app", "   ", "")).toBe(`app · ${NEW_CONVERSATION}`);
  });

  it("une ligne, sans caractère de contrôle, 100 caractères au plus", () => {
    const n = remoteName("p\r\nx", "titre\u0007 avec\n saut", null);
    expect(n).toBe("p x · titre avec saut");
    // eslint-disable-next-line no-control-regex
    expect(/[\u0000-\u001f]/.test(remoteName("p", "x\ty", null))).toBe(false);
    expect([...remoteName("p".repeat(80), "t".repeat(80), null)].length).toBe(REMOTE_NAME_MAX);
  });

  it("sans caractère de format Unicode (Cf), que l'hôte refuse", () => {
    expect(remoteName("pro​jet", "facture ‮txt.exe", null)).toBe("projet · facture txt.exe");
    expect(remoteName("﻿p", null, "a⁦b⁩­c")).toBe("p · abc");
    expect(remoteName("p", "​‍", null)).toBe(`p · ${NEW_CONVERSATION}`);
    const n = remoteName("p\u{E0041}", "t‎y؜", "x");
    expect(/\p{Cf}/u.test(n)).toBe(false);
    expect(n).toBe("p · ty");
  });
});

describe("table de reconnexion", () => {
  const entry = { bridgeSessionId: "cse_abc", name: "app · titre", at: Date.now() };

  it("écrit, relit et efface une entrée par session_id du CLI", () => {
    const st = memory();
    expect(rememberRemote("sess-1", entry, st)).toBe(true);
    expect(rememberRemote("sess-2", { ...entry, bridgeSessionId: "cse_def" }, st)).toBe(true);
    expect(remoteEntry("sess-1", st)).toEqual(entry);
    expect(JSON.parse(st.raw()!)).toHaveProperty("sess-2");
    expect(forgetRemote("sess-1", st)).toBe(true);
    expect(remoteEntry("sess-1", st)).toBeNull();
    expect(remoteEntry("sess-2", st)?.bridgeSessionId).toBe("cse_def");
    // Effacer une entrée absente : rien à faire, pas d'erreur.
    expect(forgetRemote("inconnue", st)).toBe(true);
    expect(forgetRemote(null, st)).toBe(false);
  });

  it("stockage en erreur ou absent : table vide, jamais d'exception", () => {
    expect(loadRemoteTable(broken)).toEqual({});
    expect(rememberRemote("s", entry, broken)).toBe(false);
    expect(() => forgetRemote("s", broken)).not.toThrow();
    expect(remoteEntry("s", broken)).toBeNull();
    expect(loadRemoteTable(null)).toEqual({});
    expect(rememberRemote("s", entry, null)).toBe(false);
  });

  it("contenu illisible ou entrées invalides écartées", () => {
    expect(loadRemoteTable(memory({ [REMOTE_KEY]: "{pas du json" }))).toEqual({});
    expect(loadRemoteTable(memory({ [REMOTE_KEY]: "[1,2]" }))).toEqual({});
    const t = loadRemoteTable(
      memory({
        [REMOTE_KEY]: JSON.stringify({ ok: entry, vide: { bridgeSessionId: "", name: "x", at: 1 }, faux: { name: 3 } }),
      }),
    );
    expect(Object.keys(t)).toEqual(["ok"]);
  });
});

describe("états du pont", () => {
  const all: BridgeState[] = ["connecting", "ready", "connected", "disconnected", "off", "failed"];

  it("antenne : gris, accent, vert, rouge ; rien coupé ou jamais activé", () => {
    expect(all.map((state) => antennaTone({ state }))).toEqual(["pending", "ready", "connected", "error", null, "error"]);
    expect(antennaTone(null)).toBeNull();
  });

  it("pont actif seulement pendant l'activation, prêt ou connecté", () => {
    expect(all.filter((state) => isExposed({ state }))).toEqual(["connecting", "ready", "connected"]);
    expect(isExposed(null)).toBe(false);
  });

  it("coupé : « déconnectée sur claude.ai »", () => {
    expect(bridgeLabel("off")).toContain("déconnectée sur claude.ai");
  });
});

describe("remoteDisabled", () => {
  const ok = { kind: "conversation" as const, available: true, hasSession: true, status: "Idle" as const, exposed: false };

  it("actif quand le CLI le propose sur une session vivante", () => {
    expect(remoteDisabled(ok)).toBeNull();
  });

  it("grisé si remote_control_available n'est pas vrai", () => {
    expect(remoteDisabled({ ...ok, available: false })).toMatch(/compte claude\.ai/);
    expect(remoteDisabled({ ...ok, available: null })).toMatch(/non annoncé/);
    expect(remoteDisabled({ ...ok, available: undefined })).not.toBeNull();
  });

  it("grisé si la session est arrêtée ou absente", () => {
    expect(remoteDisabled({ ...ok, status: "Exited" })).toBe("session arrêtée");
    expect(remoteDisabled({ ...ok, hasSession: false })).toBe("session arrêtée");
  });

  it("grisé dans l'onglet d'amélioration, même exposé", () => {
    expect(remoteDisabled({ ...ok, kind: "improve" })).toMatch(/amélioration/);
    expect(remoteDisabled({ ...ok, kind: "improve", exposed: true })).toMatch(/amélioration/);
  });

  it("pont actif : couper reste possible", () => {
    expect(remoteDisabled({ ...ok, exposed: true, available: false, status: "Exited" })).toBeNull();
  });
});

describe("translateRemoteError", () => {
  it("refus connus traduits", () => {
    expect(translateRemoteError("Remote Control cannot be enabled from inside a remote session")).toBe(
      "Accès mobile impossible depuis une session distante",
    );
    expect(translateRemoteError("Remote control isn't available in Bedrock yet")).toBe(
      "Accès mobile pas encore disponible dans Bedrock",
    );
    expect(translateRemoteError("Remote Control requires a claude.ai account (API key in use)")).toMatch(
      /comptes claude\.ai/,
    );
  });

  it("sinon le texte brut", () => {
    expect(translateRemoteError("  erreur inattendue du pont ")).toBe("erreur inattendue du pont");
  });
});

describe("requêtes et reconnexion", () => {
  it("activation et coupure", () => {
    expect(enableRequest("app · x")).toEqual({ enabled: true, name: "app · x", reattach_session_id: null });
    expect(enableRequest("app · x", "cse_1")).toEqual({ enabled: true, name: "app · x", reattach_session_id: "cse_1" });
    expect(DISABLE_REQUEST).toEqual({ enabled: false, name: null, reattach_session_id: null });
  });

  it("après une reprise : rattachement si la conversation était exposée", () => {
    const table = { "sess-1": { bridgeSessionId: "cse_old", name: "app · titre", at: 5 } };
    expect(reattachPlan("sess-1", table)).toEqual({ enabled: true, name: "app · titre", reattach_session_id: "cse_old" });
    expect(reattachPlan("sess-2", table)).toBeNull();
    expect(reattachPlan(null, table)).toBeNull();
  });

  it("withinMs : rend vrai à temps, faux après le délai ou en erreur, sans lever", async () => {
    expect(await withinMs(Promise.resolve(1), 50)).toBe(true);
    expect(await withinMs(Promise.reject(new Error("x")), 50)).toBe(false);
    expect(await withinMs(new Promise(() => {}), 10)).toBe(false);
  });
});

describe("lien et QR code", () => {
  it("seuls les liens https://claude.ai/ s'ouvrent", () => {
    expect(isClaudeUrl("https://claude.ai/code/session_01")).toBe(true);
    expect(isClaudeUrl("https://evil.example/claude.ai/")).toBe(false);
    expect(isClaudeUrl("http://claude.ai/code")).toBe(false);
    expect(isClaudeUrl(null)).toBe(false);
  });

  it("QR code d'une URL : tracé des modules sombres de la bibliothèque", () => {
    const url = "https://claude.ai/code/session_01ABCdefGHIjkl";
    const q = qrPath(url);
    const ref = qrcode(0, "M");
    ref.addData(url, "Byte");
    ref.make();
    expect(q.size).toBe(ref.getModuleCount());
    expect(q.size).toBeGreaterThanOrEqual(21);
    // Chaque module sombre est couvert par un rectangle du tracé, et lui seul.
    let dark = 0;
    for (let r = 0; r < q.size; r++) for (let c = 0; c < q.size; c++) if (ref.isDark(r, c)) dark++;
    const covered = [...q.d.matchAll(/M(\d+) (\d+)h(\d+)/g)].reduce((n, m) => n + Number(m[3]), 0);
    expect(covered).toBe(dark);
    // Le motif de repérage en haut à gauche (7 modules sombres sur la première ligne).
    expect(q.d.startsWith("M0 0h7")).toBe(true);
  });
});

// --- Relecture de c5ff84b ------------------------------------------------------

describe("OnceAtATime : double activation", () => {
  it("deux déclenchements concurrents : un seul enabled:true envoyé", async () => {
    const ops = new OnceAtATime<string>();
    const sent: boolean[] = [];
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const activate = () =>
      ops.run("onglet-1", async () => {
        // Comme activateRemote : un `await` (titre) AVANT l'envoi.
        await gate;
        sent.push(true);
        return true;
      });
    const a = activate();
    const b = activate(); // double clic, ou second `/rc`
    expect(ops.has("onglet-1")).toBe(true);
    release();
    expect(await a).toBe(true);
    expect(await b).toBeNull();
    expect(sent).toEqual([true]);
    // Une fois fini, une nouvelle opération repart.
    expect(ops.has("onglet-1")).toBe(false);
    expect(await ops.run("onglet-1", async () => 1)).toBe(1);
  });

  it("autre clé : indépendante ; erreur : la clé est libérée", async () => {
    const ops = new OnceAtATime<string>();
    expect(ops.begin("a")).toBe(true);
    expect(ops.begin("b")).toBe(true);
    expect(ops.begin("a")).toBe(false);
    ops.end("a");
    await expect(ops.run("a", async () => Promise.reject(new Error("x")))).rejects.toThrow("x");
    expect(ops.has("a")).toBe(false);
  });
});

describe("shownUrl : lien filtré à la source", () => {
  it("seul https://claude.ai/ est affiché (copiable, QR)", () => {
    expect(shownUrl("https://claude.ai/code/session_1")).toEqual({ url: "https://claude.ai/code/session_1", unknown: false });
  });

  it("autre adresse : « lien non reconnu », rien d'affiché", () => {
    expect(shownUrl("https://evil.example/code")).toEqual({ url: null, unknown: true });
    expect(shownUrl("javascript:alert(1)")).toEqual({ url: null, unknown: true });
    expect(shownUrl("https://claude.ai.evil.example/")).toEqual({ url: null, unknown: true });
  });

  it("pas encore de lien : ni lien ni avertissement", () => {
    expect(shownUrl(null)).toEqual({ url: null, unknown: false });
    expect(shownUrl(undefined)).toEqual({ url: null, unknown: false });
  });
});

describe("table de reconnexion : expiration et migration", () => {
  function mem(init: Record<string, string> = {}) {
    const m = new Map(Object.entries(init));
    return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), m };
  }

  it("une entrée de plus de 7 jours est ignorée et purgée", () => {
    const now = 1_000_000_000_000;
    const st = mem({
      [REMOTE_KEY]: JSON.stringify({
        vieille: { bridgeSessionId: "cse_v", name: "a · b", at: now - REMOTE_TTL_MS - 1 },
        recente: { bridgeSessionId: "cse_r", name: "a · c", at: now - REMOTE_TTL_MS + 1000 },
      }),
    });
    const t = loadRemoteTable(st, now);
    expect(Object.keys(t)).toEqual(["recente"]);
    // Purgée du stockage, pas seulement ignorée.
    expect(Object.keys(JSON.parse(st.m.get(REMOTE_KEY)!))).toEqual(["recente"]);
    expect(reattachPlan("vieille", t)).toBeNull();
  });

  it("--resume avec un autre session_id : l'entrée passe sous le nouveau, sans orpheline", () => {
    const now = Date.now();
    const st = mem();
    rememberRemote("ancien", { bridgeSessionId: "cse_1", name: "a · b", at: now }, st);
    expect(migrateRemote("ancien", "nouveau", st, now)).toBe(true);
    const t = loadRemoteTable(st, now);
    expect(Object.keys(t)).toEqual(["nouveau"]);
    expect(t.nouveau.bridgeSessionId).toBe("cse_1");
    // Même id, id absent ou entrée inconnue : rien.
    expect(migrateRemote("nouveau", "nouveau", st, now)).toBe(false);
    expect(migrateRemote(null, "x", st, now)).toBe(false);
    expect(migrateRemote("inconnu", "x", st, now)).toBe(false);
  });
});
