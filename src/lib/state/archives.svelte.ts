// J21 (décision 30) : état de l'archivage dans le sélecteur de sessions.
// Tailles chargées après la liste (`session_footprint`) ; une erreur (cœur
// sans la commande, mode simulé sans IPC) masque simplement les tailles.

import { describeError } from "../core/client";
import {
  archiveSubagents,
  clearArchives,
  restoreArchive,
  sessionFootprint,
  type ProjectFootprint,
  type SessionFootprint,
} from "../core/archive";
import { megabytes } from "./archives";

/** `toolUseId` des fils archivés, par session : invalidé à l'archivage et à la restauration. */
const archivedCache = new Map<string, Promise<string[]>>();
export function archivedThreadsCached(sessionId: string, load: () => Promise<string[]>): Promise<string[]> {
  let p = archivedCache.get(sessionId);
  if (!p) {
    p = load().catch(() => []);
    archivedCache.set(sessionId, p);
  }
  return p;
}

export class Archives {
  data: ProjectFootprint | null = $state(null);
  /** Opération en cours (`archive`, `restore`, `clear`). */
  busy: string | null = $state(null);
  /** Dernier bilan ou dernière erreur. */
  message: { text: string; error: boolean } | null = $state(null);
  byId = $derived(new Map((this.data?.sessions ?? []).map((s) => [s.session_id, s])));

  constructor(
    readonly cwd: string,
    readonly openSessions: () => string[] = () => [],
  ) {}

  get(id: string): SessionFootprint | undefined {
    return this.byId.get(id);
  }

  async refresh() {
    try {
      this.data = await sessionFootprint(this.cwd, this.openSessions());
    } catch {
      this.data = null;
    }
  }

  private async run(kind: string, f: () => Promise<string>, sessionId?: string) {
    if (this.busy) return;
    this.busy = kind;
    this.message = null;
    try {
      this.message = { text: await f(), error: false };
    } catch (e) {
      const ce = e as { message?: unknown };
      this.message = { text: typeof ce?.message === "string" ? ce.message : describeError(e), error: true };
    } finally {
      if (sessionId) archivedCache.delete(sessionId);
      else archivedCache.clear();
      this.busy = null;
      await this.refresh();
    }
  }

  archive(id: string) {
    return this.run(
      "archive",
      async () => {
        const r = await archiveSubagents(this.cwd, id, this.openSessions());
        return `${r.agents} fil${r.agents > 1 ? "s" : ""} d'agent archivé${r.agents > 1 ? "s" : ""}${r.tool_results ? ` et ${r.tool_results} résultat${r.tool_results > 1 ? "s" : ""} d'outil` : ""} : ${megabytes(r.bytes)} → zip de ${megabytes(r.zip_bytes)}.`;
      },
      id,
    );
  }

  restore(id: string) {
    return this.run(
      "restore",
      async () => {
        const r = await restoreArchive(this.cwd, id);
        return `${r.files} fichier${r.files > 1 ? "s" : ""} restauré${r.files > 1 ? "s" : ""} (${megabytes(r.bytes)}).`;
      },
      id,
    );
  }

  clear(all: boolean) {
    return this.run("clear", async () => {
      const r = await clearArchives(all ? null : this.cwd);
      return `${r.archives} archive${r.archives > 1 ? "s" : ""} supprimée${r.archives > 1 ? "s" : ""} (${megabytes(r.bytes)}).`;
    });
  }
}
