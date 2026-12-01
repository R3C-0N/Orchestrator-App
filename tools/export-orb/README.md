# Export autonome de l'orbe

`npm run export:orb` produit `dist-export/orbe-autonome.html` : la démo de
l'orbe des fichiers (`graph-demo.html`) en **un seul fichier HTML**, qui
s'ouvre par double-clic (`file://`), sans serveur, sans Internet, sans l'app.

## Ce que fait le script

`export.mjs` lance `vite build` (configuration en ligne, `vite.config.ts`
n'est pas lu) sur `src/graph-demo.svelte.ts` en un script classique IIFE,
dans un dossier temporaire, puis l'insère avec le CSS dans une copie de
`graph-demo.html` (titre « Orbe des fichiers — démo autonome »). Il échoue
si un fichier de build ne peut pas être intégré ou si une ressource externe
reste dans le HTML. Aucune dépendance en plus de celles du dépôt.

## Contenu du fichier

- three.js (avec OrbitControls et le post-traitement bloom), Svelte ;
- le moteur `src/lib/graph3d/` et le faux flux `fakeFeed.ts` : de faux agents
  parcourent une arborescence simulée, lisent, cherchent, modifient et créent
  des fichiers ;
- la grande vue, la petite orbe (64 px), la légende des agents, les
  statistiques, et les réglages : vitesse, nombre d'agents, halo, pause,
  réinitialiser. Glisser pour tourner, molette pour zoomer, clic sur un nœud
  pour afficher son chemin.

Aucune donnée réelle : les noms d'agents et de fichiers sont générés.

## Paramètres d'URL

À ajouter après le nom du fichier, par exemple
`orbe-autonome.html?agents=6&speed=2&bloom=1`.

| Paramètre  | Défaut | Rôle                                                   |
|------------|--------|--------------------------------------------------------|
| `agents`   | 4      | nombre de faux agents (1 à 6 avec le curseur)          |
| `speed`    | 1      | vitesse du flux                                        |
| `bloom`    | 1.6    | intensité du halo (0 à 4)                              |
| `nodes`    | 40     | fichiers connus au départ                              |
| `universe` | 0      | taille minimale de l'arborescence (au moins `nodes`+60)|
| `seed`     | 7      | graine du tirage (même graine, même scénario)          |
| `warm`     | 0      | millisecondes de flux simulées avant l'affichage       |
| `bare=1`   | —      | sans panneau ni statistiques (captures)                |
