# Recette du prototype 1 (jalon J12)

Date : 2026-11-16. Build `release` de `main` à `d236af4` (`npm run tauri build`), Windows 11, poste de développement (machine de référence du plan, section 1.11). `claude` 2.1.325, modèle haiku pour tous les essais réels.

**Remesure après correctifs** (même jour, build `release` de `main` à `4c41fd9`, mêmes scripts). Entre les deux builds (`d236af4` puis `4c41fd9`), six fichiers source changent, en deux commits :
- `64c3943` : bascule Ctrl+O, Home, question masquée, palette (`Conversation.svelte`, `App.svelte`, `Prompt.svelte`, `render/group.ts`) ;
- `4c41fd9` : regroupeur du cœur (`src-tauri/src/state/batcher.rs` : bord avant défini par l'écart entre événements, écho immédiat du message tapé) **et** regroupement du mode simulé (`MockCore.#emit` dans `src/lib/core/mock.ts`, réécrit dans le même commit avec la même règle).

Le défilement sans `scrollToIndex` de `82e444c` était déjà dans le build d'avant (`d236af4`).

Les lignes « Latence d'un token », « Ajout d'un message », « Scroll », « Saut », « Streaming pendant le scroll », « Mémoire après `t15` » et « Installeur » du tableau donnent les nouvelles mesures. L'ancienne valeur est rappelée entre crochets. Pour lire les écarts :
- **Vrai cœur ou mode simulé.** Le mode simulé (`?mock=…`, `perf.mjs mock`, `e2e/`) ne passe pas par `batcher.rs` : ses événements sont regroupés par `MockCore.#emit`. Le gain mesuré en simulé (latence, ajout d'un message) vient donc aussi de la réécriture de `MockCore.#emit`. Seules les mesures par le vrai cœur (`perf.mjs t15` et `perf.mjs latency`) valident `batcher.rs`.
- **Scroll et sauts.** Les builds comparés cumulent plusieurs changements (ci-dessus) : un écart ne peut être attribué à aucun d'eux en particulier. Les échantillons sont de 1 à 3 passes par mesure, et les écarts (quelques ms sur l'image la plus longue, même cadence de 60 i/s, 0 % d'images lentes avant comme après) restent dans le bruit. Ces lignes montrent que les seuils tiennent toujours, pas une amélioration.

Toutes les mesures de ce rapport sont prises **dans l'app compilée** (`src-tauri/target/release/orchestrator.exe`, donc dans WebView2), pilotée par son port de débogage : la variable `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333` est posée au lancement, puis Playwright s'y connecte (`chromium.connectOverCDP`). Aucune touche n'est envoyée au bureau : les frappes et la molette sont des événements CDP injectés dans la webview. Les scripts sont dans `tools/recette/` ; leurs sorties (JSON, journaux, captures) dans `.claude-work/j12/`, non versionné.

| Script | Rôle |
| - | - |
| `tools/recette/lib.mjs` | lancement de l'app avec CDP, arbre de processus, mémoire (ensemble de travail privé), fenêtres visibles |
| `tools/recette/startup.mjs` | 5 démarrages : fenêtre peinte, `initialize`, mémoire au repos, fenêtres console, processus restants après fermeture normale, forcée et rechargement |
| `tools/recette/perf.mjs mock` | mesures de `e2e/scroll.spec.ts` sur `?mock=long` (3 000 lignes), dans la webview de l'app compilée |
| `tools/recette/perf.mjs t15` | `t15` rejouée **par le vrai cœur Rust** (faux `claude.exe` : `replay-claude.cmd`, trouvé par `ORCH_CLAUDE_PATH`) : mémoire, scroll, sauts, streaming pendant le scroll, ajout d'un message |
| `tools/recette/perf.mjs latency` | tours en streaming à 100 `text_delta`/s par le vrai cœur ; latence lue dans le pied de l'app (`t` de Rust jusqu'à la peinture) |
| `tools/recette/replay-claude.mjs` | le faux `claude.exe` : réponse à `initialize` de `t11`, puis les 10 505 lignes de `t15`, puis des tours en streaming cadencés |
| `tools/recette/e2e-live.mjs` | essais réels de bout en bout (section 3) |
| `tools/recette/installed.mjs` | démarrage de l'app installée par le NSIS |

## 1. Tableau de recette (section 1.11 du plan)

| Critère | Seuil | Mesure (app compilée) | Méthode | Conforme |
| - | - | - | - | - |
| Scroll | ≥ 58 i/s, < 1 % d'images > 33 ms, 10 s glisser + 10 s molette | `t15` par le vrai cœur : glisser 60 i/s, 0 %, image max 18,7 ms (66,9 écrans) ; molette 60 i/s, 0 %, max 19,4 ms. Simulé 3 000 lignes : glisser 60 i/s, 0 %, max 18,1 ms ; molette 60 i/s, 0 %, max 23,2 ms ; vue détaillée (Ctrl+O) : 60 i/s, 0 %, max 17,6 et 18,1 ms [avant : max 18,7 à 25,6 ms, mêmes cadences]. Écarts dans le bruit (1 à 3 passes, builds qui cumulent plusieurs changements) | intervalle entre deux `requestAnimationFrame` (`perf.mjs`) | oui |
| Saut en haut / en bas | < 100 ms | `t15` : max 15,7 ms sur 20 sauts ; simulé : max 19,7 ms [avant : 17 ms ; 29 et 19,5 ms]. Écarts dans le bruit (1 à 3 passes, builds qui cumulent plusieurs changements) | `scrollTop` puis ligne visible, mesuré après la peinture | oui |
| Streaming pendant le scroll | aucune image > 50 ms à 100 `text_delta`/s | `t15` + tour réel à 100 deltas/s : 0 image > 50 ms (max 18,3 ms) ; simulé : 0 (max 17,9 ms) [avant : 19,3 et 19,1 ms] | 5 s glisser + 5 s molette pendant le flux | oui |
| Latence d'un token | p50 < 25 ms, p95 < 50 ms | vrai cœur, 100 deltas/s, 2 tours de 10 s par passe : **p50 20, 20 et 19-20 ms**, p95 37 à 38 ms. 4 passes lancées, 3 retenues : la première a été écartée, car l'app s'est fermée 1,3 s après le lancement, avant le premier tour (journal de l'app : `initialize` seul, 0 `text_delta` dans son flux brut ; cause non consignée). Des 3 passes retenues, seule la dernière est conservée dans `perf-latency.json` (pieds « p50 19 ms · p95 37 ms » puis « p50 20 ms · p95 37 ms ») ; les sorties des deux autres ne sont pas conservées (le fichier est réécrit à chaque passe). Simulé (regroupé par `MockCore.#emit`, pas par `batcher.rs`) : p50 15,7 ms, p95 34,4 ms (501 échantillons) [avant : p50 27 et 28 ms, p95 43 ms ; simulé p50 25,1 et 26,3 ms]. Changement : bord avant du regroupeur défini par l'écart entre événements, dans `batcher.rs` et dans `MockCore.#emit`. À 100 deltas/s, chaque delta part à son arrivée (attente moyenne 7,8 ms → 0, test `steady_100_per_second`) | `t` de chaque delta comparé à `performance.timeOrigin + now()` après la peinture (pied de l'app ; `__orch.latencies` en simulé) | oui |
| Ajout d'un message utilisateur | < 50 ms après Entrée | `t15` par le vrai cœur : 16,2 / 7,3 / 23,6 ms ; simulé (`perf.mjs mock`) : 19,1 / 16 / 20,7 / 23,4 / 16,4 ms ; simulé en plein streaming, 4 séries de 5 envois tracées (CDP `Tracing`) : de 15,5 à 28,6 ms [avant : jusqu'à 110 ms en simulé, mesuré par `perf.mjs mock`, pas par une trace]. Changement : l'écho du message tapé n'attend plus la fenêtre de 16 ms, dans `batcher.rs` et dans `MockCore.#emit` (cause en section 5). Les mesures simulées d'après valident `MockCore.#emit`, pas `batcher.rs` | `keydown` Entrée jusqu'à la ligne peinte (observateur de mutations, puis image suivante) ; après correctif en plein streaming : traces CDP `Tracing` | corrigé ; pic de 110 ms jamais reproduit ; mesures après avec une autre méthode (traces CDP) |
| Démarrage : fenêtre peinte | < 1,5 s | 971, 1 085, 1 199, 1 115, **1 510** ms (5 démarrages ; médiane 1 115 ms) | lancement du processus jusqu'au `first-contentful-paint` de la webview | oui en médiane, 1 démarrage sur 5 à 1 510 ms |
| Démarrage : palette remplie (`initialize`) | < 5 s hors démarrage à froid de `claude.exe` | part de l'app (lancement jusqu'à « claude.exe lancé » du journal) : 1,06 à 1,60 s ; part de `claude.exe` (lancé jusqu'à la réponse) : 3,2 à 4,0 s ; total : 4,4 à 5,1 s | journal de l'app (`ORCH_LOG_DIR`) et saisie qui quitte « session non démarrée » | oui (hors `claude.exe`) ; total au-dessus de 5 s dans 2 démarrages sur 5 |
| Mémoire au repos | app + WebView2 < 250 Mo | 99,2 à 104,4 Mo (5 démarrages, 10 s après `initialize`, 7 processus : `orchestrator.exe` et 6 `msedgewebview2.exe`) | ensemble de travail privé (`Win32_PerfFormattedData_PerfProc_Process.WorkingSetPrivate`), hors `claude.exe` | oui |
| Mémoire après `t15` | < 450 Mo | `t15` par le vrai cœur : 214,2 Mo après le chargement, 176,2 Mo à la fin ; simulé 3 000 lignes : 189,2 Mo après le chargement, 299,2 Mo à la fin [avant : 213,1 et 179,3 Mo ; 177-185 et 304-305 Mo] | même compteur | oui |
| Croissance sur 4 h | < 15 % | non mesurée | | non mesuré |
| Lecteur Rust | ≥ 50 000 lignes/s ; 0 panique | 203 362 lignes/s (`throughput_on_t15`, `cargo test --release`, 5 passes sur `t15`) ; `replay --check` : 17 fixtures à jour, 0 inconnu, 0 ligne illisible | `cargo test` + chronomètre | oui |
| Interruption | `Idle` < 2 s après Échap | 66 ms (vrai `claude.exe`, haiku, en plein streaming) | statut du pied, de l'Échap (CDP) jusqu'à `Idle` | oui |
| Fidélité | 100 % des listes de `docs/reference-tui/` validées par l'utilisateur | non fait : revue de l'utilisateur | revue manuelle | en attente |
| Installeur | MSI < 15 Mo | MSI 3 235 840 octets (3,09 Mio) ; NSIS 2 380 285 octets (2,27 Mio) ; `orchestrator.exe` 7 917 568 octets [avant : NSIS 2 380 819, exe 7 917 056] | taille des fichiers | oui |
| Pas de fenêtre console | aucune | 0 fenêtre console visible sur 5 démarrages ; seules fenêtres visibles de l'arbre : `Tauri Window` et `Tao Thread Event Target` | énumération des fenêtres visibles de l'arbre de processus (`EnumWindows`) | oui |
| Aucun `claude.exe` restant | fermeture normale, forcée, rechargement | normale : tout l'arbre disparaît en 1,0 à 1,3 s ; forcée (`taskkill /F` sur `orchestrator.exe` seul) : 0,5 s (Job Object) ; rechargement : l'ancien `claude.exe` s'arrête 0,43 s après le lancement du nouveau, puis fermeture en 1,8 s ; aucun processus restant après tous les essais | arbre de processus avant fermeture, puis présence de chaque pid | oui |

### Installeur

- `npm run tauri build` (Cargo `-j 2`) : 3 min 36 s, code 0.
- **MSI** : un seul fichier, `orchestrator.exe` (7 917 056 octets). Vérifié par une extraction administrative (`msiexec /a`, sans installation) : `PFiles\Orchestrator\orchestrator.exe`, rien d'autre.
- **NSIS** : `orchestrator.exe` seul, plus les greffons NSIS de l'installeur lui-même (`$PLUGINSDIR`, non installés). Ni `fake_claude`, ni `probe`, ni `replay`.
- Pas de devtools : la dépendance `tauri` est compilée sans fonctionnalité (`features = []`, `src-tauri/Cargo.toml`).
- **Installation et démarrage**, comme le demande le plan : NSIS installé en silencieux dans un dossier de test (`/S /D=.claude-work\j12\nsis-install`, code 0, 0,9 s), puis l'app installée a démarré et affiché le sélecteur des projets (52 projets). Désinstallation silencieuse : code 0, dossier vide, clé de désinstallation retirée. Le MSI n'a pas été installé : il s'installe pour toute la machine, ce qui demande une élévation, impossible en l'absence de l'utilisateur.

## 2. Tests `#[ignore]` réels

| Test | Résultat |
| - | - |
| `supervisor_live` (`live_reload_leaves_no_claude_process`) | ok : arbre de 11 processus sous `claude.exe` 2.1.325, aucun restant après rechargement |
| `sessions_live` (`live_resume_shows_history_and_keeps_context`) | ok : 2 sessions listées en 3,1 ms, historique de 34 lignes relu, réponse après reprise « MANDARINE-42 » |
| `question_live` (`live_multi_select_and_skip_reasons`) | ok : réponse multiple « Rouge,Bleu » reçue par Claude ; `replied_in_chat` et `dismissed` donnent tous deux « The user did not answer the questions. » |
| `live_reader` (`live_turn_through_reader_and_writer`) | ok : réponse reçue, arrêt propre (code 0, non tué), 17 événements |
| `process_lifecycle` (`live_pipe_end_to_end`, `live_killing_host_kills_claude`) | ok (2 tests) : réponse à `initialize` en 2 749 ms, tour complet, arrêt code 0 ; l'hôte tué brutalement emporte `claude.exe` et ses 4 enfants |

Ces tests tournent dans leurs propres dossiers de travail (`.claude-work/j2-sandbox`, `j0-sandbox`, `j6-sandbox`, `j11-sandbox`, `finitions-sandbox`), codés dans les tests.

Résultat : 6 tests réels lancés, 6 réussis (`.claude-work/j12/live-tests.log`, `live-tests-2.log`). Les tests ignorés de `sessions_list` et `sessions_transcripts` ne lancent pas `claude.exe` (ils lisent `~/.claude/projects`) : ils n'ont pas été lancés.

## 3. Essais réels de bout en bout

App compilée lancée sur `.claude-work/j12/sandbox`, `claude.exe` réel en haiku (`ANTHROPIC_MODEL=haiku`), pilotée par CDP (`tools/recette/e2e-live.mjs`). Captures `e2e-01` à `e2e-12` dans `.claude-work/j12/` (locales : elles montrent des chemins personnels).

| Essai | Résultat | Capture |
| - | - | - |
| Palette `/` | ouverte au-dessus de la saisie avant tout message (données d'`initialize`), filtre « mod » : `/model` en tête, description alignée ; Échap ferme | `e2e-01-palette.png` |
| Message en streaming | statuts `Requesting` puis `Streaming` (premier texte à 1,17 s), réponse complète, fin de tour « Worked for 2s » | `e2e-02-streaming.png` |
| Interruption par Échap | pendant le comptage jusqu'à 300 : `Idle` 66 ms après Échap, ligne « Interrupted · What should Claude do instead? » | `e2e-03-interruption.png` |
| `/model` | sélecteur ouvert (14 modèles annoncés), haiku choisi au clavier, indication « Set model to Haiku 5.5 », sélecteur refermé | `e2e-04-model-picker.png`, `e2e-05-model-choisi.png` |
| AskUserQuestion | carte « ☐ Couleur », options Rouge / Bleu, « Type something. », « Chat about this » ; Entrée choisit Rouge ; Claude répond « Rouge » | `e2e-06-question.png`, `e2e-07-question-repondue.png` |
| 2 sous-agents | `agent-bleu` et `agent-rouge` lancés ensemble ; colonne : « 2 running · 2 agents » avec les couleurs, puis « Done » avec durée et tokens | `e2e-08-agents-en-cours.png`, `e2e-09-agents-fin.png` |
| Reprise avec historique | relance sans argument, sélecteur des projets filtré, sélecteur des sessions, reprise : 11 lignes d'historique (les tours précédents, l'interruption, la question, les agents) ; nouvelle question « Quelle couleur ai-je choisie ? » : réponse « Rouge » (contexte conservé) | `e2e-10-sessions.png`, `e2e-11-reprise-historique.png`, `e2e-12-reprise-reponse.png` |

Après chaque fermeture normale (après la 1re session et après la reprise), tout l'arbre de processus a disparu.

Remarque sur le script : il marque la palette « ok: false » dans `e2e-live.json`, car il comptait les entrées affichées (3, la fenêtre visible du menu) et non les entrées disponibles. La capture montre la palette remplie et filtrée : l'essai est réussi.

## 4. Limites de la recette

- **Session Windows** : l'utilisateur était absent et `LogonUI.exe` tournait, mais `query user` donnait la session active, `document.visibilityState` valait `visible` et les cadences mesurées sont de 60 i/s : le rendu n'a pas paru suspendu. Si l'écran était verrouillé, les cadences et les latences pourraient différer de celles d'une session déverrouillée ; à confirmer devant l'écran.
- **Événements injectés par CDP** : la molette et les touches sont des événements CDP, pas un vrai périphérique ; le glisser est simulé par `scrollTop` à chaque image (comme `e2e/scroll.spec.ts`).
- **Port de débogage** : `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` remplace les arguments que wry passe à WebView2. La webview mesurée peut donc différer un peu de celle d'un lancement normal.
- **`t15` par le vrai cœur** : le faux `claude.exe` est un script Node lancé par un `.cmd` (`cmd.exe` puis `node.exe` sous le Job Object). Les lignes de `t15` arrivent aussi vite que le tuyau les prend, sans les délais réels entre les tours. L'interface compte 2 721 lignes de rendu pour `t15`.
- **Latence par le vrai cœur** : elle couvre la lecture par Rust, les lots de 16 ms, le canal et la peinture, comme le définit le plan, mais pas l'écriture du faux CLI.
- **Démarrage** : les durées partent du lancement du processus par le script (pas d'un double-clic) ; le premier démarrage de la série n'était pas un démarrage à froid de Windows. La part de `claude.exe` (3,2 à 4,0 s) comprend les hooks et les serveurs MCP de la configuration utilisateur chargés dans le bac à sable.
- **Mémoire** : un instantané par étape, pas de suivi sur 4 h ; la croissance sur 4 h n'est pas mesurée.
- **MSI** : vérifié par extraction, pas installé (élévation impossible sans l'utilisateur) ; le NSIS a été installé, démarré et désinstallé.
- **Fidélité** : la liste de contrôle de `docs/reference-tui/README.md` reste à valider par l'utilisateur.
- **Emplacement du tableau** : le plan prévoyait le tableau des mesures dans `docs/reference-tui/README.md` ; il est dans ce rapport.
- **Transcripts** : la session des essais réels a écrit un transcript dans le dossier de projet du bac à sable, sous `~/.claude/projects/` (dossier encodé de `.claude-work/j12/sandbox`, un fichier `.jsonl` de 473 Ko). Il est laissé en place. `sessions_live` écrit aussi dans le dossier de projet de `j11-sandbox`.

## 5. Points restants

1. **Latence d'un token, p50 : corrigé (`4c41fd9`)**. Mesure : 27-28 ms → 19-20 ms par le vrai cœur.
   - Cause confirmée : la règle « part tout de suite si aucun lot depuis 16 ms » était déjà dans le code. Elle ne se déclenche jamais à 100 deltas/s (un toutes les 10 ms), donc chaque delta attendait l'échéance du lot : 7,8 ms en moyenne, 16 ms au plus, mesuré en temps simulé.
   - Correctif : le bord avant est défini par l'écart avec l'événement précédent (≥ 5 ms). Les rafales restent regroupées, avec les mêmes nombres de lots (tests du regroupeur).
2. **Ajout d'un message, pic à 110 ms en simulé : corrigé (`4c41fd9`), sous réserve**. Le pic de 110 ms n'a jamais été reproduit, et les mesures d'après sont prises avec une autre méthode (traces CDP `Tracing`, au lieu de l'observateur de mutations de `perf.mjs mock`). En simulé, elles valident la réécriture de `MockCore.#emit`, pas `batcher.rs`.
   - Constat (trace CDP `Tracing` d'envois en plein streaming) : l'image qui suit l'Entrée ne contient aucun rappel `requestAnimationFrame`, et l'écho n'est appliqué qu'à l'image suivante.
   - Cause : en mode simulé, l'envoi clôt d'abord la réponse en cours (`block_done`, `turn_result`, `Idle`), et l'écho `user_message` rejoint cette rafale. Il attendait alors un `setTimeout` de 16 ms, lui-même retardé quand le fil principal est occupé (en particulier par le rendu final de la réponse close) : une image de retard, parfois plusieurs. Le même mécanisme existe dans le cœur, pour un écho arrivé moins de 16 ms après un lot.
   - Correctif : l'écho d'un message tapé part toujours tout de suite, dans le cœur comme en mode simulé.
   - Reste : une image de virtua qu'on ne peut pas retirer. La nouvelle ligne n'est insérée dans le DOM qu'à l'événement `scroll` du recollage, à l'image suivante (trace : rappels à +4,8 et +21,6 ms ; max 28,6 ms sur 20 envois).
   - Limite : la trace de l'ancien build dans WebView2 n'a pas pu être refaite, car l'exécutable de la recette avait été écrasé par un `cargo test --release` (sans ressources embarquées). La cause est établie sur la trace Chromium de l'ancien code (22 à 39 ms pendant le streaming, image sans rappel). Le pic de 110 ms lui-même n'a pas été reproduit.
3. **Démarrage** : un démarrage sur cinq a peint sa fenêtre en 1 510 ms (seuil 1,5 s) ; la médiane est de 1 115 ms. À surveiller.
4. **`replied_in_chat`** : dans `question_live`, Claude reçoit le même texte que pour `dismissed` (« The user did not answer the questions. »). Le test passe, mais la nuance « répondu dans la conversation » n'atteint pas Claude. À confirmer avec ce que fait le TUI.
5. **Croissance mémoire sur 4 h** : non mesurée. La mémoire monte de 185 à 305 Mo après environ 25 s de streaming simulé, alors que le tas JS reste à 13 Mo : la hausse est côté moteur de rendu. Il faut une session longue réelle pour savoir si elle se stabilise.
6. **Vérification manuelle du plan (1.10, point 7)** : une session réelle d'une heure, un orchestrateur avec 4 agents, et la mort forcée de `claude.exe` depuis le Gestionnaire des tâches restent à faire par l'utilisateur. Les essais ci-dessus couvrent l'interruption, le changement de modèle, la question, la reprise et 2 agents.
7. **Fidélité** : validation par l'utilisateur de la liste de contrôle de `docs/reference-tui/README.md`.
8. **MSI** : installation réelle à faire par l'utilisateur (élévation).
9. **Script de mesure de `e2e/scroll.spec.ts` : corrigé (`e5d2eef`)**. Un `stop()` suivi d'un `start()` dans la même image laissait tourner deux boucles d'enregistrement (environ 1 200 images sur « 20 s » à la molette). Le compteur de génération de `tools/recette/perf.mjs` y est repris.

## J14. Auto-amélioration (2026-11-17)

Builds `release` (`npm run tauri build`) : phases « premier clone », « interface cassée » et « démarrage » sur `e719ffb` (avec les attributs du pied de page, commités ensuite dans `4e111e3`), premier essai du cycle sur `4e111e3`, cycle réussi et retour arrière sur `2d2a96a`. L'exe est copié dans `%LOCALAPPDATA%\orchestrator\` comme l'installeur NSIS par utilisateur (le clone va alors dans `%LOCALAPPDATA%\orchestrator\repo`). Pilotage par CDP comme plus haut, script `tools/recette/j14.mjs <phase>` ; sorties dans `.claude-work/j14/` (non versionné). Le dossier WebView2 de l'exe mesuré est à part (`WEBVIEW2_USER_DATA_FOLDER`) : une autre instance de l'app était ouverte, et WebView2 refuse de partager son dossier avec d'autres arguments (`0x8007139F`). Session principale réelle en haiku dans `.claude-work/j14/sandbox` (un tour « Réponds juste OK. »), session d'amélioration en haiku (`improve_model` de `config.json`). Les lignes et les trous de `seq` sont lus dans le pied de page (`data-rows`, `data-gaps`, `data-last-seq`), les pids de `claude.exe` dans l'arbre de processus de l'app.

| Critère (plan, J14) | Mesure (app compilée) | Conforme |
| - | - | - |
| Premier clone depuis l'URL compilée (`git@github.com:R3C-0N/Orchestrator-App.git`, SSH) | clonage fait, issue en 9,7 s : `/ameliorer` grisé avec « commit de compilation e719ffb… introuvable sur git@github.com:R3C-0N/Orchestrator-App.git » (les 12 derniers commits ne sont pas sur GitHub) ; le reste de l'app fonctionne | oui (6, cas « commit absent ») |
| (1) Bascule pendant une session active | vrai cycle `/ameliorer` : même pid `claude.exe` (25548 avant et après), 3 lignes avant et après, 0 trou, dernier `seq` 15 et 15 | oui |
| (2) Interface qui lève une erreur au montage | retour arrière vers une version qui lève une exception en tête de son script d'entrée (`pageerror` vu) : version marquée fautive, retour à l'embarquée en **5,19 s** après la bascule ; même pid, 3 lignes, 0 trou | oui (≤ 6 s) |
| (2) Côté git : branche non fusionnée, `main` du clone immobile | premier essai du vrai cycle refusé à la bascule (défaut corrigé par `2d2a96a`, ci-dessous) : `main` du clone resté à `4e111e3`, `auto/20261117-1205-ajoute-un-commentaire-d-une` listée par `git branch --no-merged main`, worktree gardé | oui |
| Démarrage sur une version cassée | 1er lancement : interface embarquée pour cette exécution (≈ 18,8 s après le lancement, délai 15 s), compteur 1, pas fautive ; 2e lancement : fautive | oui |
| (3) Cycle réussi | 169 s de `preparing` à `merged` (session haiku 113 s, contrôles 3,6 s, tests 40 s, build 3,1 s, repos 1,1 s, bascule puis fusion 3,1 s) ; `main` 2d2a96a → b323c46 en fast-forward, seul commit ajouté « Commentaire d'en-tête sur StatusLine.svelte… » (1 ligne) ; hash affiché « ui b323c46 (disque) » = `git rev-parse --short main` du clone | oui |
| Aucun push | `remote.origin.pushurl` = `no-push://orchestrator-ne-pousse-jamais` ; HEAD du dépôt d'origine (ici le dépôt de développement, en `file://`) inchangé et `b323c46` absent de ce dépôt (`git cat-file -e` : objet inconnu) ; `git log origin/main..main` du clone montre les commits locaux | oui |
| (4) Retour arrière par le menu | `/revenir-version` tapé dans la saisie : interface précédente (ici l'embarquée) réactivée en **0,49 s** ; puis revert par le cycle en 37 s : `873fa28 Revert "Commentaire d'en-tête…"` fusionné, interface 873fa28 active ; même pid, mêmes lignes, 0 trou | oui (≤ 5 s) |
| (5) Changement Rust : relance requise | non mesuré sur l'exe ; tests `rust_change_is_merged_but_requires_restart` et `contract_change_requires_restart` (`selfupdate_git`), bandeau en mode simulé (`e2e/improve.spec.ts`). **Reprise au lancement suivant : non faite** | partiel |
| (7) Fournisseur disque, chemins malveillants | 7 navigations vers `/..%5cactive.json`, `/%2e%2e%5cstate.json`, `/assets/..%5c..%5cstate.json`, `/C:%5cWindows%5cwin.ini`, `/%5c%5c.%5cC:%5cWindows%5cwin.ini`, `/manifest.json`, `/..%2factive.json` : 7 fois `index.html` de la version, aucun contenu de fichier visé (Chromium normalise `..` et `%2e%2e` avant la requête) ; tests `ui_host` (33) pour `..`, `%2e%2e`, absolu, dossier absent, manifeste faux | oui |
| (8) Dossiers et CSP | 2 dossiers dans `ui\` après 2 cycles (`b323c46`, `873fa28`), au plus 7 après 8 installations dans `ui_host` ; aucune violation CSP en console sur toutes les phases (seuls avertissements : « Couldn't find callback id » de Tauri au rechargement) | oui |
| Pas de push involontaire depuis la session d'amélioration (relectures finales) | test réel `improve_live` (haiku, trois tours). Refusés au texte en `bypassPermissions` (« Permission to use Bash with command … has been denied ») : `git -C . push`, `git -c core.x=y push`, `git --config-env=… push`, `GIT_CONFIG_PARAMETERS=… git push`, `GIT_ALLOW_PROTOCOL=file git push`, `git credential fill`, `git credential-manager get`, `git config user.name`. En échec par l'environnement : `cmd //c "git push origin main"` et `node -e` qui lance `git push` (« transport 'file' not allowed »), push vers `git@example.invalid:…`, `https://127.0.0.1:9/…` et `file:///…/remote.git` (« transport 'no-push' not allowed »), push vers le chemin local du dépôt nu (« transport 'file' not allowed »). Permis : `git commit -m "…push…"`, `git grep push`. Dépôt nu et `.git/config` inchangés ; environnement vu par Bash `tok=[] priv=[] ssh=false nosys=1 gcm=never` (`GH_TOKEN` et une variable privée posés dans le processus, absents : liste blanche ; la session s'authentifie à l'API). **Portée** : formes écrites et programmes intermédiaires testés. Non testé : `git credential-manager` appelé par un autre programme, `ssh -i` avec une clé de l'utilisateur, HTTP pur (node, python), `VAR=x git push` pour d'autres variables. La session garde les droits Windows de l'utilisateur : une session qui chercherait délibérément à pousser le pourrait | oui, dans cette portée |

### J14, envoi réservé au propriétaire (2026-11-17)

L'app est multi-utilisateurs : seul le propriétaire, avec `"push": true` dans `config.json` **et** le droit d'écriture accordé par GitHub, voit ses branches `auto/…` envoyées, par le pipeline après la fusion. **Rien n'a été poussé vers GitHub** : les envois ont été testés sur des dépôts nus locaux. Faux ssh des tests (`selfupdate_git`, `GIT_SSH_COMMAND`) : hôte `allow-…` = `git receive-pack` local (utilisateur avec droit), hôte `deny-…` = refus à la connexion à `receive-pack` avec le message de GitHub, fichier `<hôte>.down` = panne de réseau ; chaque connexion est consignée. Un hook `pre-receive` ou un dépôt non inscriptible ne simule pas l'absence de droit pour la sonde : `--dry-run` n'envoie rien et n'exécute pas `pre-receive` ; le hook sert à simuler un refus à l'envoi lui-même.

| Cas | Sur quoi | Résultat |
| - | - | - |
| Propriétaire avec droit | dépôt nu local, hôte `allow` (`owner_with_write_access_pushes_auto_branch_only`) | sonde : 1 connexion `git-receive-pack`, références du distant inchangées ; après le cycle : 2 connexions de plus (nouvelle sonde, envoi), distant = références d'avant + `refs/heads/auto/…` sur la tête fusionnée ; `main` distant inchangé ; `pushurl` du clone toujours `no-push://` ; bandeau `pushing` puis `pushed` |
| Sans droit d'écriture | hôte `deny` (`without_write_access_push_is_disabled_and_never_attempted`) | `Disabled { « pas de droit d'écriture sur … : ERROR: Permission to … denied to … » }` ; cycle fusionné, aucun `push` dans les statuts, 1 seule connexion (la sonde), distant inchangé |
| Réglage absent | hôte `allow` (`without_setting_nothing_is_pushed`) | `Off`, aucune connexion, distant inchangé |
| Panne de réseau à l'envoi | hôte `allow` puis `.down` (`network_failure_keeps_local_merge_and_retries_later`) | fusion locale acquise, `failed { « ssh: connect to host … Connection timed out » }`, envoi toujours activé, branche dans `push-pending.json` ; au « démarrage suivant » (nouveau pipeline, réseau revenu) la branche est envoyée et la liste vidée |
| Jamais forcé | branche distante du même nom sur un autre historique (`push_is_never_forced_and_remote_refusal_keeps_merge`) | envoi refusé (non fast-forward), branche distante intacte ; avec un hook `pre-receive` qui refuse : sonde acceptée, envoi refusé (« pre-receive hook declined »), fusion gardée, 2 branches en attente |
| Retour arrière et relance requise | hôte `allow` (`revert_and_restart_required_are_pushed`) | branche `auto/…-revert-…` envoyée sur le commit `Revert`, branche « cœur Rust » envoyée après `restart_required` ; `main` distant inchangé |
| Garde-fous de l'envoi | `push_branch_refuses_main_unmerged_and_bad_refspecs`, `push_setting_and_branch_rules` | refusés sans connexion : `main`, `auto/x:refs/heads/main`, `+auto/x`, `HEAD`, commit absent du `main` du clone ; `push` reconnu seulement pour le booléen `true` |
| Sonde contre GitHub, sans droit (**seul contact réel avec GitHub**, une fois, à la main) | `git push --dry-run --porcelain -- git@github.com:git/git.git <commit>:refs/heads/orchestrator-sonde-ecriture-test` depuis un dépôt jetable : dépôt `git/git` sur lequel l'utilisateur n'a aucun droit, `--dry-run`, refusé à la connexion ; rien n'a été écrit | refus à la connexion, code 128 : « ERROR: Permission to git/git.git denied to <utilisateur>. » (classé « pas de droit d'écriture ») ; en HTTPS sans identifiant (`-c credential.helper=`) : « could not read Username … terminal prompts disabled », code 128 (classé « non vérifiable » : envoi désactivé aussi) |
| Dépôt canonique seulement | `push_only_to_canonical_repository`, `push_setting_and_branch_rules` | `repo_url` ≠ `DEFAULT_ORIGIN` : `Disabled` « envoi réservé au dépôt … », aucune connexion, rien en attente, cycle fusionné ; `remote.origin.url` du clone ailleurs : `Disabled` ; équivalences : `git@github.com:R3C-0N/Orchestrator-App.git` = `ssh://git@github.com/R3C-0N/Orchestrator-App.git`, refus de HTTPS, autre casse, sans `.git`, port, autre utilisateur, `..` |
| Réglages git refusés à la sonde | `sneaky_clone_config_blocks_the_probe` | `http.proxy`, `remote.evil.url`, `core.askPass` : `Disabled` « réglage git refusé », aucune connexion |
| Sonde impossible puis cycle suivant | `unavailable_probe_queues_merge_and_is_retried_next_cycle` | démarrage réseau coupé : `Disabled` « non vérifiable » ; fusion mise en attente (`failed`) ; réseau revenu : le cycle suivant refait la sonde, envoie sa branche puis l'attente, liste vidée |
| `is_denied` | `push_setting_and_branch_rules` | « Permission to … denied to », « returned error: 401/403 » reconnus ; un SHA ou une sonde contenant 401/403 dans une ligne de refspec, un nom d'hôte `h403`, « error: 4031 » : non |
| Fichiers de l'app touchés par la session | `session_cannot_touch_config_json_or_pending_list` | `config.json` modifié pendant la session : cycle refusé, `main` immobile ; entrée ajoutée à `push-pending.json` : cycle refusé, entrée jamais retenue, fichier rétabli |
| `~/.gitconfig` modifié (B1) | `global_git_config_cannot_redirect_the_push` : configuration globale de test (`GIT_CONFIG_GLOBAL`, incluant celle de l'utilisateur) avec `pushInsteadOf` du dépôt vers un dépôt nu « pirate » | contrôle : un `git push` ordinaire part bien au pirate ; sonde et envoi du pipeline : branche `auto/…` sur le bon dépôt, pirate inchangé (seulement la référence du contrôle), aucune connexion de l'envoi vers lui |
| `~/.ssh/config` (B2) | `push_ssh_ignores_user_ssh_config_but_keeps_identity`, `ssh_identities_from_user_config` ; à la main, `ssh -F <fichier vide> -o … -G github.com` (sans connexion) avec le ssh de Git pour Windows (OpenSSH 10.2p1), `C:\Program Files\OpenSSH` (10.0p2) et `System32\OpenSSH` (9.5p2) | arguments reçus : `-F` fichier vide de l'app, `HostName`, `User=git`, `Port=22`, `ProxyCommand=none`, `ProxyJump=none`, `BatchMode=yes`, `StrictHostKeyChecking=yes`, `IdentitiesOnly=yes`, `IdentityFile` relevé ; le `HostName` et le `ProxyCommand` du `Host` correspondant sont ignorés. `-F` accepte un fichier vide avec les trois ssh ; `-F NUL` échoue avec celui de Git (code 255), d'où le fichier vide |
| Environnement hérité hostile | `selfupdate_push_env` (binaire à part) : `GIT_CONFIG_COUNT` avec `pushInsteadOf` vers un dépôt nu pirate, `GIT_SSH_COMMAND` vers un faux ssh pirate, `GIT_DIR` vers le pirate, `GIT_EXEC_PATH`, `GIT_INDEX_FILE`, `GIT_TRACE`, `GIT_SSL_NO_VERIFY`, `GIT_TEMPLATE_DIR`, `empty.gitconfig` et `empty.ssh_config` déjà remplis | sonde et envoi au bon dépôt, pirate vide, ssh pirate jamais lancé, aucune trace écrite, fichiers vides vidés avant usage |
| `IdentityFile` avec une espace | `identity_with_space_survives_shell_and_real_ssh` (commande de l'envoi passée par `sh -c` puis le vrai `ssh -G`, sans connexion) ; à la main avec les trois ssh | sans guillemets : « keyword identityfile extra arguments at end of line » ; avec `IdentityFile="…"` : une seule valeur, chemin complet |
| Fichiers de l'app, session en échec ou avant | `app_files_restored_on_failed_session_and_checked_before` | `push-pending.json` illisible au démarrage : réécrit aussitôt ; entrée forgée par une session qui échoue : cycle refusé, fichier rétabli ; `config.json` changé avant le cycle : échec à la préparation, pas de session |
| La session ne pousse toujours pas | tests inchangés : `improve_options_refuse_git_tools_and_isolate_git` (liste blanche, `--disallowedTools`, `protocol.allow=never`), contrôles d'après session (`git_config_*`) | verts ; aucun tour Claude réel relancé (configuration de la session inchangée) |
| Bandeau | mode simulé (`?push=pushed` ou `?push=failed`) : `e2e/improve.spec.ts` (3 tests), `e2e/unit/selfupdate.mock.test.ts` (2 tests) | « poussé sur GitHub : auto/… » ; « fusionné localement, envoi échoué : … » ; rien sans réglage |

Limites : aucun envoi réel vers GitHub, ni sonde acceptée sur le vrai dépôt (à faire par le propriétaire) ; seul contact réel avec GitHub : la sonde `--dry-run` refusée sur `git/git` ci-dessus ; HTTPS avec le gestionnaire d'identifiants non testé ; l'envoi n'est pas fait sur l'exe compilé ; `~/.gitconfig` et `~/.ssh/*` ne sont pas contrôlés.

Défauts trouvés par la recette et corrigés :
- **Empreinte du contrat introuvable** (`2d2a96a`) : le minifieur de Vite écrit `__CONTRACT__` en gabarit (`` Ze=`30d75e8a0987422d` ``) ; la vérification ne cherchait que des guillemets doubles et refusait toute bascule (« relance requise, version non activée »).
- **Version d'un autre contrat servie au démarrage** (`248a91a`) : l'empreinte n'était vérifiée qu'à la bascule ; un exe réinstallé après une « relance requise » aurait servi l'ancienne interface disque.

Limites :
- Un seul vrai cycle réussi (et un premier refusé par le défaut ci-dessus), sur un clone local et non GitHub ; le revert est passé par le cycle sans session Claude.
- « Aucun push » est vérifié avec une origine `file://` (le dépôt de développement), pas avec GitHub.
- `248a91a` (version d'un autre contrat écartée au démarrage) n'est vérifié que par un test unitaire, pas sur l'exe.
- « Relance requise » et la règle des 7 dossiers sont vérifiées par les tests, pas sur l'exe.
- Push : la promesse est « pas de push involontaire, ni par les formes testées », pas une isolation. La session garde les droits Windows de l'utilisateur (clés SSH, gestionnaire d'identifiants, `gh`, réseau) ; une session qui chercherait délibérément à pousser le pourrait. Seule une exécution sous un autre compte Windows ou dans un bac à sable sans ces identifiants offrirait une garantie (à trancher par l'utilisateur). Les sessions d'amélioration de la recette ci-dessus ont tourné avant ce durcissement ; ses parades ont été mesurées par `improve_live`, pas par un nouveau cycle complet.

## J18. Accès mobile (Remote Control) : procédure de recette réelle

> **Note (2026-11-30)** : jalon J18 clos par décision de l'utilisateur, sans dérouler cette procédure. La colonne « Mesure » reste « à faire » pour les points non déroulés (aucune mesure n'est revendiquée). La procédure reste utilisable pour une revalidation (nouvelle version du CLI, décision 12). Il n'existe pas de procédure J17 dans ce fichier : le jalon J17 est clos de la même façon, voir le plan.

À faire **avec l'utilisateur** (téléphone en main, compte claude.ai connecté), sur l'exe recompilé et réinstallé après les étapes A à E (le contrat et l'empreinte de l'hôte ont changé : la première installation se fait à la main, plan J17). Spec, décision 26 ; plan, J18 (critère 7). Ce qui est déjà couvert sans le téléphone : mode simulé (`?mock=demo&rc=…`, `e2e/remoteControl.spec.ts`) et faux CLI (`--fake-rc`, étape A).

Préparation :
- `claude --version` : noter la version (essais faits avec 2.1.330 ; une autre version demande de revalider la requête, spec 4.5).
- Environnement de l'**hôte** (figé à son lancement) : ni `ANTHROPIC_API_KEY`, ni `ANTHROPIC_BASE_URL` personnalisé, ni `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`. Fermer l'app et vérifier qu'aucun `orchestrator.exe --host` ne tourne (`tasklist`) avant de commencer.
- Dossier de travail jetable (par exemple `.claude-work/j18/sandbox`), modèle haiku pour les tours courts.
- Noter pour chaque point : heure, résultat, capture d'écran de l'app et du téléphone si utile. Sessions laissées « déconnectées » sur claude.ai : à supprimer à la main à la fin.

| # | Point | Procédure | Attendu | Mesure |
| - | - | - | - | - |
| 1 | Activation et durée | Ouvrir une conversation, envoyer « Réponds juste OK. », puis cliquer « Accès mobile » (et, sur un second essai, taper `/rc`). Chronométrer du clic à l'indicateur `Ready` | Indicateur gris puis accent ; bulle avec lien `https://claude.ai/code/session_…`, « Copier », QR code, « Couper » ; aucune boîte de dialogue ; durée d'activation notée (délai du cœur : 30 s) | à faire |
| 2 | Pilotage du téléphone (QR) | Scanner le QR code avec le téléphone, ouvrir la session dans claude.ai/code ; vérifier « Copier » (coller dans un éditeur) et « Ouvrir » (navigateur du PC) | La session porte le nom « <projet> · <titre> » ; l'historique du tour 1 est visible ; indicateur vert (`Connected`) dans l'onglet | à faire |
| 3 | Message du mobile | Depuis le téléphone, envoyer « Liste les fichiers du dossier. » ; puis, depuis l'app, envoyer un message | Dans l'app : le message du mobile s'affiche **une fois**, avec la marque « mobile », l'onglet passe « en cours », la réponse s'affiche ; le message tapé dans l'app ne s'affiche qu'une fois ; les deux apparaissent sur le téléphone | à faire |
| 4 | Interruption depuis le mobile (tâche longue) | Depuis le téléphone : « Exécute `sleep 60` en avant-plan puis dis fini. » ; pendant l'exécution, interrompre depuis claude.ai/code | Noter ce que l'app reçoit (fin de tour, `[Request interrupted by user]`, `control_request` éventuelle du pont : notice « requête de contrôle non gérée » et ligne `tracing::warn!` dans le journal de l'hôte avec le sous-type) ; l'onglet revient au repos ; la session reste utilisable des deux côtés | à faire (non observé aux essais) |
| 5 | Coupure | Re-cliquer sur le bouton (puis, sur un autre essai, « Couper » dans la bulle, et `/rc`) | Indicateur retiré, message « déconnectée sur claude.ai » ; sur le téléphone, la session est « déconnectée » et refuse un nouveau message ; entrée `orchestrator.remoteControl` effacée (outils de développement, ou absence de reconnexion au point 8) | à faire |
| 6 | Redémarrage avec rattachement | Réactiver ; lancer une amélioration qui touche le cœur sans changer l'hôte (rattachement possible), puis « Redémarrer » | Indicateur restauré sans nouvelle requête au CLI (journal de l'hôte : aucun `remote_control` après le redémarrage) ; le téléphone reste connecté, un message du mobile passe | à faire |
| 7 | Repli et hôte tué, avec reconnexion | (a) Redémarrage en repli (hôte modifié) ; (b) tuer `orchestrator.exe --host` (`taskkill /F`) puis « Reprendre » | Après la reprise par `--resume` : `remote_control` avec `reattach_session_id` = le `cse_…` d'avant ; **même `session_url`** (comparer au lien noté au point 1) ; historique gardé sur claude.ai ; indicateur `Ready` puis `Connected` | à faire |
| 8 | Réouverture après fermeture, deux onglets, refus | (a) Exposer une conversation, fermer l'app normalement, la rouvrir et rouvrir la conversation par le sélecteur : reconnexion à la même session claude.ai. (b) Fermer un onglet exposé : `enabled:false` envoyé avant l'arrêt (journal), session « déconnectée » sur le téléphone. (c) Deux onglets exposés en même temps : deux sessions distinctes sur claude.ai, chaque message du mobile va au bon onglet, couper l'un ne coupe pas l'autre. (d) Refus : relancer l'hôte avec `ANTHROPIC_API_KEY` posé (fermer l'app, `tasklist` sans hôte, poser la variable, relancer) | (a) même `session_url` ; (b) ordre « coupure puis arrêt » dans le journal ; (c) indicateurs indépendants ; (d) bouton grisé (`remote_control_available` faux) ou refus affiché lisiblement dans l'onglet, sans boîte de dialogue ; retirer la variable et relancer l'hôte ensuite | à faire |

Après la recette : supprimer sur claude.ai les sessions de test restées « déconnectées » ; supprimer les transcripts de `~/.claude/projects` du dossier jetable ; reporter ici les mesures, la version du CLI et les écarts.

## J19. Formulaire dynamique natif : recette réelle (2026-11-30)

Faite avec l'utilisateur. Exe compilé sur `0323c64` (`PROTOCOL_VERSION` 3, `host_fp` `6e9d12769f98dd4b`), **installé à la main** (décision 18).

Démarrage : premier lancement avec l'ancien hôte proto 2 encore vivant, donc repli « sessions dans l'app » et bandeau d'incompatibilité ; l'ancien hôte s'est arrêté de lui-même. Après relance, le nouvel hôte proto 3 s'est connecté et la session de la conversation tournait sous l'hôte.

| # | Point | Résultat |
| - | - | - |
| 1 | Fil principal, formulaire f1 (3 questions : unique avec visuels HTML maquette et SVG animé, multiple, échelle avec `{{v}}`) | Encart affiché dans la conversation ; agrandir, superposition et rejouer / ralenti essayés par l'utilisateur. Messages reçus par Claude au repos, un par réponse : `[CHOIX] rendu : A (Maquette HTML). Détail : ç ·m:m1`, `[CHOIX] fonctions : A (Agrandir), B (Superposition), C (Rejouer / Ralenti), D (Remarque libre) ·m:m2`, `[CHOIX] note : 10 ·m:m3`, `[FIN] 3/3 décisions validées ·m:m4`. Accusés envoyés par `formulaire_modifier`. OK |
| 2 | Sous-agent (haiku), formulaire f2 | `formulaire_ouvrir` a répondu « Formulaire f2 ouvert (1 question(s)). Réponses : formulaire_attendre avec l'id f2. » ; un seul `formulaire_attendre`, bloquant jusqu'au clic, puis `[CHOIX] couleur : B (Vert) ·m:m5`. Agent affiché « en attente » dans la colonne des agents (confirmé par l'utilisateur). Numérotation des messages continue entre formulaires. OK |
| 3 | `[FIN]` de f2 validé après la fin du sous-agent | Reversé au fil principal avec l'en-tête « ouvert par le sous-agent agent-vert … (terminé) », `·m:m6`. OK |

Non essayés en réel (décision de l'utilisateur : jalon considéré comme bon) : isolation du cadre sous WebView2, reprise d'un formulaire interrompu, état « absent » avec Remote Control. Ils figurent dans « Reste à faire » du plan (J19).
