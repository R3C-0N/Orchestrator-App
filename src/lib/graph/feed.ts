// Contrat du graphe des fichiers vus par les agents (J20, décision 29).
// Partagé entre le flux de données (src/lib/graph/*) et le rendu 3D
// (src/lib/graph3d/*). Règle : on peut AJOUTER des champs optionnels
// (documentés ici), jamais en retirer ni en renommer.

/**
 * Un agent : le principal (`id` = "main") ou un sous-agent (`id` = id du tool_use Agent/Task).
 * `color` : pour un sous-agent, **la couleur de sa pastille dans la colonne des agents**
 * (`agentColor()` de `render/colors.ts`) ; quand la colonne le montre en gris neutre
 * (`AGENT_NEUTRAL`, agent sans couleur), une teinte d'une palette stable par `id`, pour que
 * l'orbe distingue les agents. Agent principal : orange Claude (`#D77757`).
 */
export type AgentRef = { id: string; label: string; color: string };

/**
 * Un nœud : un fichier (`kind: "file"`) ou une recherche Grep/Glob (`kind: "search"`).
 * - `id` : stable. Fichier : `f:` + chemin absolu normalisé (relatif si le cwd était inconnu
 *   à sa création ; il garde alors cet id), **en minuscules seulement sous Windows** (casse
 *   gardée sous posix). Recherche : `s:<outil>:<motif>@<portée>`, motif et portée tronqués à
 *   200 caractères + empreinte quand ils sont plus longs. Dossier regroupé : `g:<dossier>` ;
 *   au-delà des bornes : `g:*` (fichiers) et `s:*` (recherches).
 * - `path` : chemin relatif au cwd de la session (séparateur `/`), ou absolu s'il est hors du cwd ;
 *   pour une recherche, le motif (tronqué à 200 caractères).
 * - `label` : nom de fichier (ou motif abrégé).
 * - `group` : dossier parent relatif (`""` à la racine) ; pour une recherche, `"search"`.
 *
 * Champs optionnels (ajoutés par le flux, ignorables) :
 * - `abs` : chemin absolu normalisé (`c:/…`), quand il est connu ;
 * - `scope` : dossier ou cibles d'une recherche (`path` de Grep/Glob, fichiers de `rg`) ;
 * - `aggregate` : nœud qui en regroupe d'autres au-delà des bornes (fichiers d'un dossier
 *   au-delà de 5 000 nœuds de fichiers, recherches au-delà de 1 000) ; ses visites sont
 *   celles de ses membres. Aucun lien `import` ne vise un nœud regroupé.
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
 *   pas vécue en direct : le rendu peut ne pas la faire briller ;
 * - `probable` : visite déduite d'une commande Bash/PowerShell (`cat`, `rg`…) : la
 *   commande a pu ne pas tourner (`false && cat a`) ; le rendu peut l'atténuer.
 */
export type GraphVisit = {
  agent: string;
  node: string;
  action: "read" | "edit" | "write" | "search";
  t: number;
  tool?: string;
  replay?: boolean;
  probable?: boolean;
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
  /**
   * Optionnel (J20 étape B) : visites déjà passées, gardées par le flux
   * (`graph/record.ts`). Une vue branchée après coup les applique comme
   * état de fond (chaleur, traces de modification), sans éclat ni trajet.
   */
  visits?(): readonly GraphVisit[];
}
