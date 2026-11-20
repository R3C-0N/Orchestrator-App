<script lang="ts">
  // Saisie (jalon J7), restylée d'après la maquette J15 : cadre arrondi sur
  // fond `--surface`, « ❯ » en dégradé, collée en bas ; indication à droite au-dessus
  // de la saisie (« Esc again to clear », `a*`), à la place de
  // « ◐ medium · /effort ». Texte d'invite gris tant qu'aucun message n'a été
  // envoyé (`01`), rien ensuite (`n*`).
  //
  // Clavier propre à la saisie (les raccourcis globaux sont dans
  // `state/keys.svelte.ts`, appliqués par `App.svelte`) :
  // - Entrée envoie ; Maj+Entrée insère un saut de ligne ; le collage garde
  //   les sauts de ligne (zone de texte qui grandit avec son contenu) ;
  // - ↑ sur la première ligne / ↓ sur la dernière : historique des messages ;
  // - `/` tapé dans une saisie vide : palette (J10) ; palette ouverte : ↑↓
  //   choisissent, Entrée envoie ou insère la commande, Tab l'insère ; sans
  //   correspondance, Entrée et Tab ne font rien ;
  // - sélecteur de modèle ouvert : ↑↓ choisit, Entrée valide (Échap le ferme,
  //   via le gestionnaire global).
  //
  // Pièces jointes (maquette « Orchestrator », 2026-11-20, `attachments.ts`) :
  // un long texte collé, un fichier collé ou un fichier déposé (glisser-
  // déposer de Tauri, qui donne les chemins, ou du navigateur) devient une
  // carte au-dessus de la saisie et une pastille dans le texte ; un clic sur
  // la carte l'ouvre en grand, ✕ la retire. Retour arrière juste après une
  // pastille (Suppr juste avant) l'efface entière. À l'envoi, les pastilles
  // sont remplacées par leur contenu. Une image collée (sans chemin) part en
  // jeton que le cœur écrit dans un dossier temporaire (chemin à la place).
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import type { ModelInfo } from "../core/bindings/ModelInfo";
  import Palette, { type PaletteEntry } from "./Palette.svelte";
  import {
    type Attachment,
    expand,
    fileContentAttachment,
    isLongPaste,
    marker,
    MAX_IMAGE_BYTES,
    PASTE_IMAGE_TYPES,
    pastedImageAttachment,
    pathAttachment,
    present,
    preview,
    segments,
    textAttachment,
  } from "./attachments";

  let {
    draft = $bindable(""),
    disabled = false,
    placeholder = "",
    hint = null,
    history = () => [],
    models = [],
    currentModel = null,
    pickerOpen = $bindable(false),
    onsubmit,
    onslash,
    onpick,
    oninputchange,
    palette = null,
    onpalettemove,
    onpalettechoose,
  }: {
    draft?: string;
    disabled?: boolean;
    placeholder?: string;
    hint?: string | null;
    /** Messages déjà envoyés, du plus ancien au plus récent. */
    history?: () => string[];
    models?: ModelInfo[];
    /** Modèle résolu en cours (`init.model`), pour la coche. */
    currentModel?: string | null;
    pickerOpen?: boolean;
    onsubmit: (text: string) => void;
    /** `/` tapé en début de saisie (palette, J10). */
    onslash?: () => void;
    onpick?: (model: ModelInfo) => void;
    oninputchange?: () => void;
    /** Palette ouverte (J10) : entrées filtrées, sélection, colonne des noms. */
    palette?: { entries: PaletteEntry[]; sel: number; nameWidth: number } | null;
    onpalettemove?: (d: number) => void;
    /** `enter` : envoie ou insère comme le TUI ; `tab` et `click` : insère. */
    onpalettechoose?: (index: number, how: "enter" | "tab" | "click") => void;
  } = $props();

  let el: HTMLTextAreaElement | undefined = $state();
  /** Position dans l'historique pendant une navigation ↑↓ (`null` hors navigation). */
  let histPos: number | null = null;
  let histList: string[] = [];
  /** Brouillon gardé quand on remonte l'historique. */
  let saved = "";
  let pick = $state(0);

  /** Pièces jointes dont la pastille est dans la saisie. */
  let attachments: Attachment[] = $state([]);
  /** Pièce ouverte en grand. */
  let viewer: Attachment | null = $state(null);
  /** Fichiers glissés au-dessus de la fenêtre. */
  let dropping = $state(false);
  /** Message local (fichier refusé), effacé à la frappe suivante. */
  let attachNote: string | null = $state(null);
  let mirror: HTMLDivElement | undefined = $state();
  let closeBtn: HTMLButtonElement | undefined = $state();

  const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  /** Au-delà, un fichier collé n'est pas lu (la saisie n'est pas un éditeur). */
  const MAX_FILE_BYTES = 1_000_000;

  // Pastille effacée (Échap deux fois, envoi, édition) : la pièce part avec.
  $effect(() => {
    const kept = present(draft, attachments);
    if (kept.length !== attachments.length) attachments = kept;
  });

  $effect(() => {
    if (viewer) closeBtn?.focus();
  });

  // Glisser-déposer de fichiers : Tauri intercepte le dépôt et donne les
  // chemins (`dragDropEnabled` par défaut) ; les événements HTML ne portent
  // alors pas les fichiers. Hors de Tauri, rien à écouter.
  $effect(() => {
    if (!inTauri) return;
    let stop: (() => void) | null = null;
    let gone = false;
    try {
      getCurrentWebview()
        .onDragDropEvent((e) => {
          const p = e.payload;
          if (p.type === "enter" || p.type === "over") dropping = !disabled;
          else if (p.type === "leave") dropping = false;
          else {
            dropping = false;
            if (!disabled) for (const path of p.paths) addAttachment(pathAttachment(path, attachments));
          }
        })
        .then((un) => (gone ? un() : (stop = un)))
        .catch(() => {});
    } catch {
      // API de la webview absente (IPC simulé) : pas de dépôt de fichiers.
    }
    return () => {
      gone = true;
      stop?.();
    };
  });

  /** Insère `text` à la place de la sélection, curseur après. */
  function insertAtCaret(text: string): void {
    const start = el ? el.selectionStart : draft.length;
    const end = el ? el.selectionEnd : draft.length;
    draft = draft.slice(0, start) + text + draft.slice(end);
    const at = start + text.length;
    queueMicrotask(() => {
      if (!el) return;
      el.focus();
      el.selectionStart = el.selectionEnd = at;
    });
    histPos = null;
    oninputchange?.();
  }

  function addAttachment(a: Attachment): void {
    attachNote = null;
    attachments = [...attachments, a];
    const start = el ? el.selectionStart : draft.length;
    const end = el ? el.selectionEnd : draft.length;
    const before = start > 0 && !/\s/.test(draft[start - 1]) ? " " : "";
    const after = end < draft.length && /\s/.test(draft[end]) ? "" : " ";
    insertAtCaret(before + marker(a) + after);
  }

  function removeAttachment(a: Attachment): void {
    const m = marker(a);
    draft = draft.split(m + " ").join("").split(m).join("");
    attachments = attachments.filter((x) => x.id !== a.id);
    if (viewer?.id === a.id) viewer = null;
    el?.focus();
  }

  function readDataUrl(f: File): Promise<string> {
    return new Promise((resolve, reject) => {
      const r = new FileReader();
      r.onload = () => resolve(String(r.result));
      r.onerror = () => reject(r.error);
      r.readAsDataURL(f);
    });
  }

  async function addFiles(files: File[]): Promise<void> {
    for (const f of files) {
      if (f.type.startsWith("image/")) {
        // Image collée (capture d'écran…) : pas de chemin ; le cœur l'écrit
        // dans un dossier temporaire à l'envoi et donne ce chemin à Claude.
        if (!PASTE_IMAGE_TYPES.includes(f.type)) {
          attachNote = `${f.name} : type d'image non pris en charge, déposez-le`;
        } else if (f.size > MAX_IMAGE_BYTES) {
          attachNote = `${f.name} : image de plus de 20 Mo, déposez-la`;
        } else {
          addAttachment(pastedImageAttachment(f.name, await readDataUrl(f), f.size, attachments));
        }
        continue;
      }
      if (f.size > MAX_FILE_BYTES) {
        attachNote = `${f.name} : trop gros pour être collé, déposez-le`;
        continue;
      }
      const text = await f.text();
      if (text.includes("\u0000")) {
        attachNote = `${f.name} : fichier binaire, déposez-le`;
        continue;
      }
      addAttachment(fileContentAttachment(f.name, text, attachments));
    }
  }

  function onpaste(e: ClipboardEvent): void {
    const data = e.clipboardData;
    if (!data) return;
    const files = Array.from(data.files ?? []);
    if (files.length > 0) {
      e.preventDefault();
      void addFiles(files);
      return;
    }
    const text = data.getData("text/plain");
    if (isLongPaste(text)) {
      e.preventDefault();
      addAttachment(textAttachment(text, attachments));
    }
  }

  function ondragover(e: DragEvent): void {
    if (disabled || !e.dataTransfer) return;
    e.preventDefault();
    dropping = true;
  }

  function ondrop(e: DragEvent): void {
    dropping = false;
    if (disabled || !e.dataTransfer) return;
    const files = Array.from(e.dataTransfer.files ?? []);
    const text = e.dataTransfer.getData("text/plain");
    if (files.length === 0 && !text) return;
    e.preventDefault();
    if (files.length > 0) void addFiles(files);
    else if (isLongPaste(text)) addAttachment(textAttachment(text, attachments));
    else insertAtCaret(text);
  }

  /** Retour arrière juste après une pastille (Suppr juste avant) : pastille entière. */
  function eraseMarker(t: HTMLTextAreaElement, back: boolean): boolean {
    if (t.selectionStart !== t.selectionEnd) return false;
    const at = t.selectionStart;
    for (const a of attachments) {
      const m = marker(a);
      const start = back ? at - m.length : at;
      if (start >= 0 && draft.slice(start, start + m.length) === m) {
        draft = draft.slice(0, start) + draft.slice(start + m.length);
        queueMicrotask(() => {
          if (el) el.selectionStart = el.selectionEnd = start;
        });
        return true;
      }
    }
    return false;
  }

  function onscroll(): void {
    if (mirror && el) mirror.scrollTop = el.scrollTop;
  }

  function onviewerkey(e: KeyboardEvent): void {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      viewer = null;
      el?.focus();
    }
  }

  export function focus(): void {
    el?.focus();
  }

  /** Focus, curseur en fin de texte (après une commande insérée par la palette). */
  export function focusEnd(): void {
    el?.focus();
    queueMicrotask(() => {
      if (el) el.selectionStart = el.selectionEnd = el.value.length;
    });
  }

  export function element(): HTMLTextAreaElement | undefined {
    return el;
  }

  /** Quitte la navigation dans l'historique (saisie effacée par un raccourci). */
  export function resetHistory(): void {
    histPos = null;
  }

  /** Texte sélectionné dans la zone de saisie. */
  export function hasSelection(): boolean {
    return !!el && el.selectionStart !== el.selectionEnd;
  }

  $effect(() => {
    if (pickerOpen) {
      const i = models.findIndex((m) => (m.resolved ?? m.value) === currentModel);
      pick = i >= 0 ? i : 0;
    }
  });

  function caretOnFirstLine(t: HTMLTextAreaElement): boolean {
    return t.selectionStart === t.selectionEnd && !t.value.slice(0, t.selectionStart).includes("\n");
  }
  function caretOnLastLine(t: HTMLTextAreaElement): boolean {
    return t.selectionStart === t.selectionEnd && !t.value.slice(t.selectionEnd).includes("\n");
  }

  function setDraft(text: string): void {
    draft = text;
    queueMicrotask(() => {
      if (el) el.selectionStart = el.selectionEnd = el.value.length;
    });
  }

  function onkeydown(e: KeyboardEvent): void {
    const plain = !e.ctrlKey && !e.altKey && !e.metaKey;
    // Composition IME : Entrée et les flèches appartiennent à l'IME.
    if (e.isComposing || e.keyCode === 229) return;
    // Palette ouverte sans correspondance (Ctrl+K) : Entrée et Tab ne font
    // rien ; le filtre tapé n'est jamais envoyé comme message.
    if (palette && plain && !e.shiftKey && palette.entries.length === 0 && (e.key === "Enter" || e.key === "Tab")) {
      e.preventDefault();
      return;
    }
    if (palette && plain && !e.shiftKey && palette.entries.length > 0) {
      if (e.key === "ArrowUp" || e.key === "ArrowDown") {
        e.preventDefault();
        onpalettemove?.(e.key === "ArrowUp" ? -1 : 1);
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        onpalettechoose?.(palette.sel, e.key === "Enter" ? "enter" : "tab");
        return;
      }
    }
    if (pickerOpen && plain && !e.shiftKey && models.length > 0) {
      if (e.key === "ArrowUp" || e.key === "ArrowDown") {
        e.preventDefault();
        const d = e.key === "ArrowUp" ? -1 : 1;
        pick = (pick + d + models.length) % models.length;
        return;
      }
      if (e.key === "Enter") {
        e.preventDefault();
        onpick?.(models[pick]);
        return;
      }
    }
    if (e.key === "Enter" && plain && !e.shiftKey) {
      e.preventDefault();
      const text = draft;
      if (text.trim().length === 0) return;
      histPos = null;
      onsubmit(attachments.length > 0 ? expand(text, attachments) : text);
      return;
    }
    if (!plain || e.shiftKey || !el) return;
    if ((e.key === "Backspace" || e.key === "Delete") && attachments.length > 0) {
      if (eraseMarker(el, e.key === "Backspace")) e.preventDefault();
      return;
    }
    if (e.key === "ArrowUp" && caretOnFirstLine(el)) {
      if (histPos === null) {
        histList = history();
        if (histList.length === 0) return;
        saved = draft;
        histPos = histList.length;
      }
      if (histPos === 0) return;
      e.preventDefault();
      histPos--;
      setDraft(histList[histPos]);
    } else if (e.key === "ArrowDown" && histPos !== null && caretOnLastLine(el)) {
      e.preventDefault();
      histPos++;
      if (histPos >= histList.length) {
        histPos = null;
        setDraft(saved);
      } else setDraft(histList[histPos]);
    }
  }

  function oninput(): void {
    histPos = null;
    attachNote = null;
    oninputchange?.();
    if (draft === "/") onslash?.();
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="prompt term" data-testid="prompt" {ondragover} {ondrop} ondragleave={() => (dropping = false)}>
  {#if pickerOpen}
    <div class="picker" data-testid="model-picker" role="listbox" aria-label="Modèle">
      <div class="b">Select model</div>
      {#if models.length === 0}
        <div class="dim">  Aucun modèle annoncé par le CLI (réponse à initialize).</div>
      {/if}
      {#each models as m, i (m.value)}
        <div class="opt" class:sel={i === pick} role="option" aria-selected={i === pick} data-value={m.value}>
          <span>{i === pick ? "❯" : " "} {i + 1}. {m.display_name ?? m.value}{(m.resolved ?? m.value) ===
            currentModel
              ? " ✔"
              : ""}</span>
          <span class="dim">  {m.resolved ?? m.value}</span>
        </div>
      {/each}
      <div class="dim">Enter to select · ↑/↓ to navigate · Esc to cancel</div>
    </div>
  {/if}
  {#if palette}
    <!-- Menu `/` au-dessus de la saisie, à la place de l'indication (`10`). -->
    <Palette
      entries={palette.entries}
      sel={palette.sel}
      nameWidth={palette.nameWidth}
      onchoose={(i) => onpalettechoose?.(i, "click")}
    />
  {:else}
    <div class="hint dim" data-testid="prompt-hint">{hint ?? attachNote ?? ""}</div>
  {/if}
  <div class="line" class:dropping data-testid="prompt-box">
    {#if attachments.length > 0}
      <div class="atts" role="list" aria-label="Pièces jointes" data-testid="attachments">
        {#each attachments as a (a.id)}
          <div class="att" role="listitem">
            <button class="card" aria-label="Ouvrir {a.name} en grand" onclick={() => (viewer = a)}>
              {#if a.kind === "image"}
                <span class="thumb img" aria-hidden="true">
                  <span class="bar"></span>
                  <span class="mid"><span></span><span class="acc"></span></span>
                  <span class="bar thin"></span>
                </span>
              {:else}
                <span class="thumb">{preview(a)}</span>
              {/if}
              <span class="title"><span class="grad b">{a.glyph}</span><span class="name">{a.name}</span></span>
              <span class="meta">{a.meta}</span>
            </button>
            <button class="x" aria-label="Retirer {a.name}" onclick={() => removeAttachment(a)}>
              <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"
                ><path d="M1.5 1.5l7 7M8.5 1.5l-7 7" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"
                ></path></svg
              >
            </button>
          </div>
        {/each}
      </div>
    {/if}
    <div class="row">
      <span class="g caret grad">❯</span>
      <div class="field">
        {#if attachments.length > 0}
          <!-- Pastilles dessinées sous la zone de texte, dont le texte est
               transparent ; les crochets du marqueur restent, invisibles, pour
               garder les largeurs (police à chasse fixe). -->
          <div class="mirror" class:off={disabled} bind:this={mirror} aria-hidden="true">
            {#each segments(draft, attachments) as s, i (i)}{#if s.att}<span class="chip" data-testid="chip"
                  ><span class="br">[</span><span class="grad b">{s.att.glyph}</span><span class="br">{"\u00a0"}</span
                  >{s.att.label}<span class="br">]</span></span
                >{:else}{s.text}{/if}{/each}{"​"}
          </div>
        {/if}
        <textarea
          bind:this={el}
          bind:value={draft}
          class:masked={attachments.length > 0}
          {onkeydown}
          {oninput}
          {onpaste}
          {onscroll}
          {placeholder}
          {disabled}
          rows="1"
          spellcheck="false"
          autocomplete="off"
          aria-label="Message"
        ></textarea>
      </div>
    </div>
  </div>
  {#if viewer}
    <!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
    <div class="veil" onclick={(e) => e.target === e.currentTarget && (viewer = null)} onkeydown={onviewerkey}>
      <div class="viewer" role="dialog" aria-modal="true" aria-label={viewer.name} data-testid="attachment-viewer">
        <div class="vhead">
          <span class="grad b">{viewer.glyph}</span>
          <span class="vname">{viewer.name}</span>
          <span class="vmeta">{viewer.meta}</span>
          <span class="sp"></span>
          <button class="vclose" bind:this={closeBtn} aria-label="Fermer l'aperçu" onclick={() => (viewer = null)}>
            <svg width="12" height="12" viewBox="0 0 10 10" aria-hidden="true"
              ><path d="M1.5 1.5l7 7M8.5 1.5l-7 7" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"
              ></path></svg
            >
          </button>
        </div>
        <div class="vbody">
          {#if viewer.content !== null}
            {#each viewer.content.replace(/\r?\n$/, "").split(/\r?\n/) as l, i (i)}
              <div class="vl"><span class="n">{i + 1}</span><span class="t">{l || " "}</span></div>
            {/each}
          {:else if viewer.data}
            <div class="vl"><span class="n"></span><span class="t">Image collée depuis le presse-papiers.</span></div>
            <div class="vl">
              <span class="n"></span><span class="t dim"
                >Enregistrée dans un dossier temporaire à l'envoi, puis envoyée comme chemin : Claude lit le fichier.</span
              >
            </div>
          {:else}
            <div class="vl"><span class="n"></span><span class="t">{viewer.path}</span></div>
            <div class="vl"><span class="n"></span><span class="t dim">Envoyé comme chemin : Claude lit le fichier.</span></div>
          {/if}
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
  .prompt {
    flex: none;
    padding: 0 14px;
  }
  .hint {
    text-align: right;
    padding-right: 1ch;
    white-space: pre;
    height: var(--t-lh);
    overflow: hidden;
  }
  .line {
    border: 1px solid var(--rule);
    border-radius: 8px;
    background: var(--surface);
    padding: 10px 12px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .line.dropping {
    border-style: dashed;
    border-color: var(--t-lavender);
  }
  .row {
    display: grid;
    grid-template-columns: 2ch minmax(0, 1fr);
  }
  .atts {
    display: flex;
    gap: 8px;
    overflow-x: auto;
    padding-bottom: 2px;
  }
  .att {
    position: relative;
    flex: 0 0 210px;
  }
  .card {
    display: flex;
    flex-direction: column;
    width: 100%;
    padding: 0;
    border: 1px solid var(--rule);
    border-radius: 8px;
    background: var(--bg);
    color: var(--fg);
    font: inherit;
    text-align: left;
    cursor: pointer;
    overflow: hidden;
  }
  .thumb {
    display: block;
    height: 62px;
    padding: 6px 8px;
    box-sizing: border-box;
    overflow: hidden;
    font-size: 9px;
    line-height: 1.35;
    color: var(--dim);
    white-space: pre;
    -webkit-mask-image: linear-gradient(#000 55%, transparent);
    mask-image: linear-gradient(#000 55%, transparent);
  }
  .thumb.img {
    display: flex;
    flex-direction: column;
    gap: 3px;
    background: var(--surface);
    -webkit-mask-image: none;
    mask-image: none;
  }
  .thumb.img .bar {
    display: block;
    height: 5px;
    border-radius: 2px;
    background: var(--rule);
  }
  .thumb.img .bar.thin {
    height: 4px;
  }
  .thumb.img .mid {
    display: flex;
    gap: 3px;
    flex: 1 1 auto;
  }
  .thumb.img .mid > span {
    flex: 3 1 0;
    border-radius: 2px;
    background: var(--rule);
  }
  .thumb.img .mid > .acc {
    flex: 1 1 0;
    background: var(--accent-grad);
    opacity: 0.7;
  }
  .title {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 8px;
    border-top: 1px solid var(--rule);
    min-width: 0;
  }
  .name {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--strong);
    font-size: 12px;
  }
  .meta {
    padding: 0 8px 6px 8px;
    font-size: 11px;
    color: var(--dim);
  }
  .b {
    font-weight: 700;
  }
  .x {
    position: absolute;
    top: 4px;
    right: 4px;
    width: 22px;
    height: 22px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: 1px solid var(--rule);
    border-radius: 4px;
    background: var(--surface);
    color: var(--fg);
    cursor: pointer;
    padding: 0;
  }
  .field {
    position: relative;
    min-width: 0;
  }
  .mirror {
    position: absolute;
    inset: 0;
    overflow: hidden;
    pointer-events: none;
    color: var(--strong);
    line-height: var(--t-lh);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .mirror.off {
    color: var(--t-dim);
  }
  /* Pastille : cadre et fond sans changer la largeur des caractères. */
  .chip {
    background: var(--bg);
    border-radius: 4px;
    box-shadow: inset 0 0 0 1px var(--rule);
  }
  .chip .br {
    color: transparent;
  }
  textarea.masked,
  textarea.masked:disabled {
    position: relative;
    color: transparent;
  }
  .veil {
    position: fixed;
    inset: 0;
    z-index: 50;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 48px;
    background: rgba(0, 0, 0, 0.55);
  }
  .viewer {
    width: 100%;
    max-width: 960px;
    height: 100%;
    max-height: 720px;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--rule);
    border-radius: 10px;
    background: var(--bg);
    box-shadow: 0 20px 60px rgba(0, 0, 0, 0.45);
    overflow: hidden;
  }
  .vhead {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 12px 10px 16px;
    background: var(--bar);
    border-bottom: 1px solid var(--rule);
  }
  .vname {
    color: var(--strong);
    font-weight: 700;
  }
  .vmeta {
    color: var(--dim);
    font-size: 12px;
  }
  .sp {
    flex: 1 1 auto;
  }
  .vclose {
    width: 32px;
    height: 32px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: 1px solid var(--rule);
    border-radius: 6px;
    background: var(--surface);
    color: var(--fg);
    cursor: pointer;
    padding: 0;
  }
  .vbody {
    flex: 1 1 auto;
    min-height: 0;
    overflow: auto;
    padding: 12px 0;
  }
  .vl {
    display: flex;
    white-space: pre;
    font-size: 13px;
    line-height: 1.55;
  }
  .vl .n {
    flex: 0 0 52px;
    padding-right: 14px;
    text-align: right;
    color: var(--dim);
    user-select: none;
  }
  .vl .t {
    color: var(--fg);
  }
  .vl .t.dim {
    color: var(--dim);
  }
  textarea {
    display: block;
    width: 100%;
    min-height: var(--t-lh);
    max-height: calc(var(--t-lh) * 12);
    field-sizing: content;
    resize: none;
    overflow-y: auto;
    background: transparent;
    color: var(--strong);
    caret-color: var(--strong);
    border: none;
    outline: none;
    padding: 0;
    margin: 0;
    font: inherit;
    line-height: var(--t-lh);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  textarea::placeholder {
    color: var(--t-dim);
    opacity: 1;
  }
  textarea:disabled {
    color: var(--t-dim);
  }
  .picker {
    padding: 0 1ch 0 2ch;
  }
  .picker .opt {
    white-space: pre;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .picker .opt.sel > span:first-child {
    color: var(--t-lavender);
  }
</style>
