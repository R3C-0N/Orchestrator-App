<script lang="ts">
  // Sélecteur des sessions d'un projet (J11, décision 9) : « nouvelle
  // session » en tête, puis les sessions du dossier, de la plus récente à la
  // plus ancienne (titre `ai-title` ou `/rename`, sinon dernier prompt pour
  // une session `-p`). Choisir une session lance la reprise avec tout son
  // historique (`sessions.svelte.ts`, `resumeSession`). Style terminal.
  //
  // Clavier : saisie = filtre, ↑/↓, Entrée choisit, Échap annule (si `oncancel`).
  //
  // J21 (décision 30) : taille réelle de chaque session (fil principal, fils
  // d'agents, résultats d'outils), badge « N Mo archivables », et pour la
  // session sélectionnée : date de purge estimée par Claude Code, « Archiver
  // les anciens agents » (confirmation qui dit ce qu'on perd), « Restaurer ».
  // Au pied : « Vider les archives » (confirmation). Toujours volontaire.
  import { onMount } from "svelte";
  import { SessionList, formatSize, relativeTime, sessionLabel } from "../state/sessions.svelte";
  import { Archives } from "../state/archives.svelte";
  import { archivableBadge, archiveConfirmText, clearConfirmText, diskBytes, megabytes, purgeText } from "../state/archives";
  import type { SessionSummary } from "../core/bindings/SessionSummary";

  let {
    cwd,
    list = new SessionList(cwd),
    onpick,
    onnew,
    oncancel,
    openSessions = [],
    archives = new Archives(cwd, () => openSessions),
  }: {
    cwd: string;
    list?: SessionList;
    /** J21 : `session_id` du CLI des onglets ouverts (jamais archivées). */
    openSessions?: string[];
    /** J21 : tailles et archivage (`session_footprint`…). */
    archives?: Archives;
    /** Reprendre la session `id` (UUID, seule forme acceptée par `resume`, spec 4.6). */
    onpick: (id: string, session: SessionSummary) => void;
    /** Nouvelle session dans `cwd` (entrée « nouvelle session »). */
    onnew?: () => void;
    oncancel?: () => void;
  } = $props();

  let input: HTMLInputElement | undefined = $state();
  let listEl: HTMLElement | undefined = $state();
  /** -1 = « nouvelle session » (si `onnew`), sinon index dans `list.visible`. */
  let cursor = $state(0);
  const hasNew = $derived(onnew !== undefined && list.filter.trim() === "");
  const first = $derived(hasNew ? -1 : 0);

  onMount(() => {
    input?.focus();
    if (list.items.length === 0 && !list.loading) void list.refresh();
    void archives.refresh();
  });

  /** Confirmation en attente : archivage d'une session, ou vidage des archives. */
  let confirm: { kind: "archive"; id: string } | { kind: "clear"; all: boolean } | null = $state(null);
  const selectedSession = $derived(cursor >= 0 ? (list.visible[cursor] ?? null) : null);
  const fp = $derived(selectedSession ? archives.get(selectedSession.id) : undefined);
  const purge = $derived(fp && archives.data ? purgeText(fp.purge_at, archives.data.cleanup_period_days) : null);
  /** Archives de sessions déjà purgées par le CLI (absentes de la liste) : seulement visibles ici. */
  const purged = $derived.by(() => {
    const ids = new Set(list.items.map((s) => s.id));
    const gone = (archives.data?.sessions ?? []).filter((s) => s.archives > 0 && !ids.has(s.session_id));
    return { count: gone.reduce((t, s) => t + s.archives, 0), bytes: gone.reduce((t, s) => t + s.archive_bytes, 0) };
  });

  async function doConfirm() {
    const c = confirm;
    confirm = null;
    if (!c) return;
    if (c.kind === "archive") await archives.archive(c.id);
    else await archives.clear(c.all);
    input?.focus();
  }

  function cancelConfirm() {
    confirm = null;
    input?.focus();
  }

  $effect(() => {
    // Nouvelle liste ou nouveau filtre : on revient en tête.
    void list.visible;
    cursor = first;
  });

  function choose() {
    if (cursor === -1) onnew?.();
    else {
      const s = list.visible[cursor];
      if (s) onpick(s.id, s);
    }
  }

  /** Entrée ou Espace sur une option qui a le focus (clic au clavier). */
  function activate(e: KeyboardEvent, run: () => void) {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      run();
    } else onkeydown(e);
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const d = e.key === "ArrowDown" ? 1 : -1;
      cursor = Math.min(list.visible.length - 1, Math.max(first, cursor + d));
      list.selected = Math.max(0, cursor);
      listEl?.querySelector(`[data-index="${cursor}"]`)?.scrollIntoView({ block: "nearest" });
    } else if (e.key === "Enter") {
      e.preventDefault();
      choose();
    } else if (e.key === "Escape" && oncancel) {
      e.preventDefault();
      oncancel();
    }
  }
</script>

<section class="picker" data-testid="session-picker" aria-label="Sessions du projet">
  <div class="title">Reprendre une session <span class="cwd">{cwd}</span></div>
  <div class="filter">
    <span class="caret">❯</span>
    <input
      bind:this={input}
      value={list.filter}
      oninput={(e) => list.setFilter(e.currentTarget.value)}
      {onkeydown}
      role="combobox"
      aria-expanded="true"
      aria-controls="session-listbox"
      aria-activedescendant={hasNew || list.visible.length > 0 ? `session-opt-${cursor}` : undefined}
      placeholder="filtrer"
      aria-label="Filtrer les sessions"
      spellcheck="false"
      autocomplete="off"
    />
  </div>
  <div class="rule"></div>
  <ul bind:this={listEl} id="session-listbox" role="listbox" aria-label="Sessions">
    {#if hasNew}
      <li
        role="option"
        aria-selected={cursor === -1}
        data-index={-1}
        data-testid="session-new"
        class:sel={cursor === -1}
        id="session-opt--1"
        tabindex="-1"
        onmousemove={() => (cursor = -1)}
        onclick={() => onnew?.()}
        onkeydown={(e) => activate(e, () => onnew?.())}
      >
        <span class="mark">{cursor === -1 ? "❯" : " "}</span>
        <span class="label">Nouvelle session</span>
        <span class="info"></span>
      </li>
    {/if}
    {#if list.loading}
      <li class="dim"><span></span><span>Lecture des transcripts…</span></li>
    {:else if list.error}
      <li class="err" data-testid="picker-error"><span></span><span>{list.error}</span></li>
    {:else if list.visible.length === 0}
      <li class="dim">
        <span></span><span>{list.items.length === 0 ? "Aucune session pour ce dossier." : "Aucune session ne correspond."}</span>
      </li>
    {/if}
    {#each list.visible as s, i (s.id)}
      {@const f = archives.get(s.id)}
      {@const badge = archivableBadge(f)}
      <li
        role="option"
        aria-selected={i === cursor}
        data-index={i}
        data-testid="session-row"
        data-session-id={s.id}
        class:sel={i === cursor}
        id="session-opt-{i}"
        tabindex="-1"
        onmousemove={() => (cursor = i)}
        onclick={() => onpick(s.id, s)}
        onkeydown={(e) => activate(e, () => onpick(s.id, s))}
      >
        <span class="mark">{i === cursor ? "❯" : " "}</span>
        <span class="label" class:untitled={!s.title}>{sessionLabel(s)}</span>
        <span class="info"
          ><span data-testid="session-size">{relativeTime(s.modified)} · {formatSize(f ? diskBytes(f) : s.size_bytes)}</span
          >{s.entrypoint && s.entrypoint !== "cli" ? ` · ${s.entrypoint}` : ""}{#if badge}<span
              class="badge"
              class:muted={f?.blocked != null}
              title={f?.blocked ?? undefined}
              data-testid="archivable-badge">{` · ${badge}`}</span
            >{/if}{#if f && f.pending_archives > 0}<span class="badge" data-testid="pending-mark">{" · archivage à terminer"}</span>{/if}{#if f && f.archives > 0}<span class="archived" data-testid="archived-mark">{" · archivé"}</span>{/if}</span
        >
      </li>
    {/each}
  </ul>
  <div class="rule"></div>
  {#if confirm}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div
      class="confirm"
      role="alertdialog"
      aria-label="Confirmation"
      tabindex="-1"
      data-testid="archive-confirm"
      onkeydown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          cancelConfirm();
        }
      }}
    >
      {#if confirm.kind === "archive"}
        {@const cf = archives.get(confirm.id)}
        {#if cf}
          {#each archiveConfirmText(cf) as line, i (i)}<div class={i === 2 ? "warn" : ""}>{line}</div>{/each}
        {/if}
      {:else}
        <div class="warn">
          {clearConfirmText(
            confirm.all ? (archives.data?.all_archive_bytes ?? 0) : (archives.data?.project_archive_bytes ?? 0),
            confirm.all,
            archives.data?.pending_archive_bytes ?? 0,
          )}
        </div>
      {/if}
      <div class="actions">
        <button data-testid="archive-confirm-ok" onclick={() => void doConfirm()}
          >{confirm.kind === "clear"
            ? "Supprimer les archives"
            : archives.get(confirm.id)?.archivable_agents === 0
              ? "Terminer l'archivage"
              : "Archiver"}</button
        >
        <!-- Focus par défaut sur « Annuler » : Entrée ne détruit rien. -->
        <!-- svelte-ignore a11y_autofocus -->
        <button data-testid="archive-confirm-cancel" autofocus onclick={cancelConfirm}>Annuler</button>
      </div>
    </div>
  {:else if selectedSession && fp}
    <div class="detail" data-testid="session-footprint">
      <span
        >fil {formatSize(fp.main_bytes)} · agents {formatSize(fp.subagents_bytes)} ({fp.agents}) · résultats d'outils {formatSize(
          fp.tool_results_bytes,
        )}{fp.archives > 0
          ? ` · archivé : ${fp.archived_agents} agents, ${megabytes(fp.archived_bytes)} (zip ${megabytes(fp.archive_bytes)})`
          : ""}</span
      >
      {#if purge}<span class:soon={purge.soon} data-testid="purge-date">{` · ${purge.text}`}</span>{/if}
      {#if fp.pending_archives > 0}<span class="soon" data-testid="pending-detail"
          >{" · archivage à terminer (suppression interrompue) : « Terminer l'archivage » ou « Restaurer »"}</span
        >{/if}
      <span class="actions">
        {#if fp.archivable_agents > 0 || fp.pending_archives > 0}
          <button
            data-testid="archive-button"
            disabled={archives.busy !== null || fp.blocked !== null}
            title={fp.blocked ?? "Archiver les fils des agents terminés depuis plus de 7 jours"}
            onclick={() => (confirm = { kind: "archive", id: fp.session_id })}
            >{fp.archivable_agents === 0 ? "Terminer l'archivage" : "Archiver les anciens agents"}</button
          >
          {#if fp.blocked}<span class="dim" data-testid="archive-blocked">({fp.blocked})</span>{/if}
        {/if}
        {#if fp.archives > 0}
          <button data-testid="restore-button" disabled={archives.busy !== null} onclick={() => void archives.restore(fp.session_id)}
            >Restaurer</button
          >
        {/if}
      </span>
    </div>
  {/if}
  {#if archives.busy}
    <div class="dim" data-testid="archive-busy">
      {archives.busy === "archive" ? "Archivage…" : archives.busy === "restore" ? "Restauration…" : "Suppression…"}
    </div>
  {:else if archives.message}
    <div class:err={archives.message.error} class:dim={!archives.message.error} data-testid="archive-message">{archives.message.text}</div>
  {/if}
  <div class="foot">
    ↑/↓ naviguer · Entrée {cursor === -1 ? "démarrer" : "reprendre"}{oncancel ? " · Échap annuler" : ""}
    {#if list.loadMs !== null}· {list.items.length} sessions · {list.loadMs} ms{/if}
    {#if archives.data && archives.data.all_archive_bytes > 0 && !confirm}
      {#if purged.count > 0}<span class="dim" data-testid="purged-archives"
          >{` · ${purged.count} archive${purged.count > 1 ? "s" : ""} de sessions purgées par Claude Code (${megabytes(purged.bytes)})`}</span
        >{/if}
      <span class="actions">
        {#if archives.data.project_archive_bytes > 0}
          <button data-testid="clear-archives" disabled={archives.busy !== null} onclick={() => (confirm = { kind: "clear", all: false })}
            >Vider les archives du projet ({megabytes(archives.data.project_archive_bytes)})</button
          >
        {/if}
        {#if archives.data.all_archive_bytes > archives.data.project_archive_bytes}
          <button data-testid="clear-all-archives" disabled={archives.busy !== null} onclick={() => (confirm = { kind: "clear", all: true })}
            >Vider toutes les archives ({megabytes(archives.data.all_archive_bytes)})</button
          >
        {/if}
      </span>
    {/if}
  </div>
</section>

<style>
  .picker {
    display: flex;
    flex-direction: column;
    min-height: 0;
    flex: 1;
    padding: 0 1ch;
    background: var(--t-bg);
    color: var(--t-fg);
    line-height: 18px;
  }
  .title {
    color: var(--t-bold);
    font-weight: bold;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .cwd {
    color: var(--t-dim);
    font-weight: normal;
  }
  .filter {
    display: grid;
    grid-template-columns: 2ch 1fr;
  }
  .caret {
    color: var(--t-dim);
  }
  input {
    background: transparent;
    border: none;
    outline: none;
    color: var(--t-fg);
    font: inherit;
    padding: 0;
  }
  input::placeholder {
    color: var(--t-dim);
  }
  .rule {
    border-top: 1px solid var(--rule);
    margin: 2px 0;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    overflow-y: auto;
    min-height: 0;
    flex: 1;
  }
  li {
    display: grid;
    grid-template-columns: 2ch minmax(0, 1fr) auto;
    gap: 0 2ch;
    white-space: nowrap;
    cursor: default;
  }
  .label {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .label.untitled {
    color: var(--t-dim);
  }
  .info {
    color: var(--t-dim);
  }
  li.sel .mark,
  li.sel .label {
    color: var(--t-lavender);
  }
  .dim,
  .foot {
    color: var(--t-dim);
  }
  .err {
    color: var(--t-error);
  }
  /* J21 : tailles et archivage. */
  .badge {
    color: var(--warn);
  }
  /* Session bloquée (ouverte, active) : badge atténué, raison au survol. */
  .badge.muted {
    color: var(--t-dim);
  }
  .detail,
  .confirm {
    color: var(--t-dim);
    white-space: normal;
  }
  .confirm {
    border-left: 2px solid var(--warn);
    padding-left: 1ch;
    color: var(--t-fg);
  }
  .confirm .warn,
  .soon {
    color: var(--warn);
  }
  .actions {
    display: inline-flex;
    gap: 1ch;
    margin-left: 1ch;
  }
  .confirm .actions {
    margin: 2px 0 0;
  }
  button {
    background: transparent;
    color: var(--t-fg);
    border: 1px solid var(--rule);
    font: inherit;
    line-height: 16px;
    padding: 0 1ch;
    cursor: pointer;
  }
  button:hover:not(:disabled),
  button:focus-visible {
    color: var(--t-lavender);
    border-color: var(--t-lavender);
  }
  button:disabled {
    color: var(--t-dim);
    cursor: default;
  }
</style>
