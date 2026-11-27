// Formulaires dynamiques d'une session (J19, spec décision 27) : état de
// chaque formulaire tel que les événements `form_*` du cœur le décrivent,
// plus l'état de l'encart (question affichée, brouillons, « plus tard »,
// statut, annonces). Les brouillons vivent ici et non dans le composant :
// l'encart est une ligne virtualisée, démontée quand elle sort de la vue.
//
// Règles du moteur du skill reprises :
// - une question à la fois ; après une réponse, la suivante sans réponse
//   (en boucle), sinon la synthèse ;
// - mise à jour en direct sans perdre la saisie : si l'agent modifie la
//   question affichée pendant que l'utilisateur écrit, l'ancienne reste
//   affichée avec un bandeau « Afficher la nouvelle version » ;
// - « plus tard » : la question est passée pour cette visite, rien n'est
//   envoyé ;
// - formulaire **interrompu** (`form_restored`, processus précédent de la
//   conversation reprise) : lecture seule, ses réponses peuvent repartir au
//   fil principal (`form_resend`).

import type { EventBody } from "../core/bindings/EventBody";
import type { FormAck } from "../core/bindings/FormAck";
import type { FormCallState } from "../core/bindings/FormCallState";
import type { FormMessageView } from "../core/bindings/FormMessageView";
import type { FormQuestion } from "../core/bindings/FormQuestion";
import type { FormView } from "../core/bindings/FormView";
import {
  activeList,
  answersFrom,
  fingerprint,
  isActive,
  isValid,
  nextQuestion,
  ordered,
  progress,
  type StoredAnswer,
} from "../forms/model";

type Ev<K extends string> = Extract<EventBody, { kind: K }>;

/** Panneau secondaire ouvert sous la question (un seul à la fois). */
export type Panel = "comb" | "aucune" | "dem" | "note";

/** Brouillons d'une question : jamais perdus par une mise à jour de l'agent. */
export type Drafts = {
  /** « Détailler » une option (réponse unique). */
  det: Record<string, string>;
  /** Combinaison : ce que l'on garde de chaque option, et options cochées. */
  comb: Record<string, string>;
  combOn: Record<string, boolean>;
  combNote: string;
  aucune: string;
  dem: string;
  note: string;
  /** Remarque jointe à une réponse multiple, un classement ou une échelle. */
  remarque: string;
};

/** État d'interface d'une question. */
export type QState = {
  selection: string[];
  ordre: string[];
  valeur: number;
  /** Ralenti ×4 par option (`"q"` : visuel de la question). */
  slow: Record<string, boolean>;
  /** Rejouer : compteur par option, l'iframe rejoue quand il change. */
  replay: Record<string, number>;
  panel: Panel | null;
  detail: string | null;
  drafts: Drafts;
};

/** Statut sous la question `q` (`null` : synthèse) ; `mid` : message dont l'accusé est attendu. */
export type FormStatus = {
  kind: "wait" | "ok" | "err";
  q: string | null;
  text: string;
  reply?: string;
  since: number;
  mid?: string;
  /** Accusé attendu : le `mid` est pris sur le prochain message de `q` s'il n'est pas encore connu. */
  awaitAck?: boolean;
} | null;
export type FormNotice = { id: number; text: string; detail?: string; q?: string };
export type AgentNote = { id: number; q?: string; texte: string; at: number };
export type Overlay = { q: string; i: number; comp: number | null; x: number; zoom: number; slow: boolean; replay: number };

const emptyDrafts = (): Drafts => ({
  det: {},
  comb: {},
  combOn: {},
  combNote: "",
  aucune: "",
  dem: "",
  note: "",
  remarque: "",
});

/** État initial d'une question : sélection, ordre et valeur de la réponse valable. */
export function initialState(q: FormQuestion, a: StoredAnswer | null): QState {
  const cles = q.options.map((o) => o.cle);
  const ordre = a?.mode === "classement" && a.ordre ? a.ordre.filter((c) => cles.includes(c)) : [];
  for (const c of cles) if (!ordre.includes(c)) ordre.push(c);
  const e = q.echelle;
  return {
    selection: a?.mode === "multiple" ? [...a.cles] : [],
    ordre,
    valeur: a?.mode === "echelle" && a.valeur !== undefined ? a.valeur : (e?.defaut ?? e?.min ?? 0),
    slow: {},
    replay: {},
    panel: null,
    detail: null,
    drafts: emptyDrafts(),
  };
}

const sameList = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((x, i) => x === b[i]);

function hasDraft(d: Drafts): boolean {
  const any = (r: Record<string, string>) => Object.values(r).some((v) => v.trim() !== "");
  return any(d.det) || any(d.comb) || [d.combNote, d.aucune, d.dem, d.note, d.remarque].some((v) => v.trim() !== "");
}

/** Un formulaire de la session et son encart. */
export class FormEntry {
  readonly id: string;
  readonly thread: string;
  readonly toolUseId: string | null;
  readonly openedAt: number;
  titre = $state("");
  questions: FormQuestion[] = $state.raw([]);
  messages: FormMessageView[] = $state.raw([]);
  /** Accusés de lecture par `mid` (avec leur heure d'arrivée). */
  acks: Record<string, FormAck & { at: number }> = $state.raw({});
  notes: AgentNote[] = $state.raw([]);
  /** État des appels `formulaire_attendre` par `tool_use_id` (`"?"` : inconnu). */
  calls: Record<string, FormCallState> = $state.raw({});
  /** Réponses retenues, déduites des messages. */
  readonly answers = $derived(answersFrom(this.questions, this.messages));

  // --- Encart ---------------------------------------------------------------
  /** Question affichée ; `null` : synthèse. */
  current: string | null = $state(null);
  /** Synthèse affichée faute de question : une nouvelle question s'y ouvre d'office. */
  synthAuto = $state(false);
  later: string[] = $state([]);
  etats: Record<string, QState> = $state({});
  /** Ancienne version gardée à l'écran pendant une saisie (mise à jour en direct). */
  shown: Record<string, FormQuestion> = $state.raw({});
  status: FormStatus = $state(null);
  notices: FormNotice[] = $state([]);
  hiddenNotes: number[] = $state([]);
  remarqueFinale = $state("");
  overlay: Overlay | null = $state(null);
  /** Encart replié (formulaire terminé ou mis de côté). */
  collapsed = $state(false);
  /**
   * Formulaire interrompu (`form_restored`) : l'agent qui l'a ouvert
   * n'existe plus ; lecture seule, le cœur refuse toute réponse.
   */
  interrupted = $state(false);
  /** `[FIN]` envoyé avant l'interruption (`form_restored.finished`). */
  finishedBefore = $state(false);
  /** Question dont un champ a le focus (posé par l'encart). */
  focusQ: string | null = null;
  /**
   * L'encart avait le focus quand sa ligne virtualisée a été démontée : il
   * le reprend à son remontage (réponse au clavier sans perdre la main).
   */
  hasFocus = false;
  /**
   * Hauteur des visuels déjà rendus (clé posée par l'encart) : une ligne
   * virtualisée remontée recrée ses iframes à la bonne hauteur, sans saut.
   */
  readonly frameHeights = new Map<string, number>();
  #ids = 0;

  constructor(view: FormView) {
    this.id = view.id;
    this.thread = view.thread;
    this.toolUseId = view.tool_use_id;
    this.openedAt = view.opened_at;
    this.titre = view.titre;
    this.questions = view.questions;
    this.current = this.firstOpen()?.id ?? null;
    this.synthAuto = this.current === null;
  }

  // --- Lecture ----------------------------------------------------------------

  question(id: string | null): FormQuestion | undefined {
    return id === null ? undefined : this.questions.find((q) => q.id === id);
  }

  /** Question affichée (ancienne version gardée pendant une saisie). */
  get shownQuestion(): FormQuestion | null {
    if (this.current === null) return null;
    return this.shown[this.current] ?? this.question(this.current) ?? null;
  }

  /** L'agent a changé la question affichée pendant une saisie. */
  get pendingUpdate(): boolean {
    return this.current !== null && this.current in this.shown;
  }

  get list(): FormQuestion[] {
    return activeList(this.questions, this.answers);
  }

  get progress(): { done: number; total: number } {
    return progress(this.questions, this.answers);
  }

  /** Un appel `formulaire_attendre` d'un sous-agent attend une réponse. */
  get waiting(): boolean {
    return Object.values(this.calls).includes("waiting");
  }

  /** Dernier appel annulé ou abandonné (agent arrêté), sans appel en attente. */
  get callEnded(): FormCallState | null {
    if (this.waiting) return null;
    const v = Object.values(this.calls);
    const last = v[v.length - 1];
    return last === "cancelled" || last === "abandoned" || last === "away" ? last : null;
  }

  /** `[FIN]` envoyé. */
  get finished(): boolean {
    return this.finishedBefore || this.messages.some((m) => m.tag === "FIN");
  }

  /** Reste au moins une question sans réponse ni « plus tard » (rappel au-dessus de la saisie). */
  get needsAnswer(): boolean {
    if (this.interrupted || (this.finished && !this.waiting)) return false;
    return this.waiting || this.list.some((q) => !isValid(q, this.answers) && !this.later.includes(q.id));
  }

  firstOpen(): FormQuestion | null {
    return nextQuestion(this.questions, this.answers, this.later, null);
  }

  /** État d'une question (sans le créer : lisible dans un gabarit). */
  etatOf(q: FormQuestion): QState {
    return this.etats[q.id] ?? initialState(q, isValid(q, this.answers) ? (this.answers.get(q.id) ?? null) : null);
  }

  /** État d'une question, créé au besoin (pour le modifier). */
  etat(q: FormQuestion): QState {
    if (!this.etats[q.id]) this.etats[q.id] = initialState(q, isValid(q, this.answers) ? (this.answers.get(q.id) ?? null) : null);
    return this.etats[q.id];
  }

  /**
   * Saisie en cours sur la question : champ actif, brouillon non vide, ou
   * choix non validés (sélection multiple, classement, valeur de l'échelle
   * différents de la réponse retenue).
   */
  typing(qid: string): boolean {
    const e = this.etats[qid];
    return this.focusQ === qid || (!!e && (hasDraft(e.drafts) || this.#choicesChanged(qid, e)));
  }

  /** Sélection, ordre ou valeur modifiés et non validés (version affichée). */
  #choicesChanged(qid: string, e: QState): boolean {
    const q = this.shown[qid] ?? this.question(qid);
    if (!q) return false;
    const base = initialState(q, isValid(q, this.answers) ? (this.answers.get(qid) ?? null) : null);
    return (
      !sameList([...e.selection].sort(), [...base.selection].sort()) ||
      !sameList(e.ordre, base.ordre) ||
      (q.type === "echelle" && e.valeur !== base.valeur)
    );
  }

  // --- Navigation --------------------------------------------------------------

  /** `id` : question ; `null` : synthèse (`auto` : faute de question à poser). */
  goTo(id: string | null, auto = false): void {
    this.overlay = null;
    if (id !== null && !this.list.some((q) => q.id === id)) id = null;
    // Quitter une question gardée dans son ancienne version : l'utilisateur
    // y renonce ; elle s'affichera dans sa nouvelle version au retour
    // (brouillons écrits gardés).
    const cur = this.current;
    if (cur !== null && cur !== id && cur in this.shown) this.#dropShown(cur);
    this.current = id;
    this.synthAuto = id === null && auto;
    if (id !== null) this.later = this.later.filter((x) => x !== id);
  }

  /** Précédente (-1) ou suivante (+1), synthèse après la dernière. */
  neighbor(d: -1 | 1): void {
    const L = this.list;
    if (this.current === null) {
      if (d < 0 && L.length) this.goTo(L[L.length - 1].id);
      return;
    }
    const j = L.findIndex((q) => q.id === this.current) + d;
    if (j < 0) return;
    this.goTo(j >= L.length ? null : L[j].id);
  }

  /** Après une réponse ou « plus tard » : la suivante sans réponse, sinon la synthèse. */
  advance(fromId: string | null): void {
    this.goTo(nextQuestion(this.questions, this.answers, this.later, fromId)?.id ?? null, true);
  }

  skip(qid: string): void {
    if (!this.later.includes(qid)) this.later = [...this.later, qid];
    this.status = null;
    this.advance(qid);
  }

  /** Affiche la nouvelle version de la question (bandeau de mise à jour) ; les brouillons restent. */
  acceptUpdate(): void {
    const id = this.current;
    if (id === null) return;
    this.#dropShown(id);
  }

  /**
   * Réponse refusée par le cœur, faite sur une version remplacée
   * (« réponse à redonner ») : la nouvelle version s'affiche, avec le motif.
   */
  versionRefused(qid: string, reason: string): void {
    if (qid in this.shown) this.#dropShown(qid);
    else this.#resetChoices(qid);
    this.status = {
      kind: "err",
      q: qid,
      text: `L'agent a modifié cette question entre-temps : voici la nouvelle version, réponds à nouveau. (${reason})`,
      since: Date.now(),
    };
  }

  #dropShown(id: string): void {
    const { [id]: _old, ...rest } = this.shown;
    this.shown = rest;
    this.#resetChoices(id);
  }

  notify(text: string, detail?: string, q?: string): void {
    this.notices = [...this.notices.slice(-2), { id: this.#ids++, text, detail, q }];
  }

  dismiss(id: number): void {
    this.notices = this.notices.filter((n) => n.id !== id);
  }

  /** Sélection, ordre et valeur repris de la réponse ; brouillons gardés. */
  #resetChoices(qid: string): void {
    const q = this.question(qid);
    const e = this.etats[qid];
    if (!q || !e) return;
    const fresh = initialState(q, isValid(q, this.answers) ? (this.answers.get(qid) ?? null) : null);
    this.etats[qid] = { ...fresh, drafts: e.drafts, slow: e.slow, panel: e.panel, detail: e.detail };
  }

  // --- Événements du cœur ------------------------------------------------------

  changed(ev: Ev<"form_changed">, at: number): void {
    if (ev.titre) this.titre = ev.titre;
    const before = new Map(this.questions.map((q) => [q.id, q]));
    let qs = this.questions.filter((q) => !ev.removed.includes(q.id));
    const added: FormQuestion[] = [];
    const reset: string[] = [];
    for (const nq of ev.questions) {
      const old = before.get(nq.id);
      const i = qs.findIndex((q) => q.id === nq.id);
      if (i >= 0) qs = qs.map((q, k) => (k === i ? nq : q));
      else {
        qs = [...qs, nq];
        if (!old) added.push(nq);
      }
      if (old && fingerprint(old) !== fingerprint(nq)) {
        if (nq.id === this.current && this.typing(nq.id) && !(nq.id in this.shown)) this.shown = { ...this.shown, [nq.id]: old };
        else if (!(nq.id in this.shown)) reset.push(nq.id);
      }
    }
    this.questions = qs;
    for (const id of reset) this.#resetChoices(id);
    // Notes de l'agent : liées à une question (fil de la question) ou générales (bandeau).
    if (ev.notes.length) {
      this.notes = [...this.notes, ...ev.notes.map((n) => ({ id: this.#ids++, q: n.q, texte: n.texte, at }))];
      for (const n of ev.notes)
        if (n.q && n.q !== this.current) this.notify(`L'agent, sur « ${this.question(n.q)?.titre ?? n.q} »`, n.texte, n.q);
    }
    // Accusés : « ✓ pris en compte » et réponse de l'agent sous le message.
    if (ev.acks.length) {
      const acks = { ...this.acks };
      for (const a of ev.acks) {
        const fresh = !acks[a.mid];
        acks[a.mid] = { ...a, at };
        if (fresh) this.#acked(a);
      }
      this.acks = acks;
    }
    // Question affichée retirée ou devenue inactive : la suivante.
    const cur = this.current;
    if (cur !== null && !(cur in this.shown) && !this.list.some((q) => q.id === cur)) {
      this.notify("La question affichée a été retirée par l'agent.");
      this.advance(cur);
    } else if (cur === null && this.synthAuto) {
      const next = this.firstOpen();
      if (next) {
        this.notify(`Nouvelle question : « ${next.titre} »`);
        this.goTo(next.id);
      }
    }
    for (const q of added)
      if (q.id !== this.current && isActive(q, ordered(this.questions), this.answers))
        this.notify(`L'agent a ajouté une question : « ${q.titre} »`, undefined, q.id);
  }

  /** Formulaire relu à la reprise (`form_restored`) : messages, accusés, notes ; interrompu. */
  restore(ev: Ev<"form_restored">, at: number): void {
    this.messages = ev.messages;
    const acks: Record<string, FormAck & { at: number }> = {};
    for (const a of ev.acks) acks[a.mid] = { ...a, at };
    this.acks = acks;
    this.notes = ev.notes.map((n) => ({ id: this.#ids++, q: n.q, texte: n.texte, at }));
    this.interrupted = true;
    this.finishedBefore = ev.finished;
    this.current = null;
    this.synthAuto = false;
  }

  #acked(a: FormAck): void {
    const m = this.messages.find((x) => x.mid === a.mid);
    if (this.status?.mid === a.mid) {
      this.status = { kind: "ok", q: this.status.q, text: "✓ L'agent a pris en compte ton message.", reply: a.texte, since: Date.now() };
      return;
    }
    if (m?.q && m.q === this.current) return;
    const q = m?.q ? this.question(m.q) : undefined;
    this.notify(`✓ L'agent a pris en compte ${q ? `« ${q.titre} »` : "ton message"}`, a.texte, q?.id);
  }

  message(m: FormMessageView): void {
    const s = this.status;
    if (s?.awaitAck && !s.mid && s.q === m.q) this.status = { ...s, mid: m.mid };
    const i = this.messages.findIndex((x) => x.mid === m.mid);
    this.messages = i < 0 ? [...this.messages, m] : this.messages.map((x, k) => (k === i ? m : x));
  }

  /** `form_delivered` (`true`) ; `form_requeued` (`false`) : remis à un appel annulé, ils repartiront. */
  delivered(mids: readonly string[], delivered = true): void {
    if (!mids.length) return;
    this.messages = this.messages.map((m) => (mids.includes(m.mid) && m.delivered !== delivered ? { ...m, delivered } : m));
  }

  call(toolUseId: string | null, state: FormCallState): void {
    const key = toolUseId ?? "?";
    const { [key]: _prev, ...rest } = this.calls;
    // Réinsérée en fin : le dernier appel est le plus récent.
    this.calls = { ...rest, [key]: state };
  }

  /** Échelle de la question (bornes et pas par défaut du moteur). */
  static scale(q: FormQuestion): { min: number; max: number; pas: number } {
    const e = q.echelle;
    return { min: e?.min ?? 0, max: e?.max ?? 10, pas: e?.pas ?? 1 };
  }

  /** Bornes d'une réponse multiple (`min` 1 et `max` le nombre d'options par défaut). */
  static bounds(q: FormQuestion): { mn: number; mx: number } {
    return { mn: q.min ?? 1, mx: q.max ?? q.options.length };
  }
}

/** Formulaires d'une session, dans l'ordre d'ouverture. */
export class FormsStore {
  list: FormEntry[] = $state.raw([]);

  get(id: string): FormEntry | undefined {
    return this.list.find((f) => f.id === id);
  }

  byToolUse(toolUseId: string): FormEntry | undefined {
    return this.list.find((f) => f.toolUseId === toolUseId);
  }

  /** Fils (`tool_use_id` d'agent) dont un appel `formulaire_attendre` attend. */
  get waitingThreads(): { thread: string }[] {
    return this.list.filter((f) => f.thread !== "main" && f.waiting).map((f) => ({ thread: f.thread }));
  }

  /** Formulaires à rappeler au-dessus de la saisie. */
  get open(): FormEntry[] {
    return this.list.filter((f) => f.needsAnswer);
  }

  /** Applique un événement `form_*` ; rend le formulaire ouvert (`form_opened`). */
  apply(
    ev: Ev<"form_opened" | "form_changed" | "form_message" | "form_delivered" | "form_requeued" | "form_call" | "form_restored">,
    at: number,
  ): FormEntry | null {
    switch (ev.kind) {
      case "form_opened": {
        const known = this.get(ev.form.id);
        if (known) return null;
        const f = new FormEntry(ev.form);
        this.list = [...this.list, f];
        return f;
      }
      case "form_changed":
        this.get(ev.form_id)?.changed(ev, at);
        return null;
      case "form_message":
        this.get(ev.form_id)?.message(ev.message);
        return null;
      case "form_delivered":
        this.get(ev.form_id)?.delivered(ev.mids);
        return null;
      case "form_requeued":
        // Remis à un appel que le CLI a annulé : repassent « non remis ».
        this.get(ev.form_id)?.delivered(ev.mids, false);
        return null;
      case "form_restored": {
        // Formulaire d'un processus précédent : état complet, interrompu.
        if (this.get(ev.form.id)) return null;
        const f = new FormEntry(ev.form);
        f.restore(ev, at);
        this.list = [...this.list, f];
        return f;
      }
      case "form_call":
        this.get(ev.form_id)?.call(ev.tool_use_id, ev.state);
        return null;
    }
  }
}
