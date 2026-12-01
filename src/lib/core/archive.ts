// J21 (décision 30) : commandes de l'archivage des fils des anciens
// sous-agents (`src-tauri/src/api/archive.rs`). Fichier séparé de
// `client.ts` : mêmes conventions (types générés par ts-rs, `invoke`).

import { invoke } from "@tauri-apps/api/core";
import type { ArchiveReport } from "./bindings/ArchiveReport";
import type { ClearReport } from "./bindings/ClearReport";
import type { ProjectFootprint } from "./bindings/ProjectFootprint";
import type { RestoreReport } from "./bindings/RestoreReport";
import type { SessionFootprint } from "./bindings/SessionFootprint";

export type { ArchiveReport, ClearReport, ProjectFootprint, RestoreReport, SessionFootprint };

/** Tailles des sessions du projet `cwd` ; `openSessions` : `session_id` des onglets ouverts. */
export const sessionFootprint = (cwd: string, openSessions: string[]) =>
  invoke<ProjectFootprint>("session_footprint", { cwd, openSessions });

/** Archive les fils des agents terminés depuis plus de 7 jours (refus si la session est ouverte ou active). */
export const archiveSubagents = (cwd: string, sessionId: string, openSessions: string[]) =>
  invoke<ArchiveReport>("archive_subagents", { cwd, sessionId, openSessions });

/** Remet en place les fichiers archivés de la session (refus si un fichier de même nom existe). */
export const restoreArchive = (cwd: string, sessionId: string) => invoke<RestoreReport>("restore_archive", { cwd, sessionId });

/** Supprime les archives du projet `cwd`, ou de tous les projets (`null`). */
export const clearArchives = (cwd: string | null) => invoke<ClearReport>("clear_archives", { cwd });

/** `toolUseId` des agents de la session dont le fil manque (« fil archivé »). */
export const archivedThreads = (cwd: string, sessionId: string) => invoke<string[]>("archived_threads", { cwd, sessionId });
