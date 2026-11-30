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
 *
 * Champs optionnels (ajoutés par le flux, ignorables) :
 * - `abs` : chemin absolu normalisé (`c:/…`), quand il est connu ;
 * - `scope` : dossier ou cibles d'une recherche (`path` de Grep/Glob, fichiers de `rg`) ;
 * - `aggregate` : nœud « dossier » qui regroupe les fichiers au-delà de la borne
 *   de nœuds (5 000 par défaut) ; ses visites sont celles de ses fichiers.
 */
export type GraphNode = {
  id: string;
  path: string;
  label: string;
  group: string;
  kind: "file" | "search";
  abs?: string;
  scope?: string;
  aggregate?: boolean;
};

/** Lien orienté : import (fichier → fichier importé), search (recherche → fichier trouvé), sequence (lu avant → lu après). */
export type GraphLink = { source: string; target: string; kind: "import" | "search" | "sequence" };

/**
 * Une visite d'un nœud par un agent ; `t` en millisecondes epoch (heure de
 * l'appel d'outil, horloge des `CoreEvent` ; heure du transcript pour un
 * historique rejoué).
 *
 * Champs optionnels :
 * - `tool` : outil ou commande à l'origine (`Read`, `Grep`, `cat`, `rg`, `git show`…) ;
 * - `replay` : visite reconstruite depuis l'historique (reprise, rattachement),
 *   pas vécue en direct : le rendu peut ne pas la faire briller.
 */
export type GraphVisit = {
  agent: string;
  node: string;
  action: "read" | "edit" | "write" | "search";
  t: number;
  tool?: string;
  replay?: boolean;
};

/**
 * Événements du flux, dans l'ordre : un nœud et un agent sont toujours émis
 * avant les liens et visites qui les citent. `agent` peut être réémis pour le
 * même `id` (mise à jour du libellé ou de la couleur, à remplacer) ; `node`
 * et `link` ne le sont jamais (dédoublonnés) ; `agent_end` une fois par
 * sous-agent (l'agent principal n'en reçoit que dans la vue agrégée, quand
 * sa session en est retirée).
 */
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
