<script lang="ts">
  // Encart d'un formulaire dynamique dans la conversation (J19, décision 27,
  // étape C) : moteur du skill `formulaire-dynamique` repris en natif.
  // - une question à la fois (Précédente / Suivante, ← →), 2 à 4 options
  //   illustrées (visuels isolés, `VisualFrame`) ;
  // - réponse unique (avec « Détailler »), multiple (min / max), classement,
  //   échelle (visuel fonction de la valeur, `{{v}}`) ; conditions `si` ;
  //   versions (réponse sur une ancienne version signalée et redemandée) ;
  // - combinaison, « choisis pour moi », « aucune ne convient », demande
  //   libre, remarque libre, « plus tard » ;
  // - agrandir (760 px, zoom) et superposition de deux options (curseur),
  //   rejouer et ralenti ×4 ;
  // - échanges sous chaque question (accusés et réponses de l'agent, notes) ;
  // - synthèse modifiable, export Markdown, « Valider » (`[FIN]`).
  // L'état (brouillons compris) est dans `FormEntry` : la ligne peut être
  // démontée par la liste virtualisée sans rien perdre.
  import type { AgentEvent } from "../../core/bindings/AgentEvent";
  import type { FormAnswer } from "../../core/bindings/FormAnswer";
  import type { FormOption } from "../../core/bindings/FormOption";
  import type { FormQuestion } from "../../core/bindings/FormQuestion";
  import { untrack } from "svelte";
  import { getFormsApi } from "../../forms/context";
  import {
    exportName,
    isObsolete,
    isValid,
    kindOf,
    looksAnimated,
    messageBody,
    synthesisMarkdown,
    versionOf,
    withValue,
  } from "../../forms/model";
  import { FormEntry, type Panel } from "../../state/forms.svelte";
  import FormOverlay from "./FormOverlay.svelte";
  import VisualFrame from "./VisualFrame.svelte";

  let { entry, agent = null }: { entry: FormEntry; agent?: AgentEvent | null } = $props();

  const api = getFormsApi();

  const q = $derived(entry.shownQuestion);
  const answers = $derived(entry.answers);
  const list = $derived(entry.list);
  const prog = $derived(entry.progress);
  const index = $derived(q ? list.findIndex((x) => x.id === q.id) : -1);
  const st = $derived(q ? entry.etatOf(q) : null);
  const answer = $derived(q && isValid(q, answers) ? (answers.get(q.id) ?? null) : null);
  const obsolete = $derived(q ? isObsolete(q, answers) : false);
  const oldAnswer = $derived(q && obsolete ? (answers.get(q.id) ?? null) : null);
  const status = $derived(entry.status && entry.status.q === (q?.id ?? null) ? entry.status : null);
  const generalNotes = $derived(entry.notes.filter((n) => !n.q && !entry.hiddenNotes.includes(n.id)).slice(-2));
  /** Options dont l'iframe a signalé une animation. */
  let animated: Record<string, boolean> = $state({});
  let copied = $state("");
  let mdFallback = $state("");

  const who = $derived(entry.thread === "main" ? "Claude" : agent ? `${agent.agent_type || "agent"} · ${agent.description}` : "un sous-agent");

  /** Échanges sur la question : messages (avec accusé et réponse) et notes de l'agent, par heure. */
  const thread = $derived.by(() => {
    if (!q) return [];
    const items: { at: number; kind: "msg" | "note"; key: string; tag?: string; text: string; delivered?: boolean; ack?: { texte?: string; at: number } }[] = [];
    for (const m of entry.messages)
      if (m.q === q.id)
        items.push({ at: m.at, kind: "msg", key: m.mid, tag: m.tag, text: messageBody(m.text), delivered: m.delivered, ack: entry.acks[m.mid] });
    for (const n of entry.notes) if (n.q === q.id) items.push({ at: n.at, kind: "note", key: `n${n.id}`, text: n.texte });
    return items.sort((a, b) => a.at - b.at);
  });

  /** Clé de la hauteur mémorisée d'un visuel (question, version, emplacement). */
  const hkey = (q: FormQuestion, slot: string) => `${q.id}:v${versionOf(q)}:${slot}`;

  const finMessages = $derived(entry.messages.filter((m) => m.tag === "FIN"));

  // --- Envoi --------------------------------------------------------------------

  function describe(err: unknown): string {
    if (err && typeof err === "object" && "message" in err && typeof (err as { message: unknown }).message === "string")
      return (err as { message: string }).message;
    if (err && typeof err === "object" && "kind" in err) return String((err as { kind: unknown }).kind);
    return String(err);
  }

  /**
   * Envoie une réponse. `reply` : réponse à la question (l'encart passe à
   * la suivante) ; sinon message sans réponse (demande, aucune, remarque,
   * fin) dont l'accusé est attendu sous la question.
   */
  async function send(a: FormAnswer, qid: string | null, reply: boolean): Promise<boolean> {
    entry.status = { kind: "wait", q: qid, text: "Envoi…", since: Date.now() };
    const before = entry.messages.length;
    try {
      await api.answer(entry.id, a);
    } catch (err) {
      const why = describe(err);
      // Réponse faite sur une version remplacée (contrat du cœur) : la
      // nouvelle version s'affiche à la place de l'ancienne gardée à l'écran.
      if (qid && /réponse à redonner/.test(why)) entry.versionRefused(qid, why);
      else entry.status = { kind: "err", q: qid, text: `Envoi impossible : ${why}`, since: Date.now() };
      return false;
    }
    const mine = entry.messages.slice(before).find((m) => m.q === qid);
    if (reply) {
      entry.status = { kind: "ok", q: qid, text: "✓ Réponse envoyée ; l'accusé de l'agent s'affichera sous la question.", since: Date.now(), mid: mine?.mid };
      if (qid) {
        const e = entry.etats[qid];
        if (e) entry.etats[qid] = { ...e, panel: null, detail: null, drafts: { ...e.drafts, det: {}, comb: {}, combOn: {}, combNote: "", remarque: "" } };
        setTimeout(() => {
          if (entry.current === qid) entry.advance(qid);
        }, 1200);
      }
    } else {
      entry.status = {
        kind: "wait",
        q: qid,
        text: qid
          ? "Message envoyé. La réponse de l'agent s'affichera ici ; tu peux répondre aux autres questions en attendant."
          : "Synthèse validée et envoyée ; l'accusé de l'agent s'affichera ici.",
        since: Date.now(),
        mid: mine?.mid,
        awaitAck: true,
      };
    }
    return true;
  }

  function choose(o: FormOption, note = "") {
    if (!q) return;
    void send({ mode: "choix", q: q.id, version: versionOf(q), cle: o.cle, ...(note.trim() ? { note: note.trim() } : {}) }, q.id, true);
  }

  function toggle(cle: string) {
    if (!q) return;
    const e = entry.etat(q);
    const { mx } = FormEntry.bounds(q);
    if (e.selection.includes(cle)) e.selection = e.selection.filter((c) => c !== cle);
    else {
      if (mx === 1) e.selection = [];
      if (e.selection.length >= mx) {
        entry.status = { kind: "err", q: q.id, text: `Maximum ${mx} : retire d'abord une option.`, since: Date.now() };
        return;
      }
      e.selection = [...e.selection, cle];
    }
    if (entry.status?.kind === "err") entry.status = null;
  }

  function validateMultiple() {
    if (!q) return;
    const e = entry.etat(q);
    const { mn, mx } = FormEntry.bounds(q);
    const cles = q.options.map((o) => o.cle).filter((c) => e.selection.includes(c));
    if (cles.length < mn || cles.length > mx) {
      entry.status = { kind: "err", q: q.id, text: mn === mx ? `Il en faut exactement ${mn}.` : `Il en faut entre ${mn} et ${mx}.`, since: Date.now() };
      return;
    }
    const note = e.drafts.remarque.trim();
    void send({ mode: "multiple", q: q.id, version: versionOf(q), cles, ...(note ? { note } : {}) }, q.id, true);
  }

  function validateRanking() {
    if (!q) return;
    const e = entry.etat(q);
    const note = e.drafts.remarque.trim();
    void send({ mode: "classement", q: q.id, version: versionOf(q), ordre: [...e.ordre], ...(note ? { note } : {}) }, q.id, true);
  }

  function validateScale() {
    if (!q) return;
    const e = entry.etat(q);
    const note = e.drafts.remarque.trim();
    void send({ mode: "echelle", q: q.id, version: versionOf(q), valeur: e.valeur, ...(note ? { note } : {}) }, q.id, true);
  }

  function combine() {
    if (!q) return;
    const e = entry.etat(q);
    const lines = q.options.filter((o) => e.drafts.combOn[o.cle]).map((o) => ({ cle: o.cle, txt: (e.drafts.comb[o.cle] ?? "").trim() }));
    if (lines.length < 2) {
      entry.status = { kind: "err", q: q.id, text: "Coche au moins deux options à combiner.", since: Date.now() };
      return;
    }
    const detail = [lines.map((l) => `${l.cle} → ${l.txt || "?"}`).join(" ; "), e.drafts.combNote.trim()].filter(Boolean).join(". ");
    void send({ mode: "combinaison", q: q.id, version: versionOf(q), cles: lines.map((l) => l.cle), detail }, q.id, true);
  }

  async function message(mode: "aucune" | "demande" | "note") {
    if (!q) return;
    const e = entry.etat(q);
    const key = mode === "aucune" ? "aucune" : mode === "demande" ? "dem" : "note";
    const texte = e.drafts[key].trim();
    if (!texte) {
      entry.status = { kind: "err", q: q.id, text: "Écris ton message avant d'envoyer.", since: Date.now() };
      return;
    }
    if (await send({ mode, q: q.id, version: versionOf(q), texte }, q.id, false)) {
      const cur = entry.etats[q.id];
      if (cur) entry.etats[q.id] = { ...cur, panel: null, drafts: { ...cur.drafts, [key]: "" } };
    }
  }

  function decide() {
    if (q) void send({ mode: "decide", q: q.id, version: versionOf(q) }, q.id, true);
  }

  function finish() {
    const r = entry.remarqueFinale.trim();
    void send({ mode: "fin", ...(r ? { remarque: r } : {}) }, null, false);
  }

  /** Formulaire interrompu : ses réponses repartent au fil principal (`form_resend`). */
  let resending = $state(false);
  async function resend() {
    resending = true;
    entry.status = { kind: "wait", q: null, text: "Envoi…", since: Date.now() };
    try {
      await api.resend(entry.id);
      entry.status = {
        kind: "ok",
        q: null,
        text: "✓ Réponses confiées à la session : elles partiront à Claude en un message dès qu'elle sera au repos.",
        since: Date.now(),
      };
    } catch (err) {
      entry.status = { kind: "err", q: null, text: `Renvoi impossible : ${describe(err)}`, since: Date.now() };
    } finally {
      resending = false;
    }
  }

  // --- Panneaux, brouillons, classement -------------------------------------------

  function openPanel(p: Panel) {
    if (!q) return;
    const e = entry.etat(q);
    e.panel = e.panel === p ? null : p;
  }

  function setDraft(k: "aucune" | "dem" | "note" | "remarque" | "combNote", v: string) {
    if (q) entry.etat(q).drafts[k] = v;
  }

  function move(i: number, j: number) {
    if (!q) return;
    const e = entry.etat(q);
    if (j < 0 || j >= e.ordre.length) return;
    const o = [...e.ordre];
    const [c] = o.splice(i, 1);
    o.splice(j, 0, c);
    e.ordre = o;
  }

  let dragging: string | null = null;
  function dragOver(ev: DragEvent, target: string) {
    ev.preventDefault();
    if (!q || dragging === null || dragging === target) return;
    const e = entry.etat(q);
    const i = e.ordre.indexOf(dragging);
    const r = (ev.currentTarget as HTMLElement).getBoundingClientRect();
    let j = e.ordre.indexOf(target);
    if (ev.clientY >= r.top + r.height / 2 && j < i) j++;
    else if (ev.clientY < r.top + r.height / 2 && j > i) j--;
    if (j !== i) move(i, j);
  }

  function replay(key: string) {
    if (!q) return;
    const e = entry.etat(q);
    e.replay = { ...e.replay, [key]: (e.replay[key] ?? 0) + 1 };
  }

  function toggleSlow(key: string) {
    if (!q) return;
    const e = entry.etat(q);
    e.slow = { ...e.slow, [key]: !e.slow[key] };
  }

  function openOverlay(cle: string) {
    if (!q) return;
    const i = q.options.findIndex((o) => o.cle === cle);
    if (i < 0) return;
    entry.overlay = { q: q.id, i, comp: null, x: 50, zoom: fitZoom(), slow: false, replay: 0 };
  }

  const fitZoom = () => Math.max(0.5, Math.min(2.5, (window.innerWidth - 64) / 760));

  const isAnimated = (key: string, html: string | undefined, forced?: boolean) =>
    forced === true || looksAnimated(html) || animated[key] === true;

  // --- Synthèse -------------------------------------------------------------------

  async function copyMarkdown() {
    const md = synthesisMarkdown(entry.titre, entry.questions, answers, entry.remarqueFinale);
    try {
      await navigator.clipboard.writeText(md);
      copied = "✓ Markdown copié.";
      mdFallback = "";
    } catch {
      copied = "Copie automatique refusée : sélectionne le texte ci-dessous.";
      mdFallback = md;
    }
  }

  function download() {
    const md = synthesisMarkdown(entry.titre, entry.questions, answers, entry.remarqueFinale);
    const url = URL.createObjectURL(new Blob([md], { type: "text/markdown;charset=utf-8" }));
    const a = document.createElement("a");
    a.href = url;
    a.download = exportName(entry.titre);
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }

  // --- Clavier ----------------------------------------------------------------------

  function onkeydown(e: KeyboardEvent) {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    // Interrompu : lecture seule, pas de raccourci de réponse.
    if (entry.interrupted) return;
    const t = e.target instanceof Element ? e.target : null;
    if (t?.closest("textarea, input, select")) {
      // Saisie dans l'encart : ni défilement de la conversation (Début, Fin),
      // ni raccourci de l'app (Échap). Échap ferme le panneau.
      e.stopPropagation();
      if (e.key === "Escape" && q) {
        const st0 = entry.etat(q);
        st0.panel = null;
        st0.detail = null;
        (t as HTMLElement).blur();
      }
      return;
    }
    if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "ArrowLeft") entry.neighbor(-1);
      else if (entry.current !== null) entry.neighbor(1);
      return;
    }
    if (e.key === "Escape") {
      e.stopPropagation();
      if (q) {
        const st0 = entry.etat(q);
        st0.panel = null;
        st0.detail = null;
      }
      return;
    }
    const n = /^[1-9]$/.test(e.key) ? Number(e.key) : 0;
    if (!n || !q) return;
    const o = q.options[n - 1];
    if (!o) return;
    e.preventDefault();
    e.stopPropagation();
    if (kindOf(q) === "unique") choose(o);
    else if (kindOf(q) === "multiple") toggle(o.cle);
  }

  function focusin(e: FocusEvent) {
    const t = e.target instanceof Element ? e.target : null;
    entry.focusQ = t?.closest("textarea, input[type=text]") ? (entry.current ?? null) : null;
    entry.hasFocus = true;
  }

  function focusout(e: FocusEvent) {
    entry.focusQ = null;
    const to = e.relatedTarget;
    if (to instanceof Node) {
      if (!section?.contains(to)) entry.hasFocus = false;
    } else {
      // Focus rendu au document : clic ailleurs (encart toujours là), ou
      // ligne démontée par la liste virtualisée (focus à reprendre).
      queueMicrotask(() => {
        if (section?.isConnected) entry.hasFocus = false;
      });
    }
  }

  let section: HTMLElement | undefined = $state();
  // Ligne remontée (liste virtualisée) : l'encart reprend le focus qu'il avait.
  $effect(() => {
    if (!section) return;
    const a = document.activeElement;
    if (untrack(() => entry.hasFocus) && (!a || a === document.body)) section.focus({ preventScroll: true });
  });

  const since = (t: number) => {
    const d = new Date(t);
    return d.toLocaleTimeString("fr-FR", { hour: "2-digit", minute: "2-digit" });
  };
</script>

<!-- Région focalisable : ses raccourcis (chiffres, flèches, Échap) ne valent que dedans. -->
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<section
  bind:this={section}
  class="form-encart"
  data-testid="form-encart"
  data-form-encart={entry.id}
  data-thread={entry.thread}
  data-interrupted={entry.interrupted || undefined}
  tabindex="-1"
  aria-label={`Formulaire ${entry.titre}`}
  {onkeydown}
  onfocusin={focusin}
  onfocusout={focusout}
>
  <header class="head">
    <span class="bullet">●</span>
    <span class="name">Formulaire</span>
    <b class="title">{entry.titre}</b>
    <span class="dim">({entry.id}{entry.thread === "main" ? "" : ` · ${who}`})</span>
    <span class="prog" data-testid="form-progress">{prog.done} / {prog.total} réponses</span>
    {#if !entry.interrupted}<nav class="nav">
      <button data-testid="form-prev" title="Question précédente (←)" disabled={entry.current === null ? list.length === 0 : index <= 0} onclick={() => entry.neighbor(-1)}>← Précédente</button>
      <button data-testid="form-next" title="Question suivante (→)" disabled={entry.current === null} onclick={() => entry.neighbor(1)}>Suivante →</button>
      <button data-testid="form-synth" class:sel={entry.current === null} title="Toutes les réponses, modifiables, et la validation finale" onclick={() => entry.goTo(null)}>Synthèse</button>
    </nav>{/if}
  </header>

  {#if entry.waiting}
    <div class="call wait" data-testid="form-call" data-state="waiting">⏳ {who} attend ta réponse.</div>
  {:else if entry.callEnded === "away"}
    <div class="call ended" data-testid="form-call" data-state="away">
      ↗ {who} a été prévenu que tu n'étais pas devant l'app (session suivie sur mobile) et a repris sans réponse. Tes réponses restent dans le formulaire ; elles lui parviendront s'il rappelle le formulaire.
    </div>
  {:else if entry.callEnded}
    <div class="call ended" data-testid="form-call" data-state={entry.callEnded}>
      ■ {who} a cessé d'attendre ({entry.callEnded === "cancelled" ? "appel annulé" : "agent terminé"}) ; tes réponses restent dans le formulaire.
    </div>
  {/if}

  {#each generalNotes as n (n.id)}
    <div class="banner note" data-testid="form-annonce">
      <span><b>{who === "Claude" ? "Claude" : "L'agent"}</b> {n.texte}</span>
      <button aria-label="Masquer" onclick={() => (entry.hiddenNotes = [...entry.hiddenNotes, n.id])}>×</button>
    </div>
  {/each}
  {#each entry.notices as n (n.id)}
    <div class="banner notice" data-testid="form-notice">
      <span><b>{n.text}</b>{#if n.detail}<br /><span class="dim">{n.detail}</span>{/if}</span>
      {#if n.q && entry.question(n.q)}
        <button onclick={() => { const id = n.q!; entry.dismiss(n.id); entry.goTo(id); }}>Voir</button>
      {/if}
      <button aria-label="Fermer" onclick={() => entry.dismiss(n.id)}>×</button>
    </div>
  {/each}

  {#if entry.interrupted}
    {@const sent = entry.messages.filter((m) => m.delivered).length}
    <div class="interrupted" data-testid="form-interrupted">
      <div class="banner warn">
        <b>Formulaire interrompu</b> : ouvert avant la reprise de la session, l'agent qui le posait n'existe plus. Lecture seule ;
        {entry.messages.length
          ? `${entry.messages.length} réponse${entry.messages.length > 1 ? "s" : ""} enregistrée${entry.messages.length > 1 ? "s" : ""}, ${sent} remise${sent > 1 ? "s" : ""} avant l'interruption.`
          : "aucune réponse enregistrée."}
        {#if entry.finished} Synthèse validée avant l'interruption.{/if}
      </div>
      <table>
        <thead><tr><th>Question</th><th>Réponse</th><th>Remarque</th></tr></thead>
        <tbody>
          {#each list as x (x.id)}
            {@const ok = isValid(x, answers)}
            {@const r = answers.get(x.id)}
            <tr data-testid="form-synth-row" data-q={x.id}>
              <td>{x.titre}</td>
              <td>{#if ok && r}{r.resume}{:else}<span class="missing">sans réponse</span>{/if}</td>
              <td>{ok && r?.note ? r.note : ""}</td>
            </tr>
          {/each}
        </tbody>
      </table>
      <div class="row">
        <button
          class="choose"
          data-testid="form-resend"
          disabled={resending || !entry.messages.length}
          title="Les réponses partent au fil principal, en un message, quand la session est au repos"
          onclick={resend}>Envoyer les réponses à Claude</button
        >
        <button data-testid="form-copy" onclick={copyMarkdown}>Copier en Markdown</button>
        {#if copied}<span class="dim">{copied}</span>{/if}
      </div>
      {#if mdFallback}<pre class="md" data-testid="form-md">{mdFallback}</pre>{/if}
      {#if entry.status && entry.status.q === null}
        <div class="status {entry.status.kind}" data-testid="form-status" data-kind={entry.status.kind}>
          <span>{entry.status.text}</span>
        </div>
      {/if}
    </div>
  {:else if q && st}
    <div class="question" data-testid="form-question" data-q={q.id} data-version={versionOf(q)}>
      {#if entry.pendingUpdate}
        <div class="banner warn" data-testid="form-update">
          L'agent a mis à jour cette question pendant ta saisie.
          <button data-testid="form-update-show" onclick={() => entry.acceptUpdate()}>Afficher la nouvelle version</button>
        </div>
      {/if}
      <h3>
        <span class="qn">{index + 1}.</span>
        {q.titre}
        {#if versionOf(q) > 1}<span class="badge">v{versionOf(q)}</span>{/if}
      </h3>
      {#if q.contexte}<p class="ctx">{q.contexte}</p>{/if}
      {#if answer}
        <div class="banner" data-testid="form-current">
          Ta réponse actuelle : <b>{answer.resume}</b>{#if answer.note} <span class="dim">({answer.note})</span>{/if}. Réponds autrement pour la modifier.
        </div>
      {:else if oldAnswer}
        <div class="banner warn" data-testid="form-obsolete">
          Tu avais répondu <b>{oldAnswer.resume}</b> à une version précédente de cette question. Elle a changé : réponds à nouveau.
        </div>
      {/if}

      {#if kindOf(q) === "unique" || kindOf(q) === "multiple"}
        {#if q.visuel}
          <div class="qvisual"><VisualFrame html={q.visuel} label={`Visuel : ${q.titre}`} slow={st.slow.q} replay={st.replay.q ?? 0} heights={entry.frameHeights} heightKey={hkey(q, "q")} /></div>
        {/if}
        <div class="opts">
          {#each q.options as o, i (o.cle)}
            {@const chosen = kindOf(q) === "unique" ? answer?.mode === "choix" && answer.cles[0] === o.cle : st.selection.includes(o.cle)}
            <article class="opt" class:chosen data-testid="form-option" data-cle={o.cle}>
              {#if o.visuel}
                <div class="visual">
                  <VisualFrame
                    html={o.visuel}
                    label={`Option ${o.cle} : ${o.titre}`}
                    slow={st.slow[o.cle] ?? false}
                    replay={st.replay[o.cle] ?? 0}
                    minHeight={120}
                    heights={entry.frameHeights}
                    heightKey={hkey(q, o.cle)}
                    onanim={(on) => (animated = { ...animated, [o.cle]: on })}
                  />
                </div>
              {/if}
              <div class="otext">
                <h4><span class="k">{o.cle}</span>{o.titre}</h4>
                {#if o.points.length}
                  <ul>{#each o.points as p}<li>{p}</li>{/each}</ul>
                {/if}
                <div class="actions">
                  {#if kindOf(q) === "unique"}
                    <button class="choose" data-testid="form-choose" title={`Choisir ${o.cle} (${i + 1})`} onclick={() => choose(o)}>Choisir {o.cle}</button>
                    <button data-testid="form-detail" title="Choisir cette option en précisant comment" onclick={() => (entry.etat(q).detail = st.detail === o.cle ? null : o.cle)}>Détailler</button>
                  {:else}
                    <button class="choose-alt" class:sel={st.selection.includes(o.cle)} data-testid="form-toggle" onclick={() => toggle(o.cle)}>
                      {st.selection.includes(o.cle) ? "✓ Retenue" : `Retenir ${o.cle}`}
                    </button>
                  {/if}
                  {#if o.visuel}
                    <button data-testid="form-zoom" title="Voir en grand, ou comparer en superposition" onclick={() => openOverlay(o.cle)}>Agrandir</button>
                    {#if isAnimated(o.cle, o.visuel, o.anime)}
                      <button data-testid="form-replay" title="Relancer les animations" onclick={() => replay(o.cle)}>Rejouer</button>
                      <button data-testid="form-slow" class:sel={st.slow[o.cle]} title="Animations quatre fois plus lentes" onclick={() => toggleSlow(o.cle)}>Ralenti ×4</button>
                    {/if}
                  {/if}
                </div>
                {#if kindOf(q) === "unique" && st.detail === o.cle}
                  <div class="saisie">
                    <textarea
                      data-testid="form-detail-text"
                      placeholder="Ton détail (ex. « oui, mais avec le bandeau de C »)"
                      value={st.drafts.det[o.cle] ?? ""}
                      oninput={(e) => { const s = entry.etat(q); s.drafts.det = { ...s.drafts.det, [o.cle]: e.currentTarget.value }; }}
                    ></textarea>
                    <div class="row">
                      <button class="choose" data-testid="form-detail-send" disabled={!(st.drafts.det[o.cle] ?? "").trim()} onclick={() => choose(o, st.drafts.det[o.cle] ?? "")}>Choisir {o.cle} avec ce détail</button>
                      <button onclick={() => (entry.etat(q).detail = null)}>Annuler</button>
                    </div>
                  </div>
                {/if}
              </div>
            </article>
          {/each}
        </div>
        {#if kindOf(q) === "multiple"}
          {@const b = FormEntry.bounds(q)}
          <div class="saisie">
            <span class="dim">
              {b.mn === b.mx ? `Retiens exactement ${b.mn} option${b.mn > 1 ? "s" : ""}.` : `Retiens de ${b.mn} à ${b.mx} options.`}
              <span data-testid="form-count">{st.selection.length} retenue{st.selection.length > 1 ? "s" : ""}.</span>
            </span>
            <textarea placeholder="Remarque (facultatif)" value={st.drafts.remarque} oninput={(e) => setDraft("remarque", e.currentTarget.value)}></textarea>
            <div class="row"><button class="choose" data-testid="form-validate" onclick={validateMultiple}>Valider la sélection</button></div>
          </div>
        {/if}
      {:else if kindOf(q) === "classement"}
        <p class="dim">Glisse les lignes (ou utilise ↑ ↓) : la première est ta priorité.</p>
        <ol class="ranking">
          {#each st.ordre as c, i (c)}
            {@const o = q.options.find((x) => x.cle === c)}
            {#if o}
              <li
                data-testid="form-rank-item"
                data-cle={c}
                draggable="true"
                ondragstart={(e) => { dragging = c; e.dataTransfer?.setData("text/plain", c); }}
                ondragend={() => (dragging = null)}
                ondragover={(e) => dragOver(e, c)}
              >
                <span class="grip" title="Glisser">⋮⋮</span>
                <span class="rank">{i + 1}</span>
                <div>
                  <h4><span class="k">{c}</span>{o.titre}</h4>
                  {#if o.points.length}<ul>{#each o.points as p}<li>{p}</li>{/each}</ul>{/if}
                </div>
                {#if o.visuel}
                  <div class="mini"><VisualFrame html={o.visuel} label={`Option ${c}`} zoom={0.55} slow={st.slow[c] ?? false} replay={st.replay[c] ?? 0} heights={entry.frameHeights} heightKey={hkey(q, `mini:${c}`)} /></div>
                {:else}<span></span>{/if}
                <div class="arrows">
                  <button data-testid="form-up" title="Monter" disabled={i === 0} onclick={() => move(i, i - 1)}>↑</button>
                  <button data-testid="form-down" title="Descendre" disabled={i === st.ordre.length - 1} onclick={() => move(i, i + 1)}>↓</button>
                  {#if o.visuel}<button data-testid="form-zoom" title="Voir en grand" onclick={() => openOverlay(c)}>⤢</button>{/if}
                </div>
              </li>
            {/if}
          {/each}
        </ol>
        <div class="saisie">
          <textarea placeholder="Remarque (facultatif)" value={st.drafts.remarque} oninput={(e) => setDraft("remarque", e.currentTarget.value)}></textarea>
          <div class="row"><button class="choose" data-testid="form-validate" onclick={validateRanking}>Valider ce classement</button></div>
        </div>
      {:else if kindOf(q) === "echelle"}
        {@const sc = FormEntry.scale(q)}
        <div class="scale">
          {#if q.visuel}
            <VisualFrame html={withValue(q.visuel, st.valeur)} label={`Visuel : ${q.titre}`} slow={st.slow.q ?? false} replay={st.replay.q ?? 0} minHeight={80} heights={entry.frameHeights} heightKey={hkey(q, "q")} />
          {/if}
          <div class="control">
            <div class="value"><span data-testid="form-scale-value">{st.valeur}</span> {q.echelle?.unite ?? ""}</div>
            <input
              type="range"
              data-testid="form-scale"
              min={sc.min}
              max={sc.max}
              step={sc.pas}
              value={st.valeur}
              aria-label={q.titre}
              oninput={(e) => (entry.etat(q).valeur = Number(e.currentTarget.value))}
            />
            <div class="bounds"><span>{q.echelle?.libelles?.min ?? sc.min}</span><span>{q.echelle?.libelles?.max ?? sc.max}</span></div>
          </div>
        </div>
        <div class="saisie">
          <textarea placeholder="Remarque (facultatif)" value={st.drafts.remarque} oninput={(e) => setDraft("remarque", e.currentTarget.value)}></textarea>
          <div class="row"><button class="choose" data-testid="form-validate" onclick={validateScale}>Valider cette valeur</button></div>
        </div>
      {/if}

      <div class="secondary">
        {#if kindOf(q) === "unique" && q.options.length > 1}
          <button data-testid="form-combine" class:sel={st.panel === "comb"} title="Prendre des éléments de plusieurs options" onclick={() => openPanel("comb")}>Combiner</button>
        {/if}
        <button data-testid="form-later" title="Passer pour l'instant ; la question reste dans la synthèse" onclick={() => entry.skip(q.id)}>Plus tard</button>
        <button data-testid="form-decide" title="Laisser l'agent trancher" onclick={decide}>Choisis pour moi</button>
        {#if kindOf(q) !== "echelle"}
          <button data-testid="form-none" class:sel={st.panel === "aucune"} title="Aucune option ne convient : dire pourquoi" onclick={() => openPanel("aucune")}>Aucune ne convient</button>
        {/if}
        <button data-testid="form-ask" class:sel={st.panel === "dem"} title="Poser une question ou demander une modification, sans répondre" onclick={() => openPanel("dem")}>Demander</button>
        <button data-testid="form-note" class:sel={st.panel === "note"} title="Remarque libre pour l'agent, sans répondre" onclick={() => openPanel("note")}>Remarque</button>
      </div>

      {#if st.panel === "comb"}
        <div class="panel saisie" data-testid="form-panel-comb">
          <span class="dim">Coche au moins deux options et dis ce que tu gardes de chacune.</span>
          {#each q.options as o (o.cle)}
            <div class="comb-line">
              <input
                type="checkbox"
                id={`${entry.id}-${q.id}-comb-${o.cle}`}
                data-testid="form-comb-check"
                data-cle={o.cle}
                checked={st.drafts.combOn[o.cle] ?? false}
                onchange={(e) => { const s = entry.etat(q); s.drafts.combOn = { ...s.drafts.combOn, [o.cle]: e.currentTarget.checked }; }}
              />
              <label for={`${entry.id}-${q.id}-comb-${o.cle}`}><span class="k">{o.cle}</span>{o.titre}</label>
              <input
                type="text"
                data-testid="form-comb-text"
                data-cle={o.cle}
                placeholder={`ce que je garde de ${o.cle}`}
                value={st.drafts.comb[o.cle] ?? ""}
                oninput={(e) => {
                  const s = entry.etat(q);
                  const v = e.currentTarget.value;
                  s.drafts.comb = { ...s.drafts.comb, [o.cle]: v };
                  if (v.trim()) s.drafts.combOn = { ...s.drafts.combOn, [o.cle]: true };
                }}
              />
            </div>
          {/each}
          <textarea placeholder="Remarque générale (facultatif)" value={st.drafts.combNote} oninput={(e) => setDraft("combNote", e.currentTarget.value)}></textarea>
          <div class="row">
            <button class="choose" data-testid="form-comb-send" onclick={combine}>Envoyer la combinaison</button>
            <button onclick={() => (entry.etat(q).panel = null)}>Annuler</button>
          </div>
        </div>
      {:else if st.panel === "aucune" || st.panel === "dem" || st.panel === "note"}
        {@const key = st.panel === "aucune" ? "aucune" : st.panel === "dem" ? "dem" : "note"}
        {@const mode = st.panel === "aucune" ? "aucune" : st.panel === "dem" ? "demande" : "note"}
        <div class="panel saisie" data-testid={`form-panel-${st.panel}`}>
          <textarea
            data-testid="form-panel-text"
            placeholder={st.panel === "aucune"
              ? "Ce qui ne va pas dans ces options, ou ce que tu voudrais à la place"
              : st.panel === "dem"
                ? "Une question sur les options, ou une modification à apporter (nouvelle option, visuel à corriger…)"
                : "Une remarque pour l'agent sur cette question"}
            value={st.drafts[key]}
            oninput={(e) => setDraft(key, e.currentTarget.value)}
          ></textarea>
          <div class="row">
            <button class="choose" data-testid="form-panel-send" onclick={() => message(mode)}>Envoyer à l'agent</button>
            <button onclick={() => (entry.etat(q).panel = null)}>Annuler</button>
          </div>
        </div>
      {/if}

      {#if status}
        <div class="status {status.kind}" data-testid="form-status" data-kind={status.kind}>
          <span>{status.text}</span>
          {#if status.reply}<div class="bubble agent"><b>{who === "Claude" ? "Claude" : "Agent"}</b> {status.reply}</div>{/if}
        </div>
      {/if}

      {#if thread.length}
        <div class="thread" data-testid="form-thread">
          <h5>Échanges sur cette question</h5>
          {#each thread as it (it.key)}
            {#if it.kind === "msg"}
              <div class="bubble you" data-testid="form-message" data-mid={it.key}>
                <span class="dim">{since(it.at)}</span> {it.text} <span class="tag">{it.tag}</span>
                <div class="read" class:ok={!!it.ack} data-testid="form-read">
                  {it.ack ? `✓ pris en compte ${since(it.ack.at)}` : it.delivered ? "remis à l'agent, pas encore lu" : "en file pour l'agent"}
                </div>
              </div>
              {#if it.ack?.texte}<div class="bubble agent" data-testid="form-reply"><b>{who === "Claude" ? "Claude" : "Agent"}</b> {it.ack.texte}</div>{/if}
            {:else}
              <div class="bubble agent" data-testid="form-agent-note"><b>{who === "Claude" ? "Claude" : "Agent"}</b> {it.text}</div>
            {/if}
          {/each}
        </div>
      {/if}
    </div>
  {:else}
    <div class="synthesis" data-testid="form-synthesis">
      {#if !entry.questions.length}
        <h4>Pas encore de question.</h4>
        <p class="dim">L'agent prépare le formulaire ; ses questions s'afficheront ici.</p>
      {:else}
        <h4>Synthèse des décisions</h4>
        <p class="dim">
          {prog.done} / {prog.total} questions tranchées.{prog.total - prog.done ? " Il en reste sans réponse : tu peux quand même valider." : ""}
          L'agent peut encore ajouter des questions : elles s'ouvriront ici directement.
        </p>
        {#if finMessages.length}
          <div class="banner">Synthèse déjà validée à {since(finMessages[finMessages.length - 1].at)}. Tu peux modifier des réponses et valider à nouveau.</div>
        {/if}
        <table>
          <thead><tr><th>Question</th><th>Réponse</th><th>Remarque</th><th></th></tr></thead>
          <tbody>
            {#each list as x (x.id)}
              {@const ok = isValid(x, answers)}
              {@const r = answers.get(x.id)}
              <tr data-testid="form-synth-row" data-q={x.id}>
                <td>{x.titre}</td>
                <td>
                  {#if ok && r}{r.resume}{:else}<span class="missing">{isObsolete(x, answers) ? "à revoir (question modifiée)" : entry.later.includes(x.id) ? "passée" : "sans réponse"}</span>{/if}
                </td>
                <td>{ok && r?.note ? r.note : ""}</td>
                <td><button data-testid="form-goto" onclick={() => entry.goTo(x.id)}>{ok ? "Modifier" : "Répondre"}</button></td>
              </tr>
            {/each}
          </tbody>
        </table>
        <textarea data-testid="form-final-remark" placeholder="Remarque finale (facultatif)" value={entry.remarqueFinale} oninput={(e) => (entry.remarqueFinale = e.currentTarget.value)}></textarea>
        <div class="row">
          <button class="choose" data-testid="form-finish" onclick={finish}>Valider et envoyer à l'agent</button>
          <button data-testid="form-copy" onclick={copyMarkdown}>Copier en Markdown</button>
          <button data-testid="form-download" onclick={download}>Télécharger .md</button>
          {#if copied}<span class="dim">{copied}</span>{/if}
        </div>
        {#if mdFallback}<pre class="md" data-testid="form-md">{mdFallback}</pre>{/if}
      {/if}
      {#if status}
        <div class="status {status.kind}" data-testid="form-status" data-kind={status.kind}>
          <span>{status.text}</span>
          {#if status.reply}<div class="bubble agent"><b>{who === "Claude" ? "Claude" : "Agent"}</b> {status.reply}</div>{/if}
        </div>
      {/if}
    </div>
  {/if}
  {#if !entry.interrupted}<footer class="help dim">
    <kbd>1</kbd>–<kbd>4</kbd> choisir (ou cocher) · <kbd>←</kbd> <kbd>→</kbd> naviguer · <kbd>Échap</kbd> fermer
  </footer>{/if}
</section>

{#if entry.overlay}
  {@const oq = entry.question(entry.overlay.q)}
  {#if oq}<FormOverlay {entry} q={oq} />{/if}
{/if}

<style>
  .form-encart {
    border-left: 2px solid var(--accent);
    padding: 0 0 4px 1.5ch;
    outline: none;
    font-family: inherit;
  }
  .form-encart:focus-visible {
    box-shadow: inset 0 0 0 1px var(--tree);
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0 1ch;
  }
  .bullet {
    color: var(--accent);
  }
  .name {
    color: var(--t-bold);
    font-weight: bold;
  }
  .title {
    color: var(--t-white);
  }
  .dim {
    color: var(--t-dim);
  }
  .prog {
    color: var(--t-dim);
  }
  .nav {
    margin-left: auto;
    display: flex;
    gap: 1ch;
  }
  button {
    font: inherit;
    color: var(--t-fg);
    background: transparent;
    border: 1px solid var(--tree);
    padding: 0 1ch;
    cursor: pointer;
  }
  button:hover:not(:disabled) {
    border-color: var(--accent);
  }
  button:disabled {
    opacity: 0.45;
    cursor: default;
  }
  button.sel {
    border-color: var(--accent);
    color: var(--accent);
  }
  button.choose {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
    font-weight: bold;
  }
  button:focus-visible,
  textarea:focus-visible,
  input:focus-visible {
    outline: 1px solid var(--accent);
    outline-offset: 1px;
  }
  textarea,
  input[type="text"] {
    font: inherit;
    width: 100%;
    box-sizing: border-box;
    color: var(--t-fg);
    background: var(--t-bg);
    border: 1px solid var(--tree);
    padding: 2px 1ch;
  }
  textarea {
    min-height: calc(3 * var(--t-lh));
    resize: vertical;
  }
  .call {
    margin-top: var(--t-lh);
  }
  .call.wait {
    color: var(--warn);
  }
  .call.ended {
    color: var(--t-dim);
  }
  .banner {
    margin-top: var(--t-lh);
    padding: 2px 1ch;
    border: 1px solid var(--tree);
    background: var(--surface);
    display: flex;
    gap: 1ch;
    align-items: flex-start;
    flex-wrap: wrap;
  }
  .banner > span {
    flex: 1;
  }
  .banner.warn {
    border-color: var(--warn);
    background: var(--warn-bg);
  }
  .banner.note {
    border-color: var(--accent);
  }
  .question h3 {
    margin: var(--t-lh) 0 0;
    font-size: inherit;
    color: var(--t-white);
  }
  .qn {
    color: var(--accent);
  }
  .badge {
    color: var(--warn);
    border: 1px solid currentColor;
    padding: 0 0.5ch;
    font-weight: normal;
  }
  .ctx {
    margin: 0;
    color: var(--t-dim);
  }
  .qvisual,
  .scale {
    margin-top: var(--t-lh);
    border: 1px solid var(--tree);
    background: var(--surface);
  }
  .opts {
    margin-top: var(--t-lh);
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 340px), 1fr));
    gap: 1ch;
  }
  .opt {
    border: 1px solid var(--tree);
    background: var(--surface);
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .opt.chosen {
    border-color: var(--accent);
    box-shadow: 0 0 0 1px var(--accent);
  }
  .visual {
    border-bottom: 1px solid var(--tree);
    min-height: 120px;
  }
  .otext {
    padding: 0 1ch 4px;
    display: flex;
    flex-direction: column;
    gap: 4px;
    flex: 1;
  }
  h4 {
    margin: 4px 0 0;
    font-size: inherit;
    color: var(--t-white);
  }
  .k {
    color: var(--accent);
    font-weight: bold;
    margin-right: 1ch;
  }
  ul {
    margin: 0;
    padding-left: 2ch;
    color: var(--t-dim);
  }
  .actions,
  .row,
  .secondary {
    display: flex;
    flex-wrap: wrap;
    gap: 1ch;
    margin-top: auto;
  }
  .secondary {
    margin-top: var(--t-lh);
  }
  .saisie {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-top: 4px;
  }
  .panel {
    margin-top: 4px;
    padding: 4px 1ch;
    border: 1px solid var(--tree);
  }
  .comb-line {
    display: grid;
    grid-template-columns: auto minmax(10ch, 24ch) 1fr;
    gap: 1ch;
    align-items: center;
  }
  .ranking {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .ranking li {
    display: grid;
    grid-template-columns: auto auto minmax(0, 1fr) minmax(0, 240px) auto;
    gap: 1ch;
    align-items: center;
    border: 1px solid var(--tree);
    background: var(--surface);
    padding: 2px 1ch;
  }
  .grip {
    cursor: grab;
    color: var(--t-dim);
  }
  .rank {
    color: var(--accent);
    font-weight: bold;
  }
  .mini {
    max-height: 140px;
    overflow: hidden;
    border: 1px solid var(--tree);
  }
  .arrows {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .control {
    padding: 4px 1ch;
  }
  .control input[type="range"] {
    width: 100%;
    accent-color: var(--accent);
  }
  .value {
    color: var(--accent);
    font-weight: bold;
  }
  .bounds {
    display: flex;
    justify-content: space-between;
    color: var(--t-dim);
  }
  .status {
    margin-top: var(--t-lh);
  }
  .status.ok {
    color: var(--ok);
  }
  .status.err {
    color: var(--danger);
  }
  .status.wait {
    color: var(--t-fg);
  }
  .status.wait::before {
    content: "⏳ ";
  }
  .thread {
    margin-top: var(--t-lh);
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-width: 90ch;
  }
  h5 {
    margin: 0;
    font-size: inherit;
    color: var(--t-dim);
    font-weight: normal;
  }
  .bubble {
    border: 1px solid var(--tree);
    padding: 2px 1ch;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .bubble.agent {
    border-color: var(--accent);
    margin-left: 2ch;
  }
  .tag {
    color: var(--t-dim);
    border: 1px solid var(--tree);
    padding: 0 0.5ch;
  }
  .read {
    color: var(--t-dim);
  }
  .read.ok {
    color: var(--ok);
  }
  .synthesis {
    margin-top: var(--t-lh);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  table {
    border-collapse: collapse;
    width: 100%;
  }
  th,
  td {
    text-align: left;
    padding: 0 1ch;
    border-bottom: 1px solid var(--tree);
    vertical-align: top;
  }
  th {
    color: var(--t-dim);
    font-weight: normal;
  }
  .missing {
    color: var(--warn);
  }
  .md {
    white-space: pre-wrap;
    border: 1px solid var(--tree);
    padding: 4px 1ch;
    user-select: all;
  }
  .help {
    margin-top: var(--t-lh);
  }
  kbd {
    font: inherit;
    border: 1px solid var(--tree);
    padding: 0 0.5ch;
  }
</style>
