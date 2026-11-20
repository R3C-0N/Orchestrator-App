// Pièces jointes de la saisie (maquette « Orchestrator », troisième version,
// demande de l'utilisateur, 2026-11-20). Un long texte collé, un fichier collé
// ou un fichier déposé devient une carte au-dessus de la saisie et une
// pastille dans le texte. La pastille est un marqueur `[<glyphe> <libellé>]`
// (espace insécable) écrit dans la zone de texte (l'historique, la palette et les raccourcis
// restent ceux d'une zone de texte) et dessiné en pastille par-dessous.
// À l'envoi, chaque marqueur est remplacé par le contenu de sa pièce : le
// texte collé tel quel, le contenu d'un fichier collé dans un bloc de code,
// le chemin d'un fichier déposé (Claude le lit lui-même). Une image collée
// n'a pas de chemin : elle part en jeton `⟦orchestrator:data:image/…⟧`, que le
// cœur écrit dans un dossier temporaire et remplace par le chemin du fichier
// (`src-tauri/src/api/pasted.rs`).

export type AttachmentKind = "text" | "file" | "image";

export interface Attachment {
  id: number;
  kind: AttachmentKind;
  /** Glyphe de la carte et de la pastille. */
  glyph: string;
  /** Nom complet (carte, visionneuse). */
  name: string;
  /** Libellé court de la pastille, unique dans la saisie. */
  label: string;
  /** Ligne grise de la carte (« texte collé · 14 lignes »). */
  meta: string;
  /** Contenu texte (texte collé, fichier texte collé). */
  content: string | null;
  /** Chemin sur le disque (fichier déposé). */
  path: string | null;
  /** Image collée : URL `data:image/…;base64,…`, écrite sur le disque par le cœur. */
  data?: string | null;
}

/** Seuils au-delà desquels un texte collé devient une pièce jointe. */
export const LONG_LINES = 10;
export const LONG_CHARS = 1000;

export const GLYPH_TEXT = "¶";
export const GLYPH_CODE = "{}";
export const GLYPH_IMAGE = "▣";
export const GLYPH_FILE = "▤";

const IMAGE_EXT = /\.(png|jpe?g|gif|webp|bmp|svg|ico|tiff?)$/i;

export function lineCount(text: string): number {
  if (text.length === 0) return 0;
  return text.replace(/\r?\n$/, "").split(/\r?\n/).length;
}

/** Texte collé assez long pour devenir une pièce jointe. */
export function isLongPaste(text: string): boolean {
  return text.length >= LONG_CHARS || lineCount(text) >= LONG_LINES;
}

export function marker(a: Pick<Attachment, "glyph" | "label">): string {
  // Espace insécable : le glyphe ne passe jamais seul en fin de ligne.
  return `[${a.glyph}\u00a0${a.label}]`;
}

export function baseName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

function plural(n: number, word: string): string {
  return `${n} ${word}${n > 1 ? "s" : ""}`;
}

/** Libellé unique : `nom`, puis `nom (2)`, `nom (3)`… */
export function uniqueLabel(wanted: string, taken: Attachment[]): string {
  const used = new Set(taken.map((a) => a.label));
  if (!used.has(wanted)) return wanted;
  for (let i = 2; ; i++) {
    const l = `${wanted} (${i})`;
    if (!used.has(l)) return l;
  }
}

function nextId(taken: Attachment[]): number {
  return taken.reduce((m, a) => Math.max(m, a.id), 0) + 1;
}

export function textAttachment(text: string, taken: Attachment[]): Attachment {
  const n = taken.filter((a) => a.kind === "text").length + 1;
  const label = uniqueLabel(`texte-collé-${n}`, taken);
  return {
    id: nextId(taken),
    kind: "text",
    glyph: GLYPH_TEXT,
    name: `Texte collé · ${label}`,
    label,
    meta: `texte collé · ${plural(lineCount(text), "ligne")}`,
    content: text,
    path: null,
  };
}

/** Fichier texte collé ou déposé sans chemin (contenu lu par le navigateur). */
export function fileContentAttachment(name: string, content: string, taken: Attachment[]): Attachment {
  return {
    id: nextId(taken),
    kind: "file",
    glyph: GLYPH_CODE,
    name,
    label: uniqueLabel(name, taken),
    meta: `fichier · ${plural(lineCount(content), "ligne")}`,
    content,
    path: null,
  };
}

/** Fichier déposé, connu par son chemin. */
export function pathAttachment(path: string, taken: Attachment[]): Attachment {
  const name = baseName(path);
  const image = IMAGE_EXT.test(name);
  return {
    id: nextId(taken),
    kind: image ? "image" : "file",
    glyph: image ? GLYPH_IMAGE : GLYPH_FILE,
    name,
    label: uniqueLabel(name, taken),
    meta: image ? "image · déposée" : "fichier · déposé",
    content: null,
    path,
  };
}

/** Images collées acceptées par le cœur (`pasted.rs`). */
export const PASTE_IMAGE_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp"];
export const MAX_IMAGE_BYTES = 20 * 1024 * 1024;

/** Jeton d'une image collée dans le message envoyé (voir `pasted.rs`). */
export function imageToken(dataUrl: string): string {
  return `⟦orchestrator:${dataUrl}⟧`;
}

/** Image collée depuis le presse-papiers (sans chemin), `dataUrl` en base64. */
export function pastedImageAttachment(name: string, dataUrl: string, bytes: number, taken: Attachment[]): Attachment {
  const n = taken.filter((a) => a.kind === "image" && a.data).length + 1;
  const ext = /^data:image\/([a-z]+)/i.exec(dataUrl)?.[1]?.toLowerCase().replace("jpeg", "jpg") ?? "png";
  // Le navigateur nomme « image.png » toute capture collée : nom numéroté.
  const wanted = !name || /^image\.[a-z]+$/i.test(name) ? `image-collée-${n}.${ext}` : name;
  return {
    id: nextId(taken),
    kind: "image",
    glyph: GLYPH_IMAGE,
    name: wanted,
    label: uniqueLabel(wanted, taken),
    meta: `image · collée · ${Math.max(1, Math.round(bytes / 1024))} Ko`,
    content: null,
    path: null,
    data: dataUrl,
  };
}

/** Bloc de code qui contient `content` sans être fermé par lui. */
function fenced(info: string, content: string): string {
  let fence = "```";
  while (content.includes(fence)) fence += "`";
  const body = content.replace(/\r?\n$/, "");
  return `${fence}${info}\n${body}\n${fence}`;
}

/** Ce qui remplace le marqueur de `a` dans le message envoyé. */
export function expansion(a: Attachment): string {
  if (a.path !== null) return a.path;
  if (a.data) return imageToken(a.data);
  const content = a.content ?? "";
  if (a.kind === "text") return content;
  return `${a.name} :\n${fenced("", content)}`;
}

/** Message envoyé : chaque marqueur présent remplacé par sa pièce. */
export function expand(draft: string, attachments: Attachment[]): string {
  let out = draft;
  for (const a of attachments) {
    const m = marker(a);
    let text = expansion(a);
    // Un contenu sur plusieurs lignes commence et finit sur sa propre ligne.
    if (text.includes("\n")) text = `\n${text}\n`;
    out = out.split(m).join(text);
  }
  return out.replace(/^\n+/, "").replace(/\n{3,}/g, "\n\n");
}

/** Pièces dont le marqueur est encore dans la saisie (texte effacé, envoyé). */
export function present(draft: string, attachments: Attachment[]): Attachment[] {
  return attachments.filter((a) => draft.includes(marker(a)));
}

/** Morceaux de la saisie, pour dessiner les pastilles sous la zone de texte. */
export function segments(
  draft: string,
  attachments: Attachment[],
): ({ text: string; att: null } | { text: string; att: Attachment })[] {
  const out: ({ text: string; att: null } | { text: string; att: Attachment })[] = [];
  let rest = draft;
  while (rest.length > 0) {
    let best: { at: number; a: Attachment } | null = null;
    for (const a of attachments) {
      const at = rest.indexOf(marker(a));
      if (at >= 0 && (!best || at < best.at)) best = { at, a };
    }
    if (!best) break;
    if (best.at > 0) out.push({ text: rest.slice(0, best.at), att: null });
    const m = marker(best.a);
    out.push({ text: m, att: best.a });
    rest = rest.slice(best.at + m.length);
  }
  if (rest.length > 0) out.push({ text: rest, att: null });
  return out;
}

/** Premières lignes d'une carte. */
export function preview(a: Attachment): string {
  if (a.content !== null) return a.content.split(/\r?\n/).slice(0, 6).join("\n");
  return a.path ?? (a.data ? "image collée" : "");
}
