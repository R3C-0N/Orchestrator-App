// Formulaire dynamique natif (J19, étape C) : modèle pur de l'encart
// (`src/lib/forms/model.ts`), magasin des formulaires
// (`src/lib/state/forms.svelte.ts`) et coquille des visuels.
// - `messageFor` refait les messages du cœur : mêmes chaînes que
//   `messages_follow_the_skill_format` (`src-tauri/src/state/forms.rs`) ;
// - les réponses se relisent dans ces messages (`answersFrom`), seule trace
//   qui survit à un rechargement ;
// - conditions `si`, versions, question suivante, synthèse ;
// - CSP de la coquille : l'empreinte `sha256` couvre exactement son script.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { FormAnswer } from "../../src/lib/core/bindings/FormAnswer";
import type { FormMessageView } from "../../src/lib/core/bindings/FormMessageView";
import type { FormQuestion } from "../../src/lib/core/bindings/FormQuestion";
import {
  activeList,
  answerFromMessage,
  answersFrom,
  exportName,
  isActive,
  isObsolete,
  isValid,
  looksAnimated,
  formMessageParts,
  messageBody,
  messageFor,
  nextQuestion,
  readFrameMessage,
  synthesisMarkdown,
  withValue,
} from "../../src/lib/forms/model";
import { FormEntry, FormsStore, initialState } from "../../src/lib/state/forms.svelte";
import { SessionStore } from "../../src/lib/state/session.svelte";
import type { CoreEvent } from "../../src/lib/core/bindings/CoreEvent";

const opt = (cle: string, titre: string) => ({ cle, titre, points: [] });

/** Questions du test du cœur `messages_follow_the_skill_format`. */
const CORE_QS: FormQuestion[] = [
  { id: "barre", titre: "Style", type: "unique", version: 1, options: [opt("A", "Discrète"), opt("B", "Colorée")] },
  {
    id: "fonctions",
    titre: "F",
    type: "multiple",
    version: 1,
    max: 3,
    options: [opt("A", "Recherche"), opt("B", "Export"), opt("C", "Hors ligne")],
  },
  { id: "prio", titre: "P", type: "classement", version: 1, options: [opt("A", "Vite"), opt("B", "Bien")] },
  { id: "taille", titre: "T", type: "echelle", version: 1, options: [], echelle: { min: 10, max: 48, unite: "px" } },
  { id: "persistance", titre: "P", type: "unique", version: 2, options: [opt("A", "TOML"), opt("B", "SQLite")] },
];

/** Applique les réponses comme le cœur : message, puis réponses relues dans les messages. */
function play(qs: FormQuestion[], replies: FormAnswer[]): FormMessageView[] {
  const msgs: FormMessageView[] = [];
  for (const r of replies) {
    const b = messageFor(qs, answersFrom(qs, msgs), r);
    const mid = `m${msgs.length + 1}`;
    msgs.push({ mid, q: b.q, tag: b.tag, text: `${b.text} ·m:${mid}`, at: msgs.length, delivered: false });
  }
  return msgs;
}

describe("messages au format du cœur", () => {
  it("reproduit les chaînes de messages_follow_the_skill_format", () => {
    const msgs = play(CORE_QS, [
      { mode: "choix", q: "barre", version: 1, cle: "A", note: "plus sombre" },
      { mode: "choix", q: "barre", version: 1, cle: "B", note: "" },
      { mode: "multiple", q: "fonctions", version: 1, cles: ["A", "C"] },
      { mode: "classement", q: "prio", version: 1, ordre: ["B", "A"] },
      { mode: "echelle", q: "taille", version: 1, valeur: 36 },
      { mode: "combinaison", q: "persistance", version: 2, cles: ["A", "B"], detail: "A → lisible ; B → requêtes" },
      { mode: "decide", q: "persistance", version: 2 },
      { mode: "aucune", q: "barre", version: 1, texte: "trop chargé" },
      { mode: "demande", q: "persistance", version: 2, texte: "et JSON ?" },
      { mode: "note", q: "barre", version: 1, texte: "à revoir" },
      { mode: "fin", remarque: "merci" },
    ]);
    expect(msgs.map((m) => m.text)).toEqual([
      "[CHOIX] barre : A (Discrète). Détail : plus sombre ·m:m1",
      "[CHOIX-MODIFIÉ] barre : B (Colorée) (au lieu de : A (Discrète)) ·m:m2",
      "[CHOIX] fonctions : A (Recherche), C (Hors ligne) ·m:m3",
      "[CHOIX] prio : classement B (Bien) > A (Vite) ·m:m4",
      "[CHOIX] taille : 36 px ·m:m5",
      "[COMBINAISON] persistance (v2) : A + B. Détail : A → lisible ; B → requêtes ·m:m6",
      "[DÉCIDE-MODIFIÉ] persistance (v2) : choisis pour moi (au lieu de : combinaison A + B) ·m:m7",
      "[AUCUNE] barre : trop chargé ·m:m8",
      "[DEMANDE] persistance (v2) : et JSON ? ·m:m9",
      "[NOTE] barre : à revoir ·m:m10",
      "[FIN] 5/5 décisions validées. Remarque finale : merci ·m:m11",
    ]);
  });

  it("refuse comme le cœur : version remplacée, bornes, pas, combinaison, message vide", () => {
    const none = new Map();
    const err = (r: FormAnswer) => () => messageFor(CORE_QS, none, r);
    expect(err({ mode: "choix", q: "persistance", version: 1, cle: "A" })).toThrow(/modifiée par l'agent \(version 2 ; réponse faite sur la version 1\) : réponse à redonner/);
    expect(err({ mode: "multiple", q: "fonctions", version: 1, cles: [] })).toThrow(/hors des bornes/);
    expect(err({ mode: "echelle", q: "taille", version: 1, valeur: 60 })).toThrow(/hors de l'échelle/);
    expect(err({ mode: "echelle", q: "taille", version: 1, valeur: 10.5 })).toThrow(/non alignée sur le pas 1/);
    expect(err({ mode: "combinaison", q: "barre", version: 1, cles: ["A"] })).toThrow(/au moins deux options/);
    expect(err({ mode: "demande", q: "barre", version: 1, texte: "  " })).toThrow(/message vide/);
    expect(err({ mode: "choix", q: "inconnue", version: 1, cle: "A" })).toThrow(/question inconnue/);
  });
});

describe("réponses relues dans les messages", () => {
  const msgs = play(CORE_QS, [
    { mode: "choix", q: "barre", version: 1, cle: "B", note: "plus sombre. Vraiment" },
    { mode: "multiple", q: "fonctions", version: 1, cles: ["A", "C"] },
    { mode: "classement", q: "prio", version: 1, ordre: ["B", "A"] },
    { mode: "echelle", q: "taille", version: 1, valeur: 36, note: "lisible" },
    { mode: "combinaison", q: "persistance", version: 2, cles: ["A", "B"], detail: "x" },
  ]);
  const answers = answersFrom(CORE_QS, msgs);

  it("rend clés, ordre, valeur, résumé et détail", () => {
    expect(answers.get("barre")).toMatchObject({ mode: "choix", cles: ["B"], resume: "B (Colorée)", note: "plus sombre. Vraiment", version: 1 });
    expect(answers.get("fonctions")).toMatchObject({ mode: "multiple", cles: ["A", "C"], resume: "A (Recherche), C (Hors ligne)" });
    expect(answers.get("prio")).toMatchObject({ mode: "classement", cles: ["B"], ordre: ["B", "A"], resume: "B (Bien) > A (Vite)" });
    expect(answers.get("taille")).toMatchObject({ mode: "echelle", valeur: 36, resume: "36 px", note: "lisible" });
    expect(answers.get("persistance")).toMatchObject({ mode: "combinaison", cles: ["A", "B"], version: 2, resume: "combinaison A + B" });
    for (const q of CORE_QS) expect(isValid(q, answers)).toBe(true);
  });

  it("le résumé relu est celui que le cœur cite dans « au lieu de »", () => {
    const more = play(CORE_QS, [
      { mode: "classement", q: "prio", version: 1, ordre: ["B", "A"] },
      { mode: "classement", q: "prio", version: 1, ordre: ["A", "B"] },
    ]);
    expect(more[1].text).toBe("[CHOIX-MODIFIÉ] prio : classement A (Vite) > B (Bien) (au lieu de : B (Bien) > A (Vite)) ·m:m2");
    expect(answerFromMessage(CORE_QS[2], more[1])).toMatchObject({ ordre: ["A", "B"], note: null });
  });

  it("une réponse à une ancienne version est obsolète, et redemandée", () => {
    const v2 = CORE_QS.map((q) => (q.id === "barre" ? { ...q, version: 2, options: [...q.options, opt("C", "Neutre")] } : q));
    const a = answersFrom(v2, msgs);
    const barre = v2[0];
    expect(isValid(barre, a)).toBe(false);
    expect(isObsolete(barre, a)).toBe(true);
    expect(nextQuestion(v2, a, [], null)?.id).toBe("barre");
  });

  it("titres qui se préfixent : le plus long gagne", () => {
    const q: FormQuestion = { id: "x", titre: "X", type: "multiple", version: 1, options: [opt("A", "Rouge"), opt("B", "Rouge vif")] };
    const m = play([q], [{ mode: "multiple", q: "x", version: 1, cles: ["B", "A"] }]);
    expect(answerFromMessage(q, m[0])?.cles).toEqual(["B", "A"]);
  });

  it("titres et détails qui contiennent « . Détail : » ou « (au lieu de : » : lecture exacte", () => {
    const q: FormQuestion = {
      id: "piege",
      titre: "Piège",
      type: "unique",
      version: 1,
      options: [opt("A", "Voir. Détail : faux"), opt("B", "Ici (au lieu de : là)"), opt("C", "Simple")],
    };
    const m = play(
      [q],
      [
        { mode: "choix", q: "piege", version: 1, cle: "A" },
        { mode: "choix", q: "piege", version: 1, cle: "B", note: "vrai détail (au lieu de : rien). Détail : encore" },
        { mode: "choix", q: "piege", version: 1, cle: "C" },
        { mode: "combinaison", q: "piege", version: 1, cles: ["A", "B"], detail: "x). Détail : y" },
        { mode: "decide", q: "piege", version: 1 },
      ],
    );
    expect(m[1].text).toBe(
      "[CHOIX-MODIFIÉ] piege : B (Ici (au lieu de : là)) (au lieu de : A (Voir. Détail : faux)). Détail : vrai détail (au lieu de : rien). Détail : encore ·m:m2",
    );
    const seq = m.map((_, i) => answersFrom([q], m.slice(0, i + 1)).get("piege"));
    expect(seq[0]).toMatchObject({ mode: "choix", cles: ["A"], resume: "A (Voir. Détail : faux)", note: null });
    expect(seq[1]).toMatchObject({ mode: "choix", cles: ["B"], note: "vrai détail (au lieu de : rien). Détail : encore" });
    expect(seq[2]).toMatchObject({ mode: "choix", cles: ["C"], note: null });
    expect(seq[3]).toMatchObject({ mode: "combinaison", cles: ["A", "B"], note: "x). Détail : y" });
    expect(seq[4]).toMatchObject({ mode: "decide", note: null });
    // Sans la réponse précédente : la tête se lit toujours avec les titres connus.
    expect(answerFromMessage(q, m[2])).toMatchObject({ mode: "choix", cles: ["C"], note: null });
  });

  it("texte de la bulle sans étiquette ni mid", () => {
    expect(messageBody("[CHOIX-MODIFIÉ] barre (v2) : B (Colorée) ·m:m12")).toBe("B (Colorée)");
  });
});

describe("conditions, ordre, synthèse", () => {
  const qs: FormQuestion[] = [
    { id: "a", titre: "A", type: "unique", version: 1, options: [opt("A", "Oui"), opt("B", "Non")] },
    { id: "b", titre: "B", type: "unique", version: 1, si: { q: "a", cle: ["A"] }, options: [opt("A", "x"), opt("B", "y")] },
    { id: "c", titre: "C", type: "echelle", version: 1, options: [], echelle: { min: 0, max: 10 }, ordre: 0 },
    { id: "d", titre: "D", type: "unique", version: 1, si: { q: "c", min: 5 }, options: [opt("A", "x"), opt("B", "y")] },
  ];

  it("si sur une clé et sur une valeur d'échelle ; ordre explicite d'abord", () => {
    expect(activeList(qs, new Map()).map((q) => q.id)).toEqual(["c", "a"]);
    const m = play(qs, [
      { mode: "choix", q: "a", version: 1, cle: "A" },
      { mode: "echelle", q: "c", version: 1, valeur: 7 },
    ]);
    const a = answersFrom(qs, m);
    expect(activeList(qs, a).map((q) => q.id)).toEqual(["c", "a", "b", "d"]);
    expect(isActive(qs[1], qs, a)).toBe(true);
    expect(nextQuestion(qs, a, ["b"], "a")?.id).toBe("d");
    expect(() => messageFor(qs, new Map(), { mode: "choix", q: "b", version: 1, cle: "A" })).toThrow(/masquée/);
  });

  it("synthèse Markdown et nom d'export", () => {
    const m = play(qs, [{ mode: "choix", q: "a", version: 1, cle: "B", note: "plus tard" }]);
    const md = synthesisMarkdown("Décisions été", qs, answersFrom(qs, m), "merci", new Date(2026, 10, 27));
    expect(md).toContain("# Décisions été");
    expect(md).toContain("## 2. A\n\n- **Choix** : B (Non)\n- **Remarque** : plus tard");
    expect(md).toContain("## 1. C\n\n- **Choix** : sans réponse");
    expect(md).toContain("## Remarque finale\n\nmerci");
    expect(exportName("Décisions : été 2026 !")).toBe("decisions-ete-2026.md");
  });

  it("visuels : valeur de l'échelle, animation détectée", () => {
    expect(withValue("<b>{{v}} px</b>{{v}}", 36)).toBe("<b>36 px</b>36");
    expect(looksAnimated("<style>@keyframes x{}</style>")).toBe(true);
    expect(looksAnimated('<svg><animate attributeName="x"/></svg>')).toBe(true);
    expect(looksAnimated("<div>fixe</div>")).toBe(false);
  });

  it("état initial d'une question : réponse reprise, défaut de l'échelle", () => {
    const q: FormQuestion = { id: "e", titre: "E", type: "echelle", version: 1, options: [], echelle: { min: 2, max: 9, defaut: 4 } };
    expect(initialState(q, null).valeur).toBe(4);
    const r: FormQuestion = { id: "r", titre: "R", type: "classement", version: 1, options: [opt("A", "a"), opt("B", "b"), opt("C", "c")] };
    expect(initialState(r, { q: "r", version: 1, mode: "classement", cles: ["C"], ordre: ["C", "A"], resume: "", note: null, mid: "m1", at: 0 }).ordre).toEqual(["C", "A", "B"]);
  });
});

describe("messages de l'iframe", () => {
  it("seuls ready, height (bornée) et anim passent", () => {
    expect(readFrameMessage({ src: "orch-visual", v: 1, type: "ready" })).toEqual({ type: "ready" });
    expect(readFrameMessage({ src: "orch-visual", v: 1, type: "height", h: 99999 })).toEqual({ type: "height", h: 4000 });
    expect(readFrameMessage({ src: "orch-visual", v: 1, type: "height", h: -3 })).toEqual({ type: "height", h: 16 });
    expect(readFrameMessage({ src: "orch-visual", v: 1, type: "height", h: "12" })).toBeNull();
    expect(readFrameMessage({ src: "orch-visual", v: 1, type: "invoke", cmd: "x" })).toBeNull();
    expect(readFrameMessage({ src: "autre", v: 1, type: "ready" })).toBeNull();
    expect(readFrameMessage("ready")).toBeNull();
  });

  it("la CSP de la coquille n'autorise que son script, sans réseau", () => {
    const html = readFileSync(new URL("../../src/lib/forms/visual-frame.html", import.meta.url), "utf8");
    const csp = /http-equiv="Content-Security-Policy" content="([^"]+)"/.exec(html)![1];
    expect(csp.startsWith("default-src 'none';")).toBe(true);
    expect(csp).not.toContain("connect-src");
    expect(csp.split(";").find((d) => d.trim().startsWith("script-src"))).not.toContain("unsafe");
    const scripts = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)];
    expect(scripts).toHaveLength(1);
    // Le navigateur normalise les fins de ligne avant de calculer l'empreinte.
    const body = scripts[0][1].replace(/\r\n/g, "\n");
    const hash = createHash("sha256").update(body, "utf8").digest("base64");
    expect(csp).toContain(`script-src 'sha256-${hash}'`);
  });
});

describe("magasin", () => {
  let seq = 0;
  const ev = (body: Record<string, unknown>): CoreEvent => ({ seq: seq++, t: 1000 + seq, session: "s", ...body }) as unknown as CoreEvent;
  const view = (thread = "main", tool = "toolu_f1") => ({
    id: "f1",
    titre: "Essai",
    thread,
    tool_use_id: tool,
    opened_at: 1,
    questions: CORE_QS.slice(0, 2),
  });

  it("fil principal : l'encart remplace l'appel formulaire_ouvrir (t20)", () => {
    seq = 0;
    const s = new SessionStore((cb) => cb());
    const tu = { type: "ToolUse", tool_use_id: "toolu_f1", name: "mcp__orchestrator__formulaire_ouvrir" };
    s.apply([
      ev({ kind: "block_start", thread: "main", msg: "m", index: 1, block: tu }),
      ev({ kind: "block_done", thread: "main", msg: "m", index: 1, block: { ...tu, input: { titre: "Essai" } } }),
      ev({ kind: "form_opened", form: view() }),
      ev({ kind: "tool_result", thread: "main", tool_use_id: "toolu_f1", content: [{ type: "Text", text: "ok" }], is_error: false, meta: null }),
    ]);
    expect(s.rows.map((r) => r.kind)).toEqual(["form"]);
    expect(s.forms.get("f1")?.current).toBe("barre");
  });

  it("sous-agent : encart ajouté au fil, agent en attente, puis annulé", () => {
    seq = 0;
    const s = new SessionStore((cb) => cb());
    s.apply([
      ev({ kind: "form_opened", form: view("toolu_agent", "toolu_f9") }),
      ev({ kind: "form_call", form_id: "f1", tool_use_id: "toolu_w1", thread: "toolu_agent", state: "waiting" }),
    ]);
    expect(s.rows.map((r) => r.kind)).toEqual(["form"]);
    expect(s.forms.waitingThreads).toEqual([{ thread: "toolu_agent" }]);
    expect(s.forms.open.map((f) => f.id)).toEqual(["f1"]);
    s.apply([ev({ kind: "form_call", form_id: "f1", tool_use_id: "toolu_w1", thread: "toolu_agent", state: "cancelled" })]);
    expect(s.forms.waitingThreads).toEqual([]);
    expect(s.forms.get("f1")?.callEnded).toBe("cancelled");
  });

  it("messages, remise, remise annulée (form_requeued), accusé", () => {
    seq = 0;
    const s = new SessionStore((cb) => cb());
    const msg = { mid: "m1", q: "barre", tag: "CHOIX", text: "[CHOIX] barre : A (Discrète) ·m:m1", at: 5, delivered: false };
    s.apply([
      ev({ kind: "form_opened", form: view() }),
      ev({ kind: "form_message", form_id: "f1", message: msg }),
      ev({ kind: "form_delivered", form_id: "f1", mids: ["m1"] }),
    ]);
    const f = s.forms.get("f1")!;
    expect(f.messages[0].delivered).toBe(true);
    expect(f.answers.get("barre")?.cles).toEqual(["A"]);
    s.apply([ev({ kind: "form_requeued", form_id: "f1", mids: ["m1"] })]);
    expect(f.messages[0].delivered).toBe(false);
    s.apply([ev({ kind: "form_changed", form_id: "f1", questions: [], removed: [], acks: [{ mid: "m1", texte: "Noté" }], notes: [] })]);
    expect(f.acks.m1.texte).toBe("Noté");
  });

  it("mise à jour en direct : la saisie en cours garde l'ancienne version à l'écran", () => {
    const store = new FormsStore();
    const f = store.apply({ kind: "form_opened", form: view() }, 1)!;
    f.etat(f.question("barre")!).drafts.dem = "et une option D ?";
    const v2 = { ...CORE_QS[0], version: 2, options: [...CORE_QS[0].options, opt("C", "Neutre")] };
    store.apply({ kind: "form_changed", form_id: "f1", questions: [v2], removed: [], acks: [], notes: [] }, 2);
    expect(f.pendingUpdate).toBe(true);
    expect(f.shownQuestion?.version).toBe(1);
    f.acceptUpdate();
    expect(f.shownQuestion?.version).toBe(2);
    expect(f.etats.barre.drafts.dem).toBe("et une option D ?");
    // Sans saisie : nouvelle version affichée tout de suite.
    const v3 = { ...v2, version: 3 };
    f.etats.barre.drafts.dem = "";
    store.apply({ kind: "form_changed", form_id: "f1", questions: [v3], removed: [], acks: [], notes: [] }, 3);
    expect(f.pendingUpdate).toBe(false);
    expect(f.shownQuestion?.version).toBe(3);
  });

  it("mise à jour en direct : sélection, classement et valeur non validés comptent comme saisie", () => {
    const qs: FormQuestion[] = [
      CORE_QS[1],
      CORE_QS[2],
      { ...CORE_QS[3], echelle: { min: 10, max: 48, unite: "px", defaut: 12 } },
    ];
    const bump = (q: FormQuestion): FormQuestion => ({ ...q, version: 2, titre: `${q.titre} v2` });
    for (const [i, touch] of [
      (f: FormEntry) => (f.etat(qs[0]).selection = ["A"]),
      (f: FormEntry) => (f.etat(qs[1]).ordre = ["B", "A"]),
      (f: FormEntry) => (f.etat(qs[2]).valeur = 30),
    ].entries()) {
      const store = new FormsStore();
      const f = store.apply({ kind: "form_opened", form: { ...view(), questions: qs } }, 1)!;
      f.goTo(qs[i].id);
      expect(f.typing(qs[i].id)).toBe(false);
      touch(f);
      expect(f.typing(qs[i].id)).toBe(true);
      store.apply({ kind: "form_changed", form_id: "f1", questions: [bump(qs[i])], removed: [], acks: [], notes: [] }, 2);
      expect(f.pendingUpdate).toBe(true);
      expect(f.shownQuestion?.version).toBe(1);
    }
  });

  it("réponse refusée pour version, ou question quittée : l'ancienne version n'est plus gardée", () => {
    const store = new FormsStore();
    const f = store.apply({ kind: "form_opened", form: view() }, 1)!;
    const v2 = { ...CORE_QS[0], version: 2, options: [...CORE_QS[0].options, opt("C", "Neutre")] };
    f.etat(f.question("barre")!).drafts.note = "en cours";
    store.apply({ kind: "form_changed", form_id: "f1", questions: [v2], removed: [], acks: [], notes: [] }, 2);
    expect(f.pendingUpdate).toBe(true);
    f.versionRefused("barre", "question barre modifiée par l'agent (version 2 ; réponse faite sur la version 1) : réponse à redonner");
    expect(f.pendingUpdate).toBe(false);
    expect(f.shownQuestion?.version).toBe(2);
    expect(f.status).toMatchObject({ kind: "err", q: "barre" });
    expect(f.status?.text).toContain("nouvelle version");
    expect(f.etats.barre.drafts.note).toBe("en cours");
    // Quitter la question gardée dans son ancienne version : nouvelle version au retour.
    const v3 = { ...v2, version: 3 };
    store.apply({ kind: "form_changed", form_id: "f1", questions: [v3], removed: [], acks: [], notes: [] }, 3);
    expect(f.shownQuestion?.version).toBe(2);
    f.goTo("fonctions");
    expect(f.shown).toEqual({});
    f.goTo("barre");
    expect(f.shownQuestion?.version).toBe(3);
  });

  it("question ajoutée sur la synthèse automatique : ouverte d'office ; plus tard, navigation", () => {
    const store = new FormsStore();
    const f = store.apply({ kind: "form_opened", form: { ...view(), questions: [] } }, 1)!;
    expect(f.current).toBeNull();
    expect(f.synthAuto).toBe(true);
    store.apply({ kind: "form_changed", form_id: "f1", questions: CORE_QS.slice(0, 2), removed: [], acks: [], notes: [] }, 2);
    expect(f.current).toBe("barre");
    f.skip("barre");
    expect(f.current).toBe("fonctions");
    expect(f.later).toEqual(["barre"]);
    f.neighbor(1);
    expect(f.current).toBeNull();
    f.neighbor(-1);
    expect(f.current).toBe("fonctions");
    store.apply({ kind: "form_changed", form_id: "f1", questions: [], removed: ["fonctions"], acks: [], notes: [] }, 3);
    expect(f.current).not.toBe("fonctions");
  });
});

describe("contrat de l'étape B : reprise, remise annulée, pas devant l'app, messages Form", () => {
  let seq = 0;
  const ev = (body: Record<string, unknown>): CoreEvent => ({ seq: seq++, t: 1000 + seq, session: "s", ...body }) as unknown as CoreEvent;
  const form = (thread = "main", tool = "toolu_f1") => ({ id: "f1", titre: "Essai", thread, tool_use_id: tool, opened_at: 1, questions: CORE_QS.slice(0, 2) });
  const restored = (thread = "main", tool = "toolu_f1") =>
    ev({
      kind: "form_restored",
      form: form(thread, tool),
      messages: [{ mid: "m1", q: "barre", tag: "CHOIX", text: "[CHOIX] barre : A (Discrète) ·m:m1", at: 5, delivered: true }],
      acks: [{ mid: "m1", texte: "Noté" }],
      notes: [{ q: "barre", texte: "merci" }],
      finished: true,
    });
  const toolDone = (id: string, name = "mcp__orchestrator__formulaire_ouvrir") =>
    ev({ kind: "block_done", thread: "main", msg: `msg_${id}`, index: 0, block: { type: "ToolUse", tool_use_id: id, name, input: {} } });
  const user = (text: string, origin = "History") => ev({ kind: "user_message", thread: "main", uuid: null, text, origin });

  it("form_restored avant l'historique : l'encart rejoint la place de son appel", () => {
    seq = 0;
    const s = new SessionStore((cb) => cb());
    s.apply([ev({ kind: "status", state: "Idle" }), restored()]);
    expect(s.rows.map((r) => r.kind)).toEqual(["form"]);
    s.apply([user("avant"), toolDone("toolu_f1"), user("après")]);
    expect(s.rows.map((r) => r.kind)).toEqual(["user", "form", "user"]);
    // L'appel n'a pas de ligne à lui ; son résultat ne crée rien.
    s.apply([ev({ kind: "tool_result", thread: "main", tool_use_id: "toolu_f1", content: [], is_error: false, meta: null })]);
    expect(s.rows.map((r) => r.kind)).toEqual(["user", "form", "user"]);
    const f = s.forms.get("f1")!;
    expect(f.interrupted).toBe(true);
    expect(f.finished).toBe(true);
    expect(f.needsAnswer).toBe(false);
    expect(f.answers.get("barre")?.cles).toEqual(["A"]);
    expect(f.acks.m1.texte).toBe("Noté");
    expect(f.notes.map((n) => n.texte)).toEqual(["merci"]);
    expect(s.forms.open).toEqual([]);
  });

  it("form_restored après l'historique : remplace la ligne de l'appel ; sous-agent : sous l'appel Agent", () => {
    seq = 0;
    const s = new SessionStore((cb) => cb());
    s.apply([user("avant"), toolDone("toolu_f1"), user("après"), restored()]);
    expect(s.rows.map((r) => r.kind)).toEqual(["user", "form", "user"]);

    const t = new SessionStore((cb) => cb());
    t.apply([restored("toolu_agent", "toolu_f9"), user("avant"), toolDone("toolu_agent", "Agent"), user("après")]);
    expect(t.rows.map((r) => r.kind)).toEqual(["user", "tool", "form", "user"]);
    const u = new SessionStore((cb) => cb());
    u.apply([user("avant"), toolDone("toolu_agent", "Agent"), user("après"), restored("toolu_agent", "toolu_f9")]);
    expect(u.rows.map((r) => r.kind)).toEqual(["user", "tool", "form", "user"]);
  });

  it("form_requeued, état away, message d'origine Form", () => {
    seq = 0;
    const s = new SessionStore((cb) => cb());
    const msg = { mid: "m1", q: "barre", tag: "CHOIX", text: "[CHOIX] barre : A (Discrète) ·m:m1", at: 5, delivered: true };
    s.apply([
      ev({ kind: "form_opened", form: form("toolu_agent", "toolu_f9") }),
      ev({ kind: "form_message", form_id: "f1", message: msg }),
      ev({ kind: "form_requeued", form_id: "f1", mids: ["m1"] }),
      ev({ kind: "form_call", form_id: "f1", tool_use_id: "toolu_w1", thread: "toolu_agent", state: "away" }),
    ]);
    const f = s.forms.get("f1")!;
    expect(f.messages[0].delivered).toBe(false);
    expect(f.waiting).toBe(false);
    expect(f.callEnded).toBe("away");
    s.apply([user("Formulaire f1 « Essai » :\n[CHOIX] barre : A (Discrète) ·m:m1", "Form")]);
    expect(s.rows.at(-1)).toMatchObject({ kind: "user", origin: "Form" });
  });

  it("message Form : en-tête et lignes sans mid ; plusieurs formulaires", () => {
    expect(formMessageParts("Formulaire f1 « Essai » :\n[CHOIX] barre : A (Discrète) ·m:m1\n[NOTE] barre : n ·m:m2")).toEqual({
      header: "Formulaire f1 « Essai »",
      lines: ["[CHOIX] barre : A (Discrète)", "[NOTE] barre : n"],
    });
    const two = formMessageParts("Formulaire f1 « A » :\n[CHOIX] x : A (a) ·m:m1\n\nFormulaire f2 « B » (interrompu : session précédente), réponses renvoyées :\n[FIN] 1/1 décisions validées ·m:m1");
    expect(two.header).toBe("2 formulaires");
    expect(two.lines).toEqual(["[CHOIX] x : A (a)", "[FIN] 1/1 décisions validées"]);
  });
});
