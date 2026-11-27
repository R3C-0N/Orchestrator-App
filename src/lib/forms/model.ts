// Formulaire dynamique natif (J19, spec décision 27) : modèle pur de
// l'encart, repris du moteur du skill `formulaire-dynamique`
// (`assets/formulaire.html`) : réponses valables, questions conditionnelles
// (`si`), versions, résumé, question suivante, synthèse Markdown.
//
// Les réponses ne sont pas tenues à part : elles se **déduisent des
// messages** (`form_message`) que le cœur a fabriqués (`[CHOIX] id (vN) :
// A (titre) ·m:m1`…), seule trace qui survit à un rechargement de
// l'interface. `messageFor` refait ce texte comme le cœur
// (`state/forms.rs`, `build_message`) : il sert au mode simulé et aux
// tests, qui le comparent aux chaînes du cœur.

import type { FormAnswer } from "../core/bindings/FormAnswer";
import type { FormMessageView } from "../core/bindings/FormMessageView";
import type { FormOption } from "../core/bindings/FormOption";
import type { FormQuestion } from "../core/bindings/FormQuestion";
import type { FormQuestionKind } from "../core/bindings/FormQuestionKind";

/** Outil MCP qui ouvre un formulaire : son appel est remplacé par l'encart. */
export const FORM_OPEN_TOOL = "mcp__orchestrator__formulaire_ouvrir";
/** Outils du serveur de l'app (`orchestrator`). */
export const FORM_TOOL_PREFIX = "mcp__orchestrator__formulaire_";

/** Réponse retenue pour une question, déduite d'un message. */
export type StoredAnswer = {
  q: string;
  version: number;
  mode: "choix" | "multiple" | "classement" | "echelle" | "combinaison" | "decide" | "inconnu";
  /** Clés qui satisfont un `si` (classement : la première place ; décide : aucune). */
  cles: string[];
  /** Classement complet. */
  ordre?: string[];
  valeur?: number;
  /** Résumé du moteur (`resume`) : « A (titre) », « 36 px », « combinaison A + B »… */
  resume: string;
  /** « Détail : … » du message. */
  note: string | null;
  mid: string;
  at: number;
};

export type Answers = ReadonlyMap<string, StoredAnswer>;

export const kindOf = (q: FormQuestion): FormQuestionKind => q.type ?? "unique";
export const versionOf = (q: FormQuestion): number => q.version ?? 1;
export const optionOf = (q: FormQuestion, cle: string): FormOption | undefined => q.options.find((o) => o.cle === cle);
const vtag = (q: FormQuestion) => (versionOf(q) > 1 ? ` (v${versionOf(q)})` : "");

/** Visuel d'une échelle : `{{v}}` remplacé par la valeur courante. */
export function withValue(html: string | undefined, v: number | string | null | undefined): string {
  return String(html ?? "").replace(/\{\{v\}\}/g, v === null || v === undefined ? "" : String(v));
}

/** Animation détectée dans le HTML (« Rejouer », « Ralenti ×4 »), comme le moteur du skill. */
export function looksAnimated(html: string | undefined): boolean {
  return /@keyframes|animation\s*:|<animate|<set\b/i.test(html ?? "");
}

/** Réponse valable pour la version courante (`valide` du moteur). */
export function isValid(q: FormQuestion, answers: Answers): boolean {
  const r = answers.get(q.id);
  if (!r || r.version !== versionOf(q)) return false;
  if (r.mode === "choix" && !optionOf(q, r.cles[0] ?? "")) return false;
  return true;
}

/** Réponse donnée à une version précédente : à redemander. */
export const isObsolete = (q: FormQuestion, answers: Answers): boolean => answers.has(q.id) && !isValid(q, answers);

/** Question affichée compte tenu des conditions `si` (`actif` du moteur). */
export function isActive(q: FormQuestion, all: readonly FormQuestion[], answers: Answers, seen: string[] = []): boolean {
  const s = q.si;
  if (!s) return true;
  const src = all.find((x) => x.id === s.q);
  if (!src || seen.includes(src.id)) return false;
  if (!isActive(src, all, answers, [...seen, q.id]) || !isValid(src, answers)) return false;
  const r = answers.get(src.id)!;
  if (s.min != null || s.max != null) {
    const v = Number(r.valeur);
    return (s.min == null || v >= s.min) && (s.max == null || v <= s.max);
  }
  return (s.cle ?? []).some((c) => r.cles.includes(c));
}

/** Questions dans l'ordre (`ordre`, puis ordre d'arrivée). */
export function ordered(questions: readonly FormQuestion[]): FormQuestion[] {
  return questions
    .map((q, i) => ({ q, i }))
    .sort((a, b) => (a.q.ordre ?? Infinity) - (b.q.ordre ?? Infinity) || a.i - b.i)
    .map((x) => x.q);
}

/** Questions affichées (`liste` du moteur). */
export function activeList(questions: readonly FormQuestion[], answers: Answers): FormQuestion[] {
  const all = ordered(questions);
  return all.filter((q) => isActive(q, all, answers));
}

/** Prochaine question sans réponse ni « plus tard », après `afterId`, en boucle ; `null` : synthèse. */
export function nextQuestion(
  questions: readonly FormQuestion[],
  answers: Answers,
  later: readonly string[],
  afterId: string | null,
): FormQuestion | null {
  const L = activeList(questions, answers);
  const i = afterId === null ? -1 : L.findIndex((q) => q.id === afterId);
  return [...L.slice(i + 1), ...L.slice(0, i + 1)].find((q) => !isValid(q, answers) && !later.includes(q.id)) ?? null;
}

/** (tranchées, affichées), comme `Form::progress` du cœur. */
export function progress(questions: readonly FormQuestion[], answers: Answers): { done: number; total: number } {
  const L = activeList(questions, answers);
  return { done: L.filter((q) => isValid(q, answers)).length, total: L.length };
}

// --- Messages -> réponses ---------------------------------------------------

const HEAD = /^\[(CHOIX|COMBINAISON|DÉCIDE)(-MODIFIÉ)?\] (\S+?)(?: \(v(\d+)\))? : ([\s\S]*)$/;

/** Texte sans `·m:<mid>` final. */
export function stripMid(text: string): string {
  return text.replace(/ ·m:\S+$/, "");
}

/** Suite `A (titre)<sep>C (titre)…` lue au début de `s` ; `null` si rien ne correspond. */
function readSeries(q: FormQuestion, s: string, sep: string): { cles: string[]; len: number } | null {
  const cles: string[] = [];
  let pos = 0;
  for (;;) {
    // Le titre le plus long d'abord (un titre peut en préfixer un autre).
    const o = [...q.options]
      .sort((a, b) => b.titre.length - a.titre.length)
      .find((x) => s.startsWith(`${x.cle} (${x.titre})`, pos));
    if (!o) return cles.length ? { cles, len: pos - (cles.length ? sep.length : 0) } : null;
    cles.push(o.cle);
    pos += `${o.cle} (${o.titre})`.length;
    if (!s.startsWith(sep, pos)) return { cles, len: pos };
    pos += sep.length;
  }
}

const INSTEAD = " (au lieu de : ";
const DETAIL = ". Détail : ";

/**
 * Suite d'une réponse après sa tête (`rest` lu à partir de `fin`) :
 * ` (au lieu de : <avant>)` si `-MODIFIÉ`, puis `. Détail : <détail>`
 * facultatif ; `null` si la suite ne colle pas. `avant` (`before`) est le
 * résumé de la réponse précédente, connu en relisant les messages dans
 * l'ordre : la lecture reste exacte quand un titre d'option, l'ancienne
 * réponse ou le détail contiennent ` (au lieu de : ` ou `. Détail : `.
 */
function readTail(rest: string, fin: number, modified: boolean, before: string | null): { note: string | null } | null {
  let t = rest.slice(fin);
  if (modified) {
    if (!t.startsWith(INSTEAD)) return null;
    t = t.slice(INSTEAD.length);
    if (before !== null && (t === `${before})` || t.startsWith(`${before})${DETAIL}`))) t = t.slice(before.length + 1);
    else {
      // Réponse précédente inconnue : première `)` suivie du détail, sinon `)` finale.
      const i = t.indexOf(`)${DETAIL}`);
      if (i >= 0) t = t.slice(i + 1);
      else if (t.endsWith(")")) t = "";
      else return null;
    }
  }
  if (t === "") return { note: null };
  return t.startsWith(DETAIL) ? { note: t.slice(DETAIL.length) } : null;
}

/**
 * Réponse portée par un message `[CHOIX]`, `[COMBINAISON]` ou `[DÉCIDE]`
 * (`-MODIFIÉ` compris) pour la question `q` ; `null` pour un autre message.
 * `prev` : réponse retenue avant ce message (son résumé est le « au lieu
 * de » écrit par le cœur). La tête se lit avec les clés et titres connus de
 * la question, la suite après elle seulement (`readTail`). Un message
 * illisible avec la question actuelle (options d'une ancienne version)
 * donne le mode `inconnu`, avec sa version.
 */
export function answerFromMessage(q: FormQuestion, m: FormMessageView, prev: StoredAnswer | null = null): StoredAnswer | null {
  const h = HEAD.exec(stripMid(m.text));
  if (!h || h[3] !== q.id) return null;
  const [, tag, modif, , v, rest] = h;
  const version = v ? Number(v) : 1;
  const base = { q: q.id, version, mid: m.mid, at: m.at };
  // Le cœur écrit « au lieu de » avec la réponse valable de la même version.
  const before = prev && prev.version === version ? prev.resume : null;
  /** Suite lue après une tête de longueur `fin`. */
  const after = (fin: number) => readTail(rest, fin, modif !== undefined, before);
  const unknown = (): StoredAnswer => {
    let end = rest.length;
    for (const cut of [INSTEAD, DETAIL]) {
      const i = rest.indexOf(cut);
      if (i >= 0) end = Math.min(end, i);
    }
    const di = rest.indexOf(DETAIL);
    return { ...base, mode: "inconnu", cles: [], resume: rest.slice(0, end), note: di >= 0 ? rest.slice(di + DETAIL.length) : null };
  };
  if (tag === "DÉCIDE") {
    const head = "choisis pour moi";
    const r = rest.startsWith(head) ? after(head.length) : null;
    return { ...base, mode: "decide", cles: [], resume: "je laisse Claude décider", note: r?.note ?? null };
  }
  if (tag === "COMBINAISON") {
    // Clés des options jointes par « + » (la plus longue d'abord).
    const keys = q.options.map((o) => o.cle).sort((a, b) => b.length - a.length);
    const cles: string[] = [];
    let pos = 0;
    for (;;) {
      const k = keys.find((x) => rest.startsWith(x, pos));
      if (!k) return unknown();
      cles.push(k);
      pos += k.length;
      if (rest.startsWith(" + ", pos)) pos += 3;
      else break;
    }
    const r = cles.length >= 2 ? after(pos) : null;
    if (!r) return unknown();
    return { ...base, mode: "combinaison", cles, resume: `combinaison ${cles.join(" + ")}`, note: r.note };
  }
  switch (kindOf(q)) {
    case "unique": {
      const s = readSeries(q, rest, "\u0000");
      const r = s && s.cles.length === 1 ? after(s.len) : null;
      if (!s || !r) return unknown();
      const o = optionOf(q, s.cles[0])!;
      return { ...base, mode: "choix", cles: s.cles, resume: `${o.cle} (${o.titre})`, note: r.note };
    }
    case "multiple": {
      const none = rest.startsWith("aucune") ? after("aucune".length) : null;
      if (none) return { ...base, mode: "multiple", cles: [], resume: "aucune", note: none.note };
      const s = readSeries(q, rest, ", ");
      const r = s ? after(s.len) : null;
      if (!s || !r) return unknown();
      return { ...base, mode: "multiple", cles: s.cles, resume: rest.slice(0, s.len), note: r.note };
    }
    case "classement": {
      const p = "classement ";
      if (!rest.startsWith(p)) return unknown();
      const s = readSeries(q, rest.slice(p.length), " > ");
      const r = s ? after(p.length + s.len) : null;
      if (!s || !r) return unknown();
      return {
        ...base,
        mode: "classement",
        cles: s.cles.slice(0, 1),
        ordre: s.cles,
        resume: rest.slice(p.length, p.length + s.len),
        note: r.note,
      };
    }
    case "echelle": {
      const n = /^-?\d+(?:\.\d+)?(?:e[+-]?\d+)?/i.exec(rest);
      if (!n) return unknown();
      const valeur = Number(n[0]);
      const unite = q.echelle?.unite?.trim();
      const resume = unite ? `${n[0]} ${unite}` : n[0];
      const r = rest.startsWith(resume) ? after(resume.length) : null;
      if (!r) return unknown();
      return { ...base, mode: "echelle", cles: [], valeur, resume, note: r.note };
    }
  }
  return unknown();
}

/** Réponse retenue de chaque question : la dernière de ses messages de réponse. */
export function answersFrom(questions: readonly FormQuestion[], messages: readonly FormMessageView[]): Map<string, StoredAnswer> {
  const byId = new Map(questions.map((q) => [q.id, q]));
  const out = new Map<string, StoredAnswer>();
  for (const m of messages) {
    if (!m.q) continue;
    const q = byId.get(m.q);
    if (!q) continue;
    const a = answerFromMessage(q, m, out.get(q.id) ?? null);
    if (a) out.set(q.id, a);
  }
  return out;
}

/** Texte d'un message sans étiquette ni `·m:` (bulle de l'échange). */
export function messageBody(text: string): string {
  return stripMid(text).replace(/^\[[^\]]+\]\s*[^:]*?:\s*/, "");
}

/**
 * Message utilisateur d'origine `Form` (réponses remises au fil principal
 * par le cœur, un bloc par formulaire : « Formulaire fN « titre » : » puis
 * une ligne par message) : en-tête affiché replié et lignes, sans `·m:`.
 */
export function formMessageParts(text: string): { header: string; lines: string[] } {
  const heads: string[] = [];
  const lines: string[] = [];
  for (const block of text.replace(/\r\n/g, "\n").split(/\n{2,}/)) {
    const [first, ...rest] = block.split("\n");
    if (/^Formulaire \S+ « /.test(first)) {
      heads.push(first.replace(/\s*:\s*$/, ""));
      lines.push(...rest);
    } else lines.push(first, ...rest);
  }
  const kept = lines.map(stripMid).filter((l) => l.trim() !== "");
  const header = heads.length === 1 ? heads[0] : heads.length ? `${heads.length} formulaires` : "Réponses de formulaire";
  return { header, lines: kept };
}

// --- Réponse -> message (comme le cœur) ---------------------------------------

/** Message fabriqué par le cœur pour une réponse, sans `·m:<mid>`. */
export type Built = { q: string | null; tag: string; text: string };

const clean = (s: string | null | undefined): string | null => {
  const t = (s ?? "").trim();
  return t ? t : null;
};
const distinct = (xs: readonly string[]) => new Set(xs).size === xs.length;

/**
 * Message d'une réponse, au format du cœur (`state/forms.rs`,
 * `build_message`) ; lève une `Error` (même message que le cœur) pour une
 * réponse invalide.
 */
export function messageFor(questions: readonly FormQuestion[], answers: Answers, a: FormAnswer): Built {
  const qref = (id: string) => {
    const q = questions.find((x) => x.id === id);
    if (!q) throw new Error(`question inconnue : ${id}`);
    return q;
  };
  // Version vue par l'utilisateur ; question masquée par son `si`.
  if (a.mode !== "fin") {
    const q = qref(a.q);
    if (a.version !== versionOf(q))
      throw new Error(
        `question ${q.id} modifiée par l'agent (version ${versionOf(q)} ; réponse faite sur la version ${a.version}) : réponse à redonner`,
      );
    if (!isActive(q, ordered(questions), answers))
      throw new Error(`question ${q.id} masquée (condition si non remplie) : pas de réponse possible`);
  }
  const title = (q: FormQuestion, cle: string) => {
    const o = optionOf(q, cle);
    if (!o) throw new Error(`question ${q.id} : option inconnue : ${cle}`);
    return o.titre;
  };
  const listed = (q: FormQuestion, cles: readonly string[], sep: string) =>
    cles.map((c) => `${c} (${title(q, c)})`).join(sep);
  const expect = (q: FormQuestion, k: FormQuestionKind) => {
    if (kindOf(q) !== k) throw new Error(`question ${q.id} : réponse de type ${k} pour une question ${kindOf(q)}`);
  };
  const reply = (q: FormQuestion, tag: string, tete: string, detail: string | null): Built => {
    const before = isValid(q, answers) ? answers.get(q.id)!.resume : null;
    let text = `[${tag}${before !== null ? "-MODIFIÉ" : ""}] ${q.id}${vtag(q)} : ${tete}`;
    if (before !== null) text += ` (au lieu de : ${before})`;
    if (detail) text += `. Détail : ${detail}`;
    return { q: q.id, tag, text };
  };
  const plain = (q: FormQuestion, tag: string, texte: string): Built => {
    const t = texte.trim();
    if (!t) throw new Error(`question ${q.id} : message vide`);
    return { q: q.id, tag, text: `[${tag}] ${q.id}${vtag(q)} : ${t}` };
  };
  switch (a.mode) {
    case "choix": {
      const q = qref(a.q);
      expect(q, "unique");
      return reply(q, "CHOIX", `${a.cle} (${title(q, a.cle)})`, clean(a.note));
    }
    case "multiple": {
      const q = qref(a.q);
      expect(q, "multiple");
      if (!distinct(a.cles)) throw new Error(`question ${q.id} : option en double`);
      const n = a.cles.length;
      if (n < (q.min ?? 1) || (q.max != null && n > q.max))
        throw new Error(`question ${q.id} : ${n} option(s) retenue(s), hors des bornes`);
      return reply(q, "CHOIX", n ? listed(q, a.cles, ", ") : "aucune", clean(a.note));
    }
    case "classement": {
      const q = qref(a.q);
      expect(q, "classement");
      const complete =
        a.ordre.length === q.options.length && distinct(a.ordre) && q.options.every((o) => a.ordre.includes(o.cle));
      if (!complete) throw new Error(`question ${q.id} : le classement doit ordonner toutes les options`);
      return reply(q, "CHOIX", `classement ${listed(q, a.ordre, " > ")}`, clean(a.note));
    }
    case "echelle": {
      const q = qref(a.q);
      expect(q, "echelle");
      const e = q.echelle;
      if (!e) throw new Error("échelle sans bornes");
      if (!Number.isFinite(a.valeur) || a.valeur < e.min || a.valeur > e.max)
        throw new Error(`question ${q.id} : valeur hors de l'échelle`);
      // Pas du curseur (1 par défaut), compté à partir de `min`.
      const pas = e.pas ?? 1;
      const k = (a.valeur - e.min) / pas;
      if (Math.abs(k - Math.round(k)) > 1e-6)
        throw new Error(`question ${q.id} : valeur ${a.valeur} non alignée sur le pas ${pas} (à partir de ${e.min})`);
      const u = clean(e.unite);
      return reply(q, "CHOIX", u ? `${a.valeur} ${u}` : String(a.valeur), clean(a.note));
    }
    case "combinaison": {
      const q = qref(a.q);
      if (a.cles.length < 2 || !distinct(a.cles))
        throw new Error(`question ${q.id} : une combinaison prend au moins deux options distinctes`);
      for (const c of a.cles) title(q, c);
      return reply(q, "COMBINAISON", a.cles.join(" + "), clean(a.detail));
    }
    case "decide":
      return reply(qref(a.q), "DÉCIDE", "choisis pour moi", null);
    case "aucune":
      return plain(qref(a.q), "AUCUNE", a.texte);
    case "demande":
      return plain(qref(a.q), "DEMANDE", a.texte);
    case "note":
      return plain(qref(a.q), "NOTE", a.texte);
    case "fin": {
      const { done, total } = progress(questions, answers);
      let text = `[FIN] ${done}/${total} décisions validées`;
      const r = clean(a.remarque);
      if (r) text += `. Remarque finale : ${r}`;
      return { q: null, tag: "FIN", text };
    }
  }
}

// --- Synthèse ------------------------------------------------------------------

/** Synthèse en Markdown (`markdown` du moteur du skill). */
export function synthesisMarkdown(
  titre: string,
  questions: readonly FormQuestion[],
  answers: Answers,
  remarque: string,
  date: Date = new Date(),
): string {
  const L = activeList(questions, answers);
  let md = `# ${titre}\n\n_Décisions du ${date.toLocaleDateString("fr-FR")}_\n\n`;
  L.forEach((q, i) => {
    const ok = isValid(q, answers);
    const r = answers.get(q.id);
    md += `## ${i + 1}. ${q.titre}\n\n- **Choix** : ${ok && r ? r.resume : "sans réponse"}\n`;
    if (ok && r?.note) md += `- **Remarque** : ${r.note}\n`;
    md += "\n";
  });
  const rem = remarque.trim();
  if (rem) md += `## Remarque finale\n\n${rem}\n`;
  return md;
}

/** Nom de fichier de l'export (titre sans accents ni ponctuation). */
export function exportName(titre: string): string {
  const base = titre
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[^\w-]+/g, "-")
    .replace(/^-|-$/g, "")
    .toLowerCase();
  return (base || "decisions") + ".md";
}

/** Empreinte d'une question (mise à jour en direct : « l'agent l'a modifiée »). */
export const fingerprint = (q: FormQuestion | undefined | null): string => (q ? JSON.stringify(q) : "");

// --- Messages de l'iframe des visuels -----------------------------------------

/** Hauteur d'un visuel : bornes de ce que l'iframe peut demander. */
export const FRAME_MIN_H = 16;
export const FRAME_MAX_H = 4000;

export type FrameMessage = { type: "ready" } | { type: "height"; h: number } | { type: "anim"; on: boolean };

/**
 * Message d'une iframe de visuel, validé : seulement `ready`, `height`
 * (bornée) et `anim` ; tout le reste est ignoré (`null`).
 */
export function readFrameMessage(data: unknown): FrameMessage | null {
  if (!data || typeof data !== "object") return null;
  const d = data as Record<string, unknown>;
  if (d.src !== "orch-visual" || d.v !== 1) return null;
  if (d.type === "ready") return { type: "ready" };
  if (d.type === "anim") return { type: "anim", on: d.on === true };
  if (d.type === "height" && typeof d.h === "number" && Number.isFinite(d.h))
    return { type: "height", h: Math.min(FRAME_MAX_H, Math.max(FRAME_MIN_H, Math.round(d.h))) };
  return null;
}
