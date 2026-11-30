// Contrat du graphe des fichiers vus par les agents (J20, décision 29).
// Partagé entre le flux de données (src/lib/graph/*) et le rendu 3D
// (src/lib/graph3d/*). Règle : on peut AJOUTER des champs optionnels
// (documentés ici), jamais en retirer ni en renommer.

/** Un agent : le principal (`id` = "main") ou un sous-agent (`id` = id du tool_use Agent/Task). */
export type AgentRef = { id: string; label: string; color: string };

/**
 * Un nœud : un fichier (`kind: "file"`) ou une recherche Grep/Glob (`kind: "search"`).
 * - `id` : stable (chemin normalisé en minuscules, préfixé `f:` ou `s:`).
 * - `path` : chemin relatif au cwd de la session (séparateur `/`), ou absolu s'il est hors du cwd ;
 *   pour une recherche, le motif.
 * - `label` : nom de fichier (ou motif abrégé).
 * - `group` : dossier parent relatif (`""` à la racine) ; pour une recherche, `"search"`.
 */
export type GraphNode = { id: string; path: string; label: string; group: string; kind: "file" | "search" };

/** Lien orienté : import (fichier → fichier importé), search (recherche → fichier trouvé), sequence (lu avant → lu après). */
export type GraphLink = { source: string; target: string; kind: "import" | "search" | "sequence" };

/** Une visite d'un nœud par un agent ; `t` en millisecondes epoch. */
export type GraphVisit = { agent: string; node: string; action: "read" | "edit" | "write" | "search"; t: number };

export type GraphEvent =
  | { type: "agent"; agent: AgentRef }
  | { type: "agent_end"; agent: string }
  | { type: "node"; node: GraphNode }
  | { type: "link"; link: GraphLink }
  | { type: "visit"; visit: GraphVisit };

export interface GraphFeed {
  snapshot(): { agents: AgentRef[]; nodes: GraphNode[]; links: GraphLink[] };
  subscribe(fn: (ev: GraphEvent) => void): () => void;
}
