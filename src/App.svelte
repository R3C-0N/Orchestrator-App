<script lang="ts">
  // Fenêtre principale. J3 : conversation virtualisée alimentée par le
  // magasin de session, soit par le cœur Rust (Tauri), soit par le mode
  // simulé (`?mock=…`, ou d'office hors de Tauri : `npm run dev:mock`).
  // J7 : saisie (`Prompt.svelte`), raccourcis globaux (`state/keys.svelte.ts`),
  // interruption et changement de modèle.
  // J8 : carte de question `AskUserQuestion` (`QuestionCard.svelte`), à la
  // place de la saisie tant qu'une question attend.
  // J10 : palette (`Palette.svelte`) ouverte par `/` en début de saisie ou
  // Ctrl+K, remplie par `ready.commands` et complétée par `init`.
  // Colonne des agents (J9, décision 4) à droite : `.split` = `.left`
  // (conversation, saisie, ligne d'état) + `AgentColumn` ; elle reste
  // visible en vue détaillée (Ctrl+O).
  // J11 (décision 11) : lancée sans dossier en argument, l'app montre le
  // sélecteur des projets, puis celui des sessions du projet choisi
  // (nouvelle session ou reprise avec tout l'historique).
  // Onglets (`TabBar`, sous la barre de titre) : une conversation par onglet,
  // chacune avec sa session `claude.exe` et son magasin ; « + » ouvre un
  // onglet sur le sélecteur des projets. Les variables de la session affichée
  // (magasin, session, saisie…) sont celles de l'onglet actif ; celles des
  // autres onglets sont rangées dans `tabs` et rétablies au changement.
  // J14 (décisions 15 à 19) : au montage, rattachement aux sessions vivantes
  // du cœur (`attach_sessions`, rejeu de l'historique et du journal) avant
  // tout démarrage, puis signal « prêt » (`ui_ready`) ; saisie, historique ↑↓,
  // agents dépliés et Ctrl+O gardés dans `sessionStorage` à travers un
  // rechargement ; `/ameliorer <demande>` et `/revenir-version` (entrées
  // locales de la palette) ; hash de l'interface dans la ligne d'état.
  // J16 : `/ameliorer <demande>` ouvre un onglet d'amélioration (actif) qui
  // montre la session dédiée en direct, avec le même rendu qu'une
  // conversation ; badge d'étape dans son titre, barre « Valider » /
  // « Annuler l'amélioration » (`ImproveControls`) au-dessus de la saisie,
  // messages envoyés par `improve_send`, Échap par `improve_interrupt`.
  // Fermer l'onglet pendant un cycle demande confirmation dans la page.
  // J17 : compilation du cœur en arrière-plan dans la ligne d'état
  // (`RestartControl`, `core_update` relu par `get_ui_info`), bouton
  // « Redémarrer » qui confie l'état des onglets au cœur (`prepare_restart`,
  // `state/restart.ts`) puis `restart_now` ; au lancement suivant, onglets
  // rouverts depuis `LaunchInfo.restored` ; ligne du fil pour l'envoi de
  // `main` ; bandeaux « hôte arrêté » / « hôte incompatible ».
  // J18 : accès mobile par onglet (Remote Control de claude.ai/code) : bouton
  // de la ligne d'état et `/rc` (entrée locale) activent ou coupent le pont,
  // bulle `RemoteAccess` (lien, QR code), antenne dans l'onglet ; coupure au
  // mieux (2 s) avant la fermeture de l'onglet ou un changement de
  // conversation ; reconnexion à la même session claude.ai après chaque
  // reprise `--resume` d'une conversation exposée (`state/remoteControl.ts`).
  // J20 (étape B, décision 29) : orbe des fichiers vus. Un flux du graphe par
  // magasin de conversation, branché dès `newStore` (`state/orb.ts`) ; petite
  // orbe au pied de la colonne des agents ; onglet « Orbe » (un seul, hors de
  // `tabs`, jamais gardé pour le lancement suivant) qui suit la conversation
  // de l'onglet actif (`orbScope`) ; fiche d'un fichier au clic (Échap la
  // ferme), ouverture dans l'éditeur ou l'Explorateur (`open_path`).
  import { onMount, tick } from "svelte";
  import AgentColumn from "./lib/components/agents/AgentColumn.svelte";
  import Conversation from "./lib/components/Conversation.svelte";
  import FormReminder from "./lib/components/forms/FormReminder.svelte";
  import { setFormsApi } from "./lib/forms/context";
  import type { FormAnswer } from "./lib/core/bindings/FormAnswer";
  import ImproveControls from "./lib/components/ImproveControls.svelte";
  import RemoteAccess from "./lib/components/RemoteAccess.svelte";
  import { entriesFrom, filterEntries, nameColumn } from "./lib/components/Palette.svelte";
  import ProjectPicker from "./lib/components/ProjectPicker.svelte";
  import Prompt from "./lib/components/Prompt.svelte";
  import QuestionCard from "./lib/components/QuestionCard.svelte";
  import SessionPicker from "./lib/components/SessionPicker.svelte";
  import StatusLine from "./lib/components/StatusLine.svelte";
  import UiNotice from "./lib/components/UiNotice.svelte";
  import VersionNotice from "./lib/components/VersionNotice.svelte";
  import TitleBar from "./lib/components/TitleBar.svelte";
  import TabBar from "./lib/components/TabBar.svelte";
  import Overview from "./lib/components/Overview.svelte";
  import OrbTab from "./lib/components/orb/OrbTab.svelte";
  import { markStartupDone, orbLoadTimes } from "./lib/components/orb/lazy";
  import {
    attachGraph,
    copyablePath,
    disposeGraph,
    graphOf,
    orbInterruptTarget,
    orbScope,
    setGraphCwd,
    type FileCard,
  } from "./lib/state/orb";
  import { overviewCard, type OverviewCard } from "./lib/state/overview";
  import ThemeToggle from "./lib/components/ThemeToggle.svelte";
  // Applique le thème mémorisé dès le démarrage.
  import "./lib/state/theme.svelte";
  import {
    answerForm,
    resendForm,
    answerQuestion,
    describeError,
    getLaunchInfo,
    interrupt,
    isStartTimeout,
    listSessions,
    MAX_START_PATIENCE,
    openPath,
    openUrl,
    remoteControl,
    sendMessage,
    setModel,
    skipQuestion as skipQuestionCmd,
    startSession,
    stopSession,
    tauriSelfUpdate,
    type Answer,
    type ImproveStatus,
    type LaunchInfo,
    type SelfUpdateApi,
    type SessionResync,
    type UiInfo,
    type CoreEvent,
    type SessionKey,
    type SkipReason,
  } from "./lib/core/client";
  import type { ModelInfo } from "./lib/core/bindings/ModelInfo";
  import type { BridgeInfo } from "./lib/core/bindings/BridgeInfo";
  import type { RemoteControlRequest } from "./lib/core/bindings/RemoteControlRequest";
  import type { MockCore, MockSelfUpdate } from "./lib/core/mock";
  import { Keys, keyInput, type KeyAction, type Overlay } from "./lib/state/keys.svelte";
  import { SessionStore } from "./lib/state/session.svelte";
  import {
    SessionRouter,
    UI_SNAPSHOT_KEY,
    loadUiSnapshot,
    mainOf,
    resumeSession,
    saveUiSnapshot,
    type UiSnapshot,
  } from "./lib/state/sessions.svelte";
  import { VERSION_NOTICE_CODE, noticeVersion } from "./lib/state/versionNotice";
  import {
    afterClose,
    baseName,
    moveTab,
    runningImproveTab,
    snapshotTab,
    tabAntenna,
    tabLabel,
    tabTitle,
    type TabKind,
    type TabView,
  } from "./lib/state/tabs";
  import {
    CUT_TEXT,
    CUT_TIMEOUT_MS,
    DISABLE_REQUEST,
    OnceAtATime,
    enableRequest,
    forgetRemote,
    isClaudeUrl,
    isExposed,
    loadRemoteTable,
    reattachPlan,
    remoteDisabled,
    remoteEntry,
    remoteName,
    translateRemoteError,
    withinMs,
  } from "./lib/state/remoteControl";
  import {
    RESTORED_APPLIED_KEY,
    buildRestartState,
    coreUpdateView,
    forceOf,
    hostBanner,
    hostNoticeKind,
    hostStateBanner,
    isBusy,
    isHostNotice,
    isSendUncertain,
    sendUncertainText,
    needsClock,
    parseRestartUi,
    planRestore,
    restartUiJson,
    corePollDelay,
    coreStalledView,
    hostResumeTargets,
    type HostBanner,
    type RestartAction,
  } from "./lib/state/restart";
  import {
    OPEN_TABS_SAVE_DELAY_MS,
    chooseLaunchRestore,
    loadOpenTabs,
    mayOverwriteKept,
    resumesDead,
    saveOpenTabs,
    serializeOpenTabs,
  } from "./lib/state/openTabs";
  import type { CoreUpdateStatus } from "./lib/core/bindings/CoreUpdateStatus";
  import type { RestartState } from "./lib/core/bindings/RestartState";
  import {
    CANCELLING_TEXT,
    CLOSE_REFUSED_TEXT,
    canInterrupt,
    confirmKey,
    dismissOnMount,
    closeAction,
    improveBadge,
    improveTabLabel,
    improveTabTitle,
    improveToReopen,
    isFinal,
    isNewer,
    mainPushLine,
    pushLine,
    sendBlocked,
  } from "./lib/state/improve";

  // Mode simulé : `?mock=…`, ou d'office hors de Tauri. `mock.ts` n'est
  // chargé qu'à ce moment (import dynamique, hors du bundle principal).
  const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
  const mockMode = new URLSearchParams(location.search).has("mock") || !inTauri;
  /**
   * Onglets gardés rouverts au montage (décision 25) : toujours dans l'app ;
   * en mode simulé seulement avec `?reopen` (les tests partagent sinon le
   * `localStorage` d'une page à l'autre du même contexte).
   */
  const reopenEnabled = !mockMode || new URLSearchParams(location.search).has("reopen");

  /**
   * Magasin de la session affichée. Une reprise en crée un neuf (plan 1.5) :
   * `$state.raw`, la réaffectation est suivie, le magasin n'est pas proxifié.
   */
  const firstStore = newStore();
  let store: SessionStore = $state.raw(firstStore);

  /**
   * Magasin neuf : ses lots passent d'abord par `noteInit` (noms de `init`
   * pour la palette), puis la mesure de latence est branchée dessus.
   */
  function newStore(): SessionStore {
    const s = new SessionStore();
    // J20 : flux du graphe des fichiers vus, branché avant tout lot (historique compris).
    attachGraph(s);
    const push = s.push;
    s.push = (batch) => {
      // Lot d'un ancien magasin (session remplacée) : ses noms ne vont pas
      // dans la palette de la session affichée.
      if (s === store) noteInit(batch);
      push(batch);
    };
    s.onApplied = ({ deltaTs }) => {
      if (deltaTs.length === 0) return;
      paintQueue.push(deltaTs);
      afterPaint.port2.postMessage(0);
    };
    return s;
  }

  /** Écran : sélecteur de projet, de session, ou la session (`start`). */
  let phase: "start" | "projects" | "sessions" = $state("start");
  /** Dossier choisi dans le sélecteur des projets. */
  let projectPath: string | null = $state(null);
  /** `LaunchInfo.launch_error` : argument donné mais inutilisable. */
  let launchError: string | null = $state(null);
  const selectorOpen = $derived(phase !== "start");
  /**
   * Dernier démarrage en échec (`start_session`, ou reprise) : l'écran
   * propose de réessayer ou de revenir aux sélecteurs, et « Réessayer avec
   * plus de temps » si claude.exe n'a pas répondu à `initialize` à temps
   * (`timedOut`, `isStartTimeout`) ; `patience` : facteur de l'essai échoué.
   */
  let startFailed: StartFailure | null = $state(null);
  type StartFailure = { path: string; resumeId: string | null; timedOut?: boolean; patience?: number };
  /** `startFailed` d'une erreur de `start_session` (essai de facteur `patience`). */
  function failure(err: unknown, path: string, resumeId: string | null, patience = 1): StartFailure {
    return { path, resumeId, timedOut: isStartTimeout(err), patience };
  }
  let mock: MockCore | null = null;
  let conversation: Conversation | undefined = $state();
  let prompt: Prompt | undefined = $state();
  let card: QuestionCard | undefined = $state();
  /** Vue détaillée (Ctrl+O, jalon J5) : un appel par ligne, sorties complètes. */
  let verbose = $state(false);
  /** Agents dépliés dans la colonne (fil de l'agent, bonus de J9). */
  let agentsOpen: string[] = $state([]);
  /** Agent dont la conversation remplace la liste de la colonne (maquette J15). */
  let agentDetail: string | null = $state(null);
  // Panneau des agents terminés : replié au départ, gardé tant que l'app tourne.
  let agentsDoneOpen = $state(false);
  let agentsWaitingOpen = $state(true);
  let agentsRunningOpen = $state(true);

  let session: SessionKey | null = $state(null);
  /** Genre de l'onglet actif (J16) : conversation, ou conversation d'une amélioration. */
  let tabKind = $state<TabKind>("conversation");
  /** Onglet d'amélioration actif : id de son amélioration. */
  let improveId = $state<string | null>(null);
  /** Onglet d'amélioration fermé (id de l'amélioration) : pas rouvert au rechargement. */
  let improveDismissed = $state<string | null>(null);
  /** Dernier état reçu d'une amélioration (la plus récente). */
  let improveLive = $state<ImproveStatus | null>(null);
  /** Dernier état de chaque amélioration (id → état), pour le badge de son onglet. */
  let improveById: Record<string, ImproveStatus> = $state.raw({});

  function statusOf(id: string | null): ImproveStatus | null {
    return id === null ? null : (improveById[id] ?? null);
  }

  /** État de l'amélioration de l'onglet actif (onglet d'amélioration seulement). */
  const activeImprove = $derived(tabKind === "improve" ? statusOf(improveId) : null);
  let cwd = $state("");
  let startError: string | null = $state(null);
  let draft = $state("");

  // --- Commandes du cœur, réelles ou simulées --------------------------------

  /** Ce que la saisie demande au cœur ; même forme en mode simulé. */
  type Backend = {
    send(text: string): Promise<void>;
    interrupt(): Promise<void>;
    setModel(model: string): Promise<string>;
    answer(requestId: string, answers: Record<string, Answer>): Promise<void>;
    skip(requestId: string, reason: SkipReason): Promise<void>;
    /** J19 : réponse à un formulaire dynamique (décision 27). */
    answerForm(formId: string, answer: FormAnswer): Promise<void>;
    /** J19 : renvoie au fil principal les réponses d'un formulaire interrompu (`form_resend`). */
    resendForm(formId: string): Promise<void>;
  };

  const tauriBackend: Backend = {
    send: async (text) => {
      if (session) await sendMessage(session, text);
    },
    interrupt: async () => {
      if (session) await interrupt(session, false);
    },
    setModel: async (model) => {
      if (!session) throw new Error("session non démarrée");
      return setModel(session, model);
    },
    answer: async (requestId, answers) => {
      if (session) await answerQuestion(session, requestId, answers, null);
    },
    skip: async (requestId, reason) => {
      if (session) await skipQuestionCmd(session, requestId, reason);
    },
    answerForm: async (formId, answer) => {
      if (!session) throw new Error("session non démarrée");
      await answerForm(session, formId, answer);
    },
    resendForm: async (formId) => {
      if (!session) throw new Error("session non démarrée");
      await resendForm(session, formId);
    },
  };
  let backend: Backend = tauriBackend;
  // J19 : les encarts de formulaire de la conversation répondent par le backend courant.
  setFormsApi({
    answer: (formId, answer) => backend.answerForm(formId, answer),
    resend: (formId) => backend.resendForm(formId),
  });

  // --- Raccourcis (décision 13) ------------------------------------------------

  const keys = new Keys();
  /** Sélecteur de modèle (Alt+P ou `/model`). */
  let pickerOpen = $state(false);
  // --- Palette (J10) ---------------------------------------------------------
  //
  // Le filtre est le texte de la saisie : `/` en début de saisie ouvre la
  // palette, les caractères suivants filtrent (`10`) ; une espace, un saut de
  // ligne ou l'effacement du `/` la referment. Ctrl+K l'ouvre n'importe où :
  // le texte déjà tapé (`base`) est gardé et suivra la commande choisie, le
  // texte tapé ensuite filtre. Échap ferme sans rien insérer.

  /** Noms de `init.skills` et `init.slash_commands` (fusionnés, jamais vidés). */
  let initNames: string[] = $state([]);
  /** `/model` est traité par l'app (sélecteur) : toujours dans la palette. */
  const MODEL_ENTRY = { name: "model", description: "Set the AI model for Claude Code", argument_hint: null };
  /** Entrées locales de l'auto-amélioration (J14), traitées par l'app, jamais envoyées au CLI. */
  const IMPROVE_NAME = "ameliorer";
  const ROLLBACK_NAME = "revenir-version";
  /** J18 : accès mobile de l'onglet (entrée locale, jamais envoyée au CLI). */
  const RC_NAME = "rc";
  const paletteEntries = $derived.by(() => {
    const base = entriesFrom(
      store.meta.commands.some((c) => c.name === "model") ? store.meta.commands : [...store.meta.commands, MODEL_ENTRY],
      initNames,
    ).filter((e) => e.name !== IMPROVE_NAME && e.name !== ROLLBACK_NAME && e.name !== RC_NAME);
    return [
      ...base,
      {
        name: IMPROVE_NAME,
        description: "Améliorer l'app : branche, tests, bascule de l'interface",
        argumentHint: "<demande>",
        disabled: improveDisabled,
      },
      {
        name: ROLLBACK_NAME,
        description: "Revenir à la version précédente de l'interface",
        argumentHint: null,
        disabled: rollbackDisabled,
      },
      {
        name: RC_NAME,
        description: isExposed(store.bridge)
          ? "Couper l'accès mobile de cette conversation"
          : "Accès mobile : piloter cette conversation depuis claude.ai/code",
        argumentHint: null,
        disabled: remoteReason,
      },
    ];
  });
  const paletteNameWidth = $derived(nameColumn(paletteEntries));
  /** Palette ouverte par Ctrl+K, avec le texte déjà tapé à ce moment. */
  let ctrlK = $state<{ base: string } | null>(null);
  /** Saisie `/…` sur laquelle Échap a fermé la palette (elle reste fermée tant que le texte ne change pas). */
  let slashDismissed: string | null = $state(null);
  let paletteSel = $state(0);

  /**
   * Texte déjà tapé avant Ctrl+K et encore présent en tête de la saisie. Si
   * l'utilisateur l'a effacé (ou modifié), il n'y a plus de `base` : toute la
   * saisie devient le filtre, et rien ne sera recollé après la commande.
   */
  const ctrlKBase = $derived(ctrlK && draft.startsWith(ctrlK.base) ? ctrlK.base : "");

  /** Filtre en cours, ou `null` : palette fermée. */
  const paletteQuery = $derived.by((): string | null => {
    // Onglet d'amélioration : ni palette (ni modèle ni commandes du CLI).
    if (store.question || verbose || tabKind === "improve") return null;
    if (ctrlK) return draft.slice(ctrlKBase.length).replace(/^\//, "");
    const m = /^\/(\S*)$/.exec(draft);
    return m && draft !== slashDismissed ? m[1] : null;
  });
  const paletteItems = $derived(paletteQuery === null ? [] : filterEntries(paletteEntries, paletteQuery));
  /** Ouverte : par Ctrl+K (même sans résultat), ou par `/` avec au moins une entrée (le menu du TUI disparaît sinon). */
  const paletteOpen = $derived(paletteQuery !== null && (ctrlK !== null || paletteItems.length > 0));
  // Nouveau filtre : la sélection revient en tête.
  $effect(() => {
    void paletteQuery;
    paletteSel = 0;
  });

  function closePalette(): void {
    if (ctrlK) ctrlK = null;
    else slashDismissed = draft;
  }

  function movePalette(d: number): void {
    const n = paletteItems.length;
    if (n > 0) paletteSel = (paletteSel + d + n) % n;
  }

  /**
   * Choix d'une entrée. Entrée, comme le TUI : une commande sans argument
   * (`argument_hint` vide), ou dont le nom est déjà tapé en entier, part tout
   * de suite ; avec argument, `/nom ` est inséré pour le taper. Tab et clic insèrent toujours `/nom `. Après
   * Ctrl+K, le texte déjà tapé suit la commande (et rien ne part seul).
   */
  function choosePalette(i: number, how: "enter" | "tab" | "click"): void {
    const e = paletteItems[i];
    if (!e) return;
    // Second `/ameliorer` pendant un cycle : l'onglet qui le tient est affiché.
    if (e.name === IMPROVE_NAME && runningTab !== null) {
      ctrlK = null;
      slashDismissed = null;
      draft = "";
      showImproveTab(runningTab);
      return;
    }
    // Entrée locale indisponible : sa raison, rien n'est inséré ni envoyé.
    if (e.disabled) {
      ctrlK = null;
      slashDismissed = draft;
      showNotice(`/${e.name} indisponible : ${e.disabled}`);
      return;
    }
    const tail = ctrlKBase;
    ctrlK = null;
    slashDismissed = null;
    // Nom tapé en entier (`/model`) : Entrée l'envoie tel quel, comme sans palette.
    const typedInFull = paletteQuery === e.name;
    if (how === "enter" && (!e.argumentHint || typedInFull) && tail === "") {
      draft = "";
      void submit(`/${e.name}`);
      return;
    }
    draft = `/${e.name} ${tail}`;
    prompt?.focusEnd();
  }

  /** Retient les noms de `init` (skills, commandes) pour la palette. */
  function noteInit(batch: CoreEvent[]): void {
    for (const ev of batch) {
      if (ev.kind !== "init") continue;
      const add = [...ev.skills, ...ev.slash_commands].filter((n) => !initNames.includes(n));
      if (add.length > 0) initNames = [...initNames, ...new Set(add)];
    }
  }
  /** Message passager à droite au-dessus de la saisie (« Set model to … »). */
  let notice: string | null = $state(null);
  let noticeTimer: ReturnType<typeof setTimeout> | null = null;
  /** Interruption demandée, en attendant l'état `Interrupting` du cœur. */
  let interruptAsked = $state(false);

  const busy = $derived(
    store.status === "Requesting" || store.status === "Streaming" || store.status === "Interrupting",
  );
  // Toute nouvelle valeur du statut répond à la demande (`Interrupting`,
  // `Idle`…) : on ne garde pas le drapeau au-delà.
  $effect(() => {
    void store.status;
    interruptAsked = false;
  });
  let interruptTimer: ReturnType<typeof setTimeout> | null = null;

  const overlay: Overlay = $derived(paletteOpen ? "palette" : pickerOpen ? "picker" : null);

  function showNotice(text: string): void {
    notice = text;
    if (noticeTimer) clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => (notice = null), 4000);
  }

  /** Texte sélectionné dans la conversation ou dans la saisie. */
  function hasSelection(): boolean {
    if (prompt?.hasSelection()) return true;
    const s = window.getSelection();
    return !!s && !s.isCollapsed && s.toString().length > 0;
  }

  /** Palette (J10) : `/` en début de saisie, Ctrl+K. */
  function openPalette(via: "slash" | "ctrlK"): void {
    slashDismissed = null;
    if (via === "ctrlK") {
      if (!ctrlK) ctrlK = { base: draft.startsWith("/") ? "" : draft };
      pickerOpen = false;
      prompt?.focusEnd();
    }
  }

  // --- Carte de question (J8) -------------------------------------------------

  /**
   * Envoi d'une réponse ou d'un « ignorer ». La carte reste affichée jusqu'à
   * `question_closed` (émis par le cœur après l'écriture sur stdin) ; en cas
   * d'erreur, bandeau et carte de nouveau utilisable.
   */
  async function replyQuestion(kind: "answer" | "skip", send: (id: string) => Promise<void>): Promise<void> {
    const q = store.question;
    if (!q) return;
    try {
      await send(q.requestId);
    } catch (err) {
      if (isSendUncertain(err)) store.addBanner("Warn", "send_uncertain", sendUncertainText("réponse"));
      else store.addBanner("Error", kind === "answer" ? "answer_question" : "skip_question", describeError(err));
      // Même question : la carte repart de zéro (nouvel objet, même requête).
      if (store.questions.some((x) => x.requestId === q.requestId)) store.putQuestion({ ...q });
    }
  }

  function answer(answers: Record<string, Answer>): void {
    void replyQuestion("answer", (id) => backend.answer(id, answers));
  }

  /**
   * « Ignorer » (Échap, ou « Cancel » de la relecture) : `skip_question` avec
   * la raison `skipped` (`t10`), seulement si la carte est ignorable
   * (`can_skip` = capacité `ask_user_question_unanswered_v1` dans
   * `init.capabilities`) ; sinon rien (décision 13).
   */
  function skipQuestion(): void {
    if (!store.question?.canSkip) return;
    void replyQuestion("skip", (id) => backend.skip(id, "skipped"));
  }

  /**
   * « Chat about this ». Le TUI rend la main à la saisie pour en parler :
   * `skip_question` avec la raison `replied_in_chat` (`sdk.d.ts`, capacité
   * `ask_user_question_unanswered_v1`), puis focus dans la saisie. Sans la
   * capacité, l'entrée est grisée et inactive (aucune requête que le cœur
   * refuserait).
   */
  function chatAboutQuestion(): void {
    if (!store.question?.canSkip) return;
    void replyQuestion("skip", (id) => backend.skip(id, "replied_in_chat"));
  }

  async function doInterrupt(): Promise<void> {
    interruptAsked = true;
    // Le cœur abandonne après 5 s (`Timeout`) : au-delà, Échap ou Ctrl+C
    // peuvent redemander l'interruption même si aucun statut n'est arrivé.
    if (interruptTimer) clearTimeout(interruptTimer);
    interruptTimer = setTimeout(() => (interruptAsked = false), 6000);
    try {
      await backend.interrupt();
    } catch (err) {
      interruptAsked = false;
      store.addBanner("Error", "interrupt", describeError(err));
    }
  }

  function run(action: KeyAction): void {
    switch (action.type) {
      case "interrupt":
        void doInterrupt();
        break;
      case "clear":
        draft = "";
        keys.disarm();
        prompt?.resetHistory();
        break;
      case "closeOverlay":
        if (action.overlay === "picker") pickerOpen = false;
        else closePalette();
        prompt?.focus();
        break;
      case "skipQuestion":
        skipQuestion();
        break;
      case "openPalette":
        if (!store.question) openPalette("ctrlK");
        break;
      case "openModelPicker":
        if (store.question) break;
        if (tabKind === "improve") {
          showNotice("Pas de choix de modèle dans l'onglet d'amélioration");
          break;
        }
        pickerOpen = true;
        prompt?.focus();
        break;
      case "toggleVerbose":
        verbose = !verbose;
        break;
    }
  }

  function onWindowKey(e: KeyboardEvent) {
    // Aperçu global : Échap revient à l'onglet actif.
    if (overviewOpen && e.key === "Escape" && !e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey) {
      e.preventDefault();
      closeOverview();
      return;
    }
    // J20 : onglet « Orbe » affiché (décision 29). Échap ferme la fiche si
    // elle est ouverte, sinon rien (jamais d'interruption : la conversation
    // est cachée) ; Ctrl+C interrompt la conversation suivie si un tour est
    // en cours (sauf texte sélectionné : copie) ; Ctrl+K revient à la
    // conversation courante et y ouvre la palette. Les autres touches ne vont
    // ni à la saisie ni aux raccourcis de la conversation.
    if (orbActive && !overviewOpen) {
      const onlyCtrl = e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey;
      const letter = e.key.toLowerCase();
      if (e.key === "Escape" && !e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey) {
        if (orbSelected !== null) {
          e.preventDefault();
          orbSelected = null;
        }
        return;
      }
      if (onlyCtrl && (letter === "c" || e.code === "KeyC")) {
        if (hasSelection()) return;
        e.preventDefault();
        interruptOrbFollowed();
        return;
      }
      if (onlyCtrl && (letter === "k" || e.code === "KeyK")) {
        orbActive = false;
        // Suite : traitement ordinaire de Ctrl+K dans la conversation.
      } else return;
    }
    // J19 : touches d'un encart de formulaire ou de son agrandissement : à eux
    // (chiffres, flèches, saisie), sans raccourci de l'app ni saut vers la saisie.
    if (!e.ctrlKey && !e.altKey && !e.metaKey && e.target instanceof Element && e.target.closest("[data-form-encart], [data-testid='form-overlay']"))
      return;
    // J16 : confirmation de fermeture affichée : Échap vaut « Continuer »,
    // jamais une interruption de la session.
    if (tabKind === "improve" && confirmKey(e.key, closeConfirm) === "continue") {
      e.preventDefault();
      closeConfirm = false;
      prompt?.focus();
      return;
    }
    const action = keys.handle(keyInput(e), {
      hasSelection: hasSelection(),
      // La carte de question remplace la saisie : ni palette ni sélecteur.
      overlay: store.question ? null : overlay,
      question: store.question ? { canSkip: store.question.canSkip } : null,
      busy,
      interrupting: interruptAsked || store.status === "Interrupting",
      draft,
      now: performance.now(),
      selector: selectorOpen,
    });
    // Sélecteur de projet ou de session : ses touches lui reviennent, et
    // aucun raccourci (palette, vue détaillée, modèle) ne s'applique ;
    // `decide` les rend sans effet (`none`), le navigateur ne les reçoit pas.
    if (selectorOpen) {
      if (action.type === "none") e.preventDefault();
      return;
    }
    if (action.type === "pass") {
      // Carte de question : la frappe est à elle (chiffres, champ libre).
      if (store.question) {
        const inCard = e.target instanceof Element && e.target.closest('[data-testid="question-card"]') !== null;
        if (!inCard && e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) card?.focus();
        return;
      }
      // Une frappe ailleurs (conversation sélectionnée) va dans la saisie.
      const a = document.activeElement;
      const typing = e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey;
      if (typing && !verbose && !(a instanceof HTMLTextAreaElement || a instanceof HTMLInputElement)) prompt?.focus();
      return;
    }
    // La copie reste celle du navigateur.
    if (action.type === "copy") return;
    e.preventDefault();
    run(action);
  }

  // --- Envoi ----------------------------------------------------------------

  /** Messages envoyés depuis cette saisie (historique ↑↓), vidés à chaque changement de magasin. */
  const sent: string[] = [];

  /** Historique : messages du fil (reprise comprise), puis ceux envoyés ici. */
  function history(): string[] {
    const out: string[] = [];
    for (const r of store.rows) if (r.kind === "user") out.push(r.text);
    // Envoyés ici mais pas encore revenus en écho dans le fil.
    for (const s of sent) if (!out.includes(s)) out.push(s);
    return out;
  }

  async function applyModel(m: ModelInfo | string): Promise<void> {
    pickerOpen = false;
    const value = typeof m === "string" ? m : m.value;
    try {
      const resolved = await backend.setModel(value);
      // `init.model` du tour suivant fera foi ; affiché tout de suite.
      store.meta.model = resolved;
      const name = typeof m === "string" ? (store.meta.models.find((x) => x.value === m)?.display_name ?? m) : (m.display_name ?? m.value);
      showNotice(`Set model to ${name}`);
    } catch (err) {
      store.addBanner("Error", "set_model", describeError(err));
    }
  }

  /**
   * Valeur de `/model <valeur>` acceptée : un modèle annoncé par `ready`
   * (`value` ou `resolved`), sinon un identifiant strict (pas de `-` en tête,
   * pas d'espace ni de caractère de contrôle ; le cœur refuse aussi ces cas).
   */
  function validModel(v: string): boolean {
    if (store.meta.models.some((m) => m.value === v || m.resolved === v)) return true;
    return /^[A-Za-z0-9][A-Za-z0-9._:[\]@-]{0,99}$/.test(v);
  }

  async function submit(text: string) {
    keys.disarm();
    const trimmed = text.trim();
    // J14 : entrées locales de l'auto-amélioration (jamais envoyées au CLI).
    const improve = /^\/ameliorer(?:\s+([\s\S]*))?$/.exec(trimmed);
    if (improve) {
      void startImprove((improve[1] ?? "").trim());
      return;
    }
    if (/^\/revenir-version\s*$/.test(trimmed)) {
      draft = "";
      void rollbackUi();
      return;
    }
    // J18 : `/rc` active ou coupe l'accès mobile de l'onglet.
    if (/^\/rc\s*$/.test(trimmed)) {
      draft = "";
      void toggleRemote();
      return;
    }
    // Onglet d'amélioration : le message va à la session dédiée (`improve_send`).
    if (tabKind === "improve") {
      if (/^\/model(?:\s|$)/.test(trimmed)) {
        showNotice("Pas de choix de modèle dans l'onglet d'amélioration");
        return;
      }
      const blocked = sendBlocked(activeImprove);
      if (blocked) {
        showNotice(`Envoi impossible : ${blocked}`);
        return;
      }
    }
    // `/model` : sélecteur de modèle (le CLI en stream-json ne l'ouvre pas).
    const model = tabKind === "improve" ? null : /^\/model(?:\s+(\S+))?\s*$/.exec(trimmed);
    if (model) {
      draft = "";
      if (model[1]) {
        if (validModel(model[1])) void applyModel(model[1]);
        else showNotice(`Invalid model: ${model[1]}`);
      }
      else pickerOpen = true;
      return;
    }
    draft = "";
    sent.push(trimmed);
    saveUi();
    // Envoyer un message ramène en bas, comme le terminal.
    conversation?.scrollToBottom();
    try {
      await backend.send(trimmed);
    } catch (err) {
      // Remise inconnue (hôte coupé pendant l'envoi) : avertissement
      // distinct, pour ne pas renvoyer le message à l'aveugle.
      if (isSendUncertain(err)) store.addBanner("Warn", "send_uncertain", sendUncertainText("message"));
      else store.addBanner("Error", "send", describeError(err));
    }
  }

  // --- Latence d'un token -----------------------------------------------------

  // Latence d'un token : de `t` (lecture de la ligne) à la peinture, pour
  // chaque `text_delta`. Le message posté depuis l'image où le lot est
  // appliqué s'exécute après la peinture de cette image.
  const latencies: number[] = [];
  let p50 = $state("–");
  let p95 = $state("–");
  const afterPaint = new MessageChannel();
  afterPaint.port1.onmessage = () => {
    const now = performance.timeOrigin + performance.now();
    const ts = paintQueue.shift();
    if (ts === undefined) return;
    for (const t of ts) latencies.push(now - t);
    if (latencies.length > 5000) latencies.splice(0, latencies.length - 5000);
  };
  const paintQueue: number[][] = [];

  function pct(xs: number[], p: number): number {
    const s = [...xs].sort((a, b) => a - b);
    return s[Math.min(s.length - 1, Math.floor((p / 100) * s.length))];
  }

  // Mise à jour du pied une fois par seconde, pas à chaque token.
  onMount(() => {
    const id = setInterval(() => {
      if (latencies.length === 0) return;
      p50 = pct(latencies, 50).toFixed(0);
      p95 = pct(latencies, 95).toFixed(0);
    }, 1000);
    return () => clearInterval(id);
  });

  let mockReady = $state(false);
  const ready = $derived(mockReady || session !== null || tabKind === "improve");
  /** Onglet d'amélioration : raison pour laquelle on ne peut pas écrire à la session, ou `null`. */
  const improveBlocked = $derived(tabKind === "improve" ? sendBlocked(activeImprove) : null);
  /** Texte d'invite tant qu'aucun message n'a été envoyé (`01`). */
  const placeholder = $derived(
    tabKind === "improve"
      ? (improveBlocked ?? "Écrire à la session d'amélioration (préciser, corriger)")
      : !ready
        ? "session non démarrée"
        : store.rows.some((r) => r.kind === "user")
          ? ""
          : 'Try "how do I log an error?"',
  );

  $effect(() => {
    if (ready) prompt?.focus();
  });

  // --- Mode simulé ------------------------------------------------------------

  /** Modèles annoncés en mode simulé (ceux de `t11`, abrégés) quand `ready` n'en donne pas. */
  const MOCK_MODELS: ModelInfo[] = [
    { value: "default", resolved: "claude-opus-5-5", display_name: "Default (recommended)" },
    { value: "sonnet", resolved: "claude-sonnet-5-5", display_name: "Sonnet 5.5" },
    { value: "haiku", resolved: "claude-haiku-5-5", display_name: "Haiku 5.5" },
  ];

  /**
   * Cœur simulé pour la saisie : `mock.ts` ne connaît ni `interrupt` ni
   * `set_model`. Ses lots passent par ce filtre, qui renumérote `seq` et
   * imite le cœur Rust sur `t6` (interruption : `Interrupting`, bloc figé,
   * `user_message Interrupted`, `turn_result aborted_streaming`, `Idle`) et
   * `t5` (`init` à chaque tour, avec le modèle choisi).
   */
  function mockBackend(m: MockCore, firstSeq = 0): { backend: Backend; filter: (b: CoreEvent[]) => void } {
    let seq = firstSeq;
    let model = "claude-opus-5-5";
    let init: Extract<CoreEvent, { kind: "init" }> | null = null;
    let aborting = false;
    const make = (body: Record<string, unknown>): CoreEvent =>
      ({ ...body, seq: 0, t: performance.timeOrigin + performance.now(), session: "mock-1" }) as unknown as CoreEvent;

    const filter = (batch: CoreEvent[]) => {
      const out: CoreEvent[] = [];
      for (const ev of batch) {
        let e = ev;
        if (e.kind === "ready" && e.models.length === 0) e = { ...e, models: MOCK_MODELS };
        if (e.kind === "init") {
          init = e;
          model = e.model ?? model;
        }
        if (e.kind === "turn_result" && aborting) {
          out.push(make({ kind: "user_message", thread: "main", uuid: null, text: "[Request interrupted by user]", origin: "Interrupted" }));
          e = { ...e, subtype: "error_during_execution", is_error: true, terminal_reason: "aborted_streaming", result: null };
        }
        if (e.kind === "status" && e.state === "Idle") aborting = false;
        out.push(e);
        // Le CLI renvoie `system/init` à chaque tour, avec le modèle en cours.
        if (e.kind === "status" && e.state === "Requesting" && init) out.push(make({ ...init, kind: "init", model }));
      }
      for (const e of out) (e as { seq: number }).seq = seq++;
      store.push(out);
    };

    return {
      filter,
      backend: {
        send: async (text) => {
          m.send(text);
        },
        interrupt: async () => {
          if (!m.streaming) return;
          aborting = true;
          filter([make({ kind: "status", state: "Interrupting" })]);
          // Délai de la réponse du CLI (≈ 100 ms dans `t6`).
          setTimeout(() => m.stopStream(), 100);
        },
        setModel: async (value) => {
          const known = store.meta.models.find((x) => x.value === value);
          model = known?.resolved ?? value;
          return model;
        },
        answer: async (requestId, answers) => m.answerQuestion(requestId, answers),
        skip: async (requestId, reason) => m.skipQuestion(requestId, reason),
        answerForm: async (formId, answer) => m.answerForm(formId, answer),
        resendForm: async (formId) => m.resendForm(formId),
      },
    };
  }

  /** Commandes demandées au cœur simulé (vérifiées par les tests e2e). */
  const mockCalls: { cmd: string; args: unknown }[] = [];

  /**
   * Mode simulé. Sans `attached`, nouvelle session `MockCore` ; avec, la
   * session rattachée (journal déjà rejoué dans `store`) continue : rien
   * n'est réémis et la numérotation reprend après son dernier `seq`.
   */
  async function startMock(attached: SessionResync | null = null) {
    const { MockCore, mockOptionsFromUrl } = await import("./lib/core/mock");
    const opts = mockOptionsFromUrl(location.search) ?? { name: "demo", rows: 60 };
    mock = new MockCore(attached ? { ...opts, rows: 0 } : opts);
    cwd = attached ? attached.cwd : `simulé : ${opts.name}`;
    const mb = mockBackend(mock, attached ? store.lastSeq + 1 : 0);
    backend = {
      send: (t) => (mockCalls.push({ cmd: "send_message", args: { text: t } }), mb.backend.send(t)),
      interrupt: () => (mockCalls.push({ cmd: "interrupt", args: { cancel_queued: false } }), mb.backend.interrupt()),
      setModel: (v) => (mockCalls.push({ cmd: "set_model", args: { model: v } }), mb.backend.setModel(v)),
      answer: (id, answers) => (
        mockCalls.push({ cmd: "answer_question", args: { request_id: id, answers, response: null } }),
        mb.backend.answer(id, answers)
      ),
      skip: (id, reason) => (
        mockCalls.push({ cmd: "skip_question", args: { request_id: id, reason } }), mb.backend.skip(id, reason)
      ),
      answerForm: (id, answer) => (
        mockCalls.push({ cmd: "answer_form", args: { form_id: id, answer } }), mb.backend.answerForm(id, answer)
      ),
      resendForm: (id) => (mockCalls.push({ cmd: "form_resend", args: { form_id: id } }), mb.backend.resendForm(id)),
    };
    if (attached) mock.attach(mb.filter);
    else mock.start(mb.filter);
    mockReady = true;
    // Points d'accès des mesures e2e (mode simulé seulement).
    (window as unknown as Record<string, unknown>).__orch = {
      store,
      mock,
      conversation: () => conversation,
      latencies,
      calls: mockCalls,
      keys,
      selfUpdate: () => mockSelfUpdate,
      router: () => router,
      uiInfo: () => uiInfo,
      saveUi,
      // J16 : onglet actif (genre, amélioration, état) et magasin affiché.
      improveTab: () => ({ kind: tabKind, id: improveId, status: activeImprove, store }),
      // J17 : état que le redémarrage confierait au cœur maintenant.
      restartState,
      // J18 : pont de l'onglet actif, bulle ouverte, table de reconnexion.
      remote: () => ({ bridge: store.bridge, open: remoteOpen, available: store.remoteAvailable, table: loadRemoteTable() }),
      // J20 : onglet « Orbe » (ouvert, affiché, fiche), nœuds suivis, sélection sans WebGL.
      orb: () => ({
        open: orbOpen,
        active: orbActive,
        selected: orbSelected,
        followed: orbFollowed?.id ?? null,
        nodes: orbFollowed?.graph?.log.snapshot().nodes ?? [],
        select: orbSelect,
        loadTimes: orbLoadTimes(),
      }),
    };
  }

  // --- Rattachement, signal « prêt » et auto-amélioration (J14) ----------------

  /** Commandes d'auto-amélioration, réelles ou simulées (choisies au montage). */
  let selfUpdate: SelfUpdateApi | null = $state.raw(null);
  let mockSelfUpdate: MockSelfUpdate | null = null;
  /** Sessions rattachées au montage, et celles apparues ensuite sur le même canal. */
  let router: SessionRouter | null = null;
  /** Réponse de `get_ui_info` (`null` : pas encore lue, ou commande en échec). */
  let uiInfo = $state<UiInfo | null>(null);
  let uiInfoError: string | null = $state(null);
  /** Hash et empreinte du contrat de cette interface (`define` de `vite.config.ts`). */
  const UI_HASH = typeof __UI_HASH__ === "string" ? __UI_HASH__ : "dev";
  const CONTRACT = typeof __CONTRACT__ === "string" ? __CONTRACT__ : null;

  const improveRunning = $derived.by(() => {
    const st = improveLive ?? uiInfo?.improve ?? null;
    return st !== null && !isFinal(st.step);
  });

  /** Raison pour laquelle `/ameliorer` est grisé, ou `null`. */
  const improveDisabled = $derived.by((): string | null => {
    if (!selfUpdate) return "interface en cours de démarrage";
    if (!uiInfo) return uiInfoError ? `état inconnu (${uiInfoError})` : "état du clone en cours de lecture";
    const r = uiInfo.repo;
    if (r.state === "disabled") return r.reason;
    if (r.state === "cloning") return `clonage du dépôt en cours (${r.path})`;
    if (improveRunning) return "une amélioration est déjà en cours";
    return null;
  });

  /** Raison pour laquelle `/revenir-version` est grisé, ou `null`. */
  const rollbackDisabled = $derived.by((): string | null => {
    if (!selfUpdate) return "interface en cours de démarrage";
    if (!uiInfo) return uiInfoError ? `état inconnu (${uiInfoError})` : "état de l'interface en cours de lecture";
    // Pendant un cycle (bascule comprise), le retour arrière croiserait la bascule.
    if (improveRunning || runningTab !== null) return "une amélioration est en cours";
    if (uiInfo.source === "embedded" && !uiInfo.previous_hash) return "interface embarquée, aucune version précédente";
    return null;
  });

  async function refreshUiInfo(): Promise<void> {
    const su = selfUpdate;
    if (!su) return;
    try {
      const info = await su.getUiInfo();
      uiInfo = info ?? null;
      uiInfoError = info ? null : "réponse vide";
      // L'événement global survit au rechargement, pas l'état de la page.
      if (info?.improve) noteImprove(info.improve);
    } catch (err) {
      uiInfoError = describeError(err);
    }
  }

  // Clone de l'app en préparation au montage (premier lancement : clonage en
  // tâche de fond côté cœur) : état relu toutes les 2 s jusqu'à son issue,
  // pour dégriser `/ameliorer` sans recharger.
  $effect(() => {
    const state = uiInfo?.repo.state;
    if (state !== "cloning" && state !== "unknown") return;
    const timer = setInterval(() => void refreshUiInfo(), 2000);
    return () => clearInterval(timer);
  });

  // --- J17 : compilation du cœur et redémarrage --------------------------------

  /**
   * Relecture de `core_update` (le cœur n'émet pas d'événement pour lui) :
   * réarmée après chaque relecture, réussie ou non (`coreTicks`).
   */
  let coreTicks = $state(0);
  /** Début d'une relance requise sans compilation annoncée (`idle`), ou `null`. */
  let coreIdleSince: number | null = $state(null);
  /** Relance requise, compilation jamais annoncée en 10 min : relecture arrêtée. */
  let coreStalled = $state(false);
  /** Horloge des durées affichées (compilation, attente du repos). */
  let now = $state(Date.now());
  /** Commande de redémarrage en cours, et l'échec de la dernière. */
  let corePending = $state(false);
  let coreError: string | null = $state(null);
  /** JSON du dernier `RestartState` confié au cœur (rafraîchi pendant l'attente du repos). */
  let lastPrepared: string | null = null;
  /** Redémarrage simulé lancé : la page ne réécrit plus son état en partant. */
  let restarting = false;

  /** Conversations pas encore au repos (attente du repli), d'après leurs magasins. */
  const busySessions = $derived.by(
    () =>
      [
        ...(tabKind === "conversation" ? [store] : []),
        ...tabs.filter((t) => t.id !== activeTab && t.kind === "conversation").map((t) => t.store),
      ].filter((s) => isBusy(s)).length,
  );
  const coreView = $derived(coreStalled ? coreStalledView() : coreUpdateView(uiInfo?.core_update, now, busySessions));

  $effect(() => {
    if (!needsClock(uiInfo?.core_update)) return;
    now = Date.now();
    const t = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(t);
  });

  $effect(() => {
    void coreTicks;
    const s = uiInfo?.core_update;
    const rr = uiInfo?.restart_required ?? null;
    const idleWait = s?.state === "idle" && rr !== null;
    // Compteur du temps sans compilation annoncée (remis à zéro dès qu'elle l'est).
    if (!idleWait) {
      if (coreIdleSince !== null) coreIdleSince = null;
      if (coreStalled) coreStalled = false;
    } else if (coreIdleSince === null) coreIdleSince = Date.now();
    const waited = idleWait && coreIdleSince !== null ? Date.now() - coreIdleSince : 0;
    const delay = corePollDelay(s, rr, waited);
    if (delay === null) {
      if (idleWait && !coreStalled) coreStalled = true;
      return;
    }
    const t = setTimeout(() => void tickCore(), delay);
    return () => clearTimeout(t);
  });

  /** Clé du `sessionStorage` : JSON du dernier état confié au cœur (survit au rechargement de la page). */
  const PREPARED_KEY = "orchestrator.restart.prepared.v1";
  function readPrepared(): string | null {
    try {
      return sessionStorage.getItem(PREPARED_KEY);
    } catch {
      return null;
    }
  }
  function notePrepared(json: string): void {
    lastPrepared = json;
    try {
      sessionStorage.setItem(PREPARED_KEY, json);
    } catch {
      // Stockage refusé : comparaison à la page seulement.
    }
  }

  /**
   * Relecture de `core_update`, réarmée même en cas d'échec ; pendant
   * l'attente du repos, l'état confié au cœur est remplacé s'il a changé
   * (saisies tapées entre-temps) : c'est lui que la nouvelle app rouvrira.
   * Page rechargée pendant l'attente : comparaison au dernier état confié
   * (`sessionStorage`), sinon à l'état de la page à la première relecture.
   */
  async function tickCore(): Promise<void> {
    try {
      await refreshUiInfo();
      const su = selfUpdate;
      if (!su || uiInfo?.core_update.state !== "waiting_idle") return;
      const json = JSON.stringify(restartState());
      const prev = lastPrepared ?? readPrepared();
      if (prev === null) {
        // Rien de connu : la référence est l'état de maintenant.
        lastPrepared = json;
        return;
      }
      if (json === prev) {
        lastPrepared = prev;
        return;
      }
      try {
        await su.prepareRestart(JSON.parse(json) as RestartState);
        notePrepared(json);
      } catch (err) {
        console.warn("prepare_restart", describeError(err));
      }
    } finally {
      coreTicks++;
    }
  }

  /** `RestartState` de la barre d'onglets (ordre, sessions, saisies, historique ↑↓, onglet actif). */
  function restartState(): RestartState {
    const current = captureTab();
    const all = tabs.map((x) => (x.id === current.id ? current : x));
    return buildRestartState(
      all.map((t) => ({
        id: t.id,
        kind: t.kind,
        session: t.session ?? (mockMode && t.mockReady ? "mock-1" : null),
        // Reprise pas encore confirmée (`init` pas arrivé) ou en échec : la
        // conversation visée reste celle de l'onglet.
        cliSessionId: t.store.cliSessionId ?? t.startFailed?.resumeId ?? null,
        cwd: t.phase === "projects" ? null : t.phase === "sessions" ? t.projectPath : (t.store.meta.cwd ?? t.cwd),
        draft: t.draft,
        sent: t.sent,
      })),
      activeTab,
      lastConversationTab,
      restartUiJson({
        verbose: current.verbose,
        agentsDoneOpen,
        agentsWaitingOpen,
        agentsRunningOpen,
        agentsOpen: [...current.agentsOpen],
        improveDismissed,
      }),
    );
  }

  /** Bouton de la ligne d'état : redémarrer (au repos, ou forcé), ou relancer la compilation. */
  async function onCoreAction(kind: RestartAction): Promise<void> {
    const su = selfUpdate;
    if (!su || corePending) return;
    coreError = null;
    if (kind !== "retry" && (improveRunning || runningTab !== null)) {
      coreError = "redémarrage impossible pendant une amélioration en cours";
      return;
    }
    corePending = true;
    try {
      let next: CoreUpdateStatus;
      const force = forceOf(kind);
      if (force === null) next = await su.coreBuildRetry();
      else {
        const st = restartState();
        await su.prepareRestart(st);
        notePrepared(JSON.stringify(st));
        next = await su.restartNow(force);
      }
      if (next && uiInfo) uiInfo = { ...uiInfo, core_update: next };
    } catch (err) {
      coreError = `${kind === "retry" ? "Réessayer" : "Redémarrer"} : ${describeError(err)}`;
      void refreshUiInfo();
    } finally {
      corePending = false;
    }
  }

  // --- J17 : bandeaux de l'hôte des sessions -----------------------------------

  /** Signal de l'hôte simulé (`?host=`), à défaut des `notice` `host.*` du cœur. */
  let mockHost: "stopped" | "incompatible" | null = $state(null);
  /** Signaux déjà traités (« Reprendre », ou fermés). */
  let hostDismissed: string[] = $state([]);

  /**
   * Bandeau de l'hôte : `notice` `host.*` d'une conversation, sinon l'état de
   * `UiInfo.host` (même sans session ouverte ; caché si un bandeau du même
   * genre a été fermé), ou le simulé.
   */
  const hostShown = $derived.by((): (HostBanner & { key: string }) | null => {
    const stores = [store, ...tabs.filter((t) => t.id !== activeTab).map((t) => t.store)];
    for (const s of stores)
      for (const b of s.banners) {
        const kind = hostNoticeKind(b.code);
        if (!kind) continue;
        const key = `${b.code}:${b.seq}:${b.message}`;
        if (hostDismissed.includes(key)) continue;
        const detail = typeof b.detail === "string" ? b.detail : null;
        return { ...hostBanner(kind, detail, kind === "unavailable" && b.level === "Error"), key };
      }
    const info = hostStateBanner(uiInfo?.host);
    if (info && !hostDismissed.includes(info.key) && !hostDismissed.includes(`kind:${info.kind}`)) return info;
    if (mockHost && !hostDismissed.includes(`mock:${mockHost}`)) return { ...hostBanner(mockHost), key: `mock:${mockHost}` };
    return null;
  });

  /** Ferme le bandeau de l'hôte (et ceux du même genre tirés de `UiInfo.host`). */
  function dismissHost(hb: HostBanner & { key: string }): void {
    hostDismissed = [...hostDismissed, hb.key, `kind:${hb.kind}`];
  }

  // Hôte en cours de connexion au démarrage : état relu toutes les 2 s
  // jusqu'à l'issue (bandeau « injoignable » ou « incompatible » sans session).
  $effect(() => {
    if (uiInfo?.host?.state !== "connecting") return;
    const timer = setInterval(() => void refreshUiInfo(), 2000);
    return () => clearInterval(timer);
  });

  /** Magasins dont l'interface a arrêté la session exprès (pas des victimes de l'hôte). */
  const stoppedStores = new WeakSet<SessionStore>();
  /** Onglets dont la reprise est en cours (« Reprendre » cliqué deux fois). */
  const resumingTabs = new Set<number>();
  /** « Reprendre » en cours : bouton grisé. */
  let hostResuming = $state(false);

  /**
   * « Reprendre » après l'arrêt de l'hôte : seules les conversations dont le
   * magasin n'est plus vivant (`Exited`, sauf arrêt voulu) sont reprises par
   * `--resume` dans leur onglet (saisie gardée) ; les autres ne sont pas
   * touchées. Le bandeau se ferme ; un second clic ne relance rien.
   */
  function resumeAfterHostStop(key: string): void {
    if (hostResuming || hostDismissed.includes(key)) return;
    hostResuming = true;
    // `kind:stopped` : l'état « perdu » de `UiInfo.host`, relu plus tard,
    // ne rouvre pas le bandeau (la reprise reconnecte l'hôte).
    hostDismissed = [...hostDismissed, key, "kind:stopped"];
    const current = captureTab();
    const all = tabs.map((x) => (x.id === current.id ? current : x));
    const targets = hostResumeTargets(
      all.map((t) => ({
        id: t.id,
        kind: t.kind,
        sessionId: t.store.meta.sessionId,
        cwd: t.store.meta.cwd ?? (t.cwd || null),
        status: t.store.status,
        stoppedByUser: stoppedStores.has(t.store),
        resuming: resumingTabs.has(t.id),
      })),
    );
    const runs = targets.map(async (x) => {
      resumingTabs.add(x.id);
      try {
        if (mockMode) mockCalls.push({ cmd: "host_resume", args: { tab: x.id, session_id: x.sessionId, cwd: x.cwd } });
        else await resumeTab(x.id, x.cwd, x.sessionId);
      } finally {
        resumingTabs.delete(x.id);
      }
    });
    void Promise.allSettled(runs).then(() => (hostResuming = false));
  }

  /**
   * Reprise `--resume` dans l'onglet `tabId` (actif ou rangé), sur un magasin
   * neuf, sans toucher à sa saisie ni à son historique ↑↓.
   */
  async function resumeTab(tabId: number, path: string, id: string): Promise<void> {
    const s = newStore();
    setGraphCwd(s, path);
    const old = tabId === activeTab ? session : (tabs.find((t) => t.id === tabId)?.session ?? null);
    const oldStore = tabId === activeTab ? store : tabs.find((t) => t.id === tabId)?.store;
    if (oldStore) {
      stoppedStores.add(oldStore);
      disposeGraph(oldStore);
    }
    if (tabId === activeTab) {
      store = s;
      session = null;
      startError = null;
      startFailed = null;
    } else tabs = tabs.map((t) => (t.id === tabId ? { ...t, store: s, session: null, startError: null, startFailed: null } : t));
    try {
      s.resumedFrom = id;
      const { started } = await resumeSession({ startSession, stopSession }, { current: old, cwd: path, sessionId: id, store: s });
      if (s.status !== "Exited") {
        updateTabOf(s, { session: started.session });
        void reattachRemote(s, started.session, id);
      }
    } catch (err) {
      updateTabOf(s, { startError: describeError(err), startFailed: failure(err, path, id) });
    }
  }

  // --- J17 : restauration des onglets après un redémarrage -----------------------

  /** `LaunchInfo.restored` déjà appliqué dans ce processus (un rechargement ne le rejoue pas). */
  function restoredApplied(): boolean {
    try {
      return sessionStorage.getItem(RESTORED_APPLIED_KEY) !== null;
    } catch {
      return false;
    }
  }

  function markRestoredApplied(): void {
    try {
      sessionStorage.setItem(RESTORED_APPLIED_KEY, "1");
    } catch {
      // Stockage refusé : un rechargement rouvrirait le même état, sans perte.
    }
  }

  /**
   * Rouvre les onglets de `restored` dans leur ordre, active le bon, remet
   * saisies et historique ↑↓ (au lieu de l'ordre du démarrage). Les sessions
   * rattachées (ou reprises par le nouvel hôte) retrouvent leur onglet ; les
   * autres sont reprises par `--resume` (mode simulé : bouton « Réessayer ») ;
   * un onglet sans session rouvre le sélecteur. Les sessions vivantes absentes
   * de l'état suivent, à la fin. Rend vrai si des onglets ont été posés.
   */
  function applyRestored(restored: RestartState, live: SessionResync[], r: SessionRouter, resumeDead = true): boolean {
    const plan = planRestore(restored, live);
    if (plan.tabs.length === 0) return false;
    const current = captureTab();
    const pool = tabs.map((x) => (x.id === current.id ? current : x));
    const keyOf = (t: Tab) => t.session ?? (mockMode && t.mockReady ? "mock-1" : null);
    const used = new Set<number>();
    const toResume: { id: number; cwd: string; sessionId: string }[] = [];
    const ordered: Tab[] = plan.tabs.map((p) => {
      if (p.live !== null) {
        const have = pool.find((t) => !used.has(t.id) && t.kind === "conversation" && keyOf(t) === p.live);
        if (have) {
          used.add(have.id);
          return { ...have, draft: p.draft, sent: [...p.sent] };
        }
        const s = r.get(p.live) ?? newStore();
        const info = r.info.get(p.live);
        const cwd = info?.cwd ?? p.cwd ?? "";
        // J20 : cwd du flux de l'orbe (chemins absolus de la fiche : boutons
        // éditeur et Explorateur actifs).
        setGraphCwd(s, cwd);
        return blankTab(nextTabId++, {
          store: s,
          session: p.live,
          phase: "start",
          cwd,
          draft: p.draft,
          sent: [...p.sent],
        });
      }
      if (p.resume) {
        const t = blankTab(nextTabId++, { phase: "start", cwd: p.resume.cwd, draft: p.draft, sent: [...p.sent] });
        // Mode simulé, ou page rechargée (décision 25) : pas de reprise
        // automatique, « Réessayer » la lance.
        if (mockMode || !resumeDead)
          t.startFailed = { path: p.resume.cwd, resumeId: p.resume.sessionId };
        else toResume.push({ id: t.id, cwd: p.resume.cwd, sessionId: p.resume.sessionId });
        return t;
      }
      return blankTab(nextTabId++, {
        phase: p.cwd ? "sessions" : "projects",
        projectPath: p.cwd,
        draft: p.draft,
        sent: [...p.sent],
      });
    });
    // Sessions vivantes hors de l'état rendu (et l'onglet de démarrage s'il porte une session) : à la fin.
    // Une session sortie (onglet de démarrage qui l'a adoptée) ne fait pas un onglet de plus.
    const running = new Set(live.filter((x) => x.running).map((x) => x.session));
    if (mockMode && !live.some((x) => x.session === "mock-1")) running.add("mock-1");
    const rest = pool.filter((t) => {
      if (used.has(t.id)) return false;
      if (t.kind === "improve") return true;
      const k = keyOf(t);
      return k !== null && running.has(k);
    });
    const all = [...ordered, ...rest];
    const target = ordered[plan.active] ?? ordered[0];
    tabs = all;
    loadTab(target);
    const ui = parseRestartUi(restored.ui);
    if (ui) {
      verbose = ui.verbose;
      agentsOpen = ui.agentsOpen;
      agentsDoneOpen = ui.agentsDoneOpen;
      agentsWaitingOpen = ui.agentsWaitingOpen;
      agentsRunningOpen = ui.agentsRunningOpen;
      improveDismissed = ui.improveDismissed ?? improveDismissed;
    }
    for (const x of toResume) void resumeTab(x.id, x.cwd, x.sessionId);
    return true;
  }

  async function startImprove(request: string): Promise<void> {
    if (!request) {
      draft = "/ameliorer ";
      showNotice("Usage : /ameliorer <demande>");
      prompt?.focusEnd();
      return;
    }
    // Un seul cycle à la fois : un second `/ameliorer` affiche l'onglet qui le tient.
    if (runningTab !== null) {
      draft = "";
      showImproveTab(runningTab);
      return;
    }
    const su = selfUpdate;
    // Cycle en cours sans onglet (rechargé pendant la préparation) : son onglet est ouvert.
    const live = improveLive ?? uiInfo?.improve ?? null;
    if (live && !isFinal(live.step) && live.id === improveDismissed) {
      // Onglet abandonné, état final pas encore reçu : il n'est pas rouvert.
      showNotice(CANCELLING_TEXT);
      return;
    }
    if (su && live && !isFinal(live.step)) {
      draft = "";
      openImproveTab(live, true);
      showNotice("Une amélioration est déjà en cours : son onglet est affiché");
      return;
    }
    if (improveDisabled || !su) {
      showNotice(`/ameliorer indisponible : ${improveDisabled ?? "interface en cours de démarrage"}`);
      return;
    }
    draft = "";
    const from = store;
    try {
      const st = await su.improveStart(request);
      improveDismissed = null;
      noteImprove(st);
      if (uiInfo) uiInfo = { ...uiInfo, improve: st };
      openImproveTab(st, true);
    } catch (err) {
      from.addBanner("Error", "improve_start", `/ameliorer : ${describeError(err)}`);
      void refreshUiInfo();
    }
  }

  /** Affiche l'onglet d'amélioration `id` (un second `/ameliorer` pendant un cycle). */
  function showImproveTab(id: number): void {
    selectTab(id);
    showNotice("Une amélioration est déjà en cours : son onglet est affiché");
  }

  /** Commandes de la saisie d'un onglet d'amélioration : vers la session dédiée du cycle `id`. */
  function improveBackend(id: string): Backend {
    const su = () => {
      if (!selfUpdate) throw new Error("interface en cours de démarrage");
      return selfUpdate;
    };
    const refused = async (): Promise<never> => {
      throw new Error("pas de modèle ni de question dans l'onglet d'amélioration");
    };
    return {
      send: (text) => su().improveSend(id, text),
      interrupt: async () => {
        if (canInterrupt(statusOf(id))) await su().improveInterrupt(id);
      },
      setModel: refused,
      answer: refused,
      skip: refused,
      // Pas de formulaire dans la session d'amélioration (décision 27, choix 9).
      answerForm: refused,
      resendForm: refused,
    };
  }

  /** Magasin vide de la conversation d'une amélioration (le routeur le prend au premier événement). */
  function improveStore(): SessionStore {
    return new SessionStore(undefined, "improve");
  }

  /** Onglet (actif ou rangé) de l'amélioration `id`, ou `null`. */
  function improveTabOf(id: string): { id: number; store: SessionStore } | null {
    if (tabKind === "improve" && improveId === id) return { id: activeTab, store };
    const t = tabs.find((x) => x.kind === "improve" && x.improveId === id);
    return t ? { id: t.id, store: t.store } : null;
  }

  /**
   * Ouvre l'onglet de l'amélioration `st` (actif si `activate`), ou rend
   * celui qui existe déjà. Le magasin est celui que le routeur a déjà créé
   * pour sa session, sinon un magasin vide, que le routeur prendra.
   */
  function openImproveTab(st: ImproveStatus, activate: boolean): number {
    const have = improveTabOf(st.id);
    if (have) {
      if (activate) selectTab(have.id);
      return have.id;
    }
    const s = (st.session !== null ? router?.get(st.session) : undefined) ?? improveStore();
    const t = blankTab(nextTabId++, {
      kind: "improve",
      improveId: st.id,
      store: s,
      session: st.session,
      backend: improveBackend(st.id),
      phase: "start",
      cwd: s.meta.cwd ?? "",
    });
    if (activate) {
      const current = captureTab();
      tabs = [...tabs.map((x) => (x.id === current.id ? current : x)), t];
      loadTab(t);
    } else tabs = [...tabs, t];
    return t.id;
  }

  /** Ligne d'envoi GitHub déjà écrite dans le fil de chaque amélioration. */
  const pushShown = new Map<string, string>();
  /** J17 : ligne de l'envoi de `main` déjà écrite dans le fil de chaque amélioration. */
  const mainShown = new Map<string, string>();
  /** Améliorations abandonnées à la fermeture de leur onglet : `improve_dismiss` à leur état final. */
  const dismissWhenFinal = new Set<string>();

  /**
   * Nouvel état d'une amélioration (événement global, `get_ui_info`, ou
   * réponse de `improve_start`) : badge de son onglet, magasin de sa
   * session, ligne d'envoi dans son fil, fermeture différée.
   */
  function noteImprove(st: ImproveStatus): void {
    if (!isNewer(st, improveById[st.id] ?? null)) return;
    improveById = { ...improveById, [st.id]: st };
    if (isNewer(st, improveLive)) improveLive = st;
    const tab = improveTabOf(st.id);
    if (tab) {
      // La session apparaît après l'onglet : son magasin (déjà créé par le
      // routeur si des événements sont arrivés avant l'état) devient celui de l'onglet.
      const rs = st.session !== null ? router?.get(st.session) : undefined;
      if (rs && rs !== tab.store) {
        if (tab.id === activeTab) store = rs;
        else tabs = tabs.map((x) => (x.id === tab.id ? { ...x, store: rs } : x));
      }
      if (tab.id === activeTab) session = st.session;
      else tabs = tabs.map((x) => (x.id === tab.id ? { ...x, session: st.session } : x));
      const line = pushLine(st, pushShown.get(st.id) ?? null);
      if (line) {
        pushShown.set(st.id, line);
        (rs ?? tab.store).addPlain(line);
      }
      // J17 : issue de l'envoi de `main`, juste après la ligne de la branche.
      const mainLine = mainPushLine(st, mainShown.get(st.id) ?? null);
      if (mainLine) {
        mainShown.set(st.id, mainLine);
        (rs ?? tab.store).addPlain(mainLine);
      }
    } else if (booted && !isFinal(st.step) && st.id !== improveDismissed) {
      // Cycle lancé ailleurs, ou rechargé avant sa session : son onglet, sans le rendre actif.
      openImproveTab(st, false);
    }
    if (isFinal(st.step) && dismissWhenFinal.delete(st.id)) void selfUpdate?.improveDismiss(st.id).catch(() => {});
  }

  function onImproveStatus(st: ImproveStatus): void {
    noteImprove(st);
    if (isFinal(st.step)) void refreshUiInfo();
  }

  /** Clone du dépôt (texte « relance requise » de la barre de l'onglet d'amélioration). */
  const repoPath = $derived(
    uiInfo && uiInfo.repo.state !== "disabled" && uiInfo.repo.state !== "unknown" ? uiInfo.repo.path : null,
  );

  // --- Fermeture d'un onglet d'amélioration ------------------------------------

  /** Confirmation de fermeture affichée dans l'onglet d'amélioration actif. */
  let closeConfirm = $state(false);
  // Le cycle s'est terminé pendant la confirmation : plus rien à abandonner.
  $effect(() => {
    if (closeConfirm && activeImprove && isFinal(activeImprove.step)) closeConfirm = false;
  });

  /** Croix d'un onglet : directe pour une conversation ; selon l'état du cycle pour une amélioration. */
  function requestClose(id: number): void {
    if (id === ORB_TAB_ID) {
      closeOrb();
      return;
    }
    const t = id === activeTab ? captureTab() : tabs.find((x) => x.id === id);
    if (!t) return;
    if (t.kind !== "improve") {
      closeTab(id);
      return;
    }
    switch (closeAction(statusOf(t.improveId))) {
      case "refuse":
        selectTab(id);
        showNotice(CLOSE_REFUSED_TEXT);
        return;
      case "confirm":
        selectTab(id);
        closeConfirm = true;
        return;
      case "dismiss":
        closeImproveTab(id, t.improveId, true);
        return;
    }
  }

  /** Ferme l'onglet d'amélioration ; `dismissNow` : le cœur libère sa conversation tout de suite. */
  function closeImproveTab(tab: number, id: string | null, dismissNow: boolean): void {
    closeTab(tab);
    if (id === null) return;
    improveDismissed = id;
    if (dismissNow) void selfUpdate?.improveDismiss(id).catch(() => {});
    else dismissWhenFinal.add(id);
  }

  /** « Abandonner » : annulation du cycle, puis fermeture (`improve_dismiss` à l'état `cancelled`). */
  async function abandonImprove(): Promise<void> {
    const id = improveId;
    const su = selfUpdate;
    if (tabKind !== "improve" || id === null || !su) return;
    const tab = activeTab;
    const known = statusOf(id);
    try {
      await su.improveCancel(id);
    } catch (err) {
      // État connu : l'erreur reste affichée dans la barre. Inconnu : le cycle
      // est peut-être déjà fini ; l'onglet est fermé quand même.
      if (known) throw err;
    }
    closeConfirm = false;
    const st = statusOf(id);
    closeImproveTab(tab, id, st !== null && isFinal(st.step));
    if (!known) void su.improveDismiss(id).catch(() => {});
  }

  async function rollbackUi(): Promise<void> {
    const su = selfUpdate;
    if (rollbackDisabled || !su) {
      showNotice(`/revenir-version indisponible : ${rollbackDisabled ?? "interface en cours de démarrage"}`);
      return;
    }
    try {
      const info = await su.uiRollback();
      uiInfo = info;
      showNotice(info?.active_hash ? `Interface ${info.active_hash.slice(0, 7)} réactivée` : "Interface embarquée réactivée");
    } catch (err) {
      store.addBanner("Error", "ui_rollback", `Retour arrière : ${describeError(err)}`);
    }
  }

  /** Clé de la session principale affichée (mode simulé : `mock-1`). */
  function mainKey(): SessionKey | null {
    return mockMode ? (mockReady ? "mock-1" : null) : session;
  }

  /** État de l'interface à garder à travers un rechargement. */
  function snapshot(): UiSnapshot {
    // J16 : onglet d'amélioration actif → l'état gardé reste celui de la
    // conversation principale (dernière affichée), le drapeau à part.
    const current = captureTab();
    const t = snapshotTab(
      tabs.map((x) => (x.id === current.id ? current : x)),
      activeTab,
      lastConversationTab,
    );
    const main = t ?? current;
    return {
      session: mockMode ? (main.mockReady ? "mock-1" : null) : main.session,
      draft: main.draft,
      sent: main.sent.slice(-500),
      agentsOpen: [...main.agentsOpen],
      agentsDoneOpen,
      agentsWaitingOpen,
      agentsRunningOpen,
      verbose: main.verbose,
      improveDismissed,
      // J16 : la bascule recharge la page ; l'utilisateur reste sur l'onglet d'amélioration.
      ...(tabKind === "improve" ? { improveTab: true } : {}),
    };
  }

  function saveUi(): void {
    if (restarting) return;
    try {
      saveUiSnapshot(snapshot());
    } catch {
      // Jamais bloquant.
    }
  }

  /** Rétablit l'état gardé s'il appartient à la session affichée. */
  function restoreUi(saved: UiSnapshot | null): void {
    if (!saved) return;
    try {
      improveDismissed = saved.improveDismissed;
      if (saved.session === null || saved.session !== mainKey()) return;
      draft = saved.draft;
      sent.length = 0;
      sent.push(...saved.sent);
      agentsOpen = saved.agentsOpen;
      agentsDoneOpen = saved.agentsDoneOpen;
      agentsWaitingOpen = saved.agentsWaitingOpen;
      agentsRunningOpen = saved.agentsRunningOpen;
      verbose = saved.verbose;
    } catch {
      // État illisible : on garde l'état neuf.
    }
  }

  // Sauvegarde après chaque changement, temporisée (une frappe n'écrit pas tout
  // de suite : 300 ms sans changement), une fois le montage fini ; `pagehide`
  // écrit tout de suite ce qui reste (le rechargement de la bascule ne lui
  // laisse pas toujours le temps, d'où l'écriture au fil de l'eau).
  const SAVE_DELAY_MS = 300;
  let booted = $state(false);
  let saveTimer: ReturnType<typeof setTimeout> | null = null;
  function scheduleSave(): void {
    if (saveTimer !== null) clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      saveTimer = null;
      saveUi();
    }, SAVE_DELAY_MS);
  }
  $effect(() => {
    void [draft, agentsOpen, agentsDoneOpen, agentsWaitingOpen, agentsRunningOpen, verbose, improveDismissed, session, mockReady, tabKind];
    if (booted) scheduleSave();
  });

  // Décision 25 : onglets ouverts, gardés pour le lancement suivant
  // (`state/openTabs.ts`). L'effet lit l'état complet de la barre (ordre,
  // onglet actif, `session_id`, dossiers, saisies) et l'écrit 300 ms après le
  // dernier changement : au fil de l'eau, pour survivre à un plantage ;
  // `pagehide` écrit ce qui reste. Rien avant la fin du montage.
  let openTabsJson: string | null = null;
  let openTabsTimer: ReturnType<typeof setTimeout> | null = null;
  /**
   * Faux tant que la barre de cette page ne vient ni d'une restauration
   * complète ni d'un démarrage vierge (`mayOverwriteKept`, fixé au montage) :
   * une barre dégradée n'écrase jamais l'état gardé.
   */
  let openTabsWritable = false;
  function flushOpenTabs(): void {
    if (openTabsTimer !== null) clearTimeout(openTabsTimer);
    openTabsTimer = null;
    if (!booted || !openTabsWritable) return;
    try {
      const json = serializeOpenTabs(restartState());
      if (json !== openTabsJson && saveOpenTabs(json)) openTabsJson = json;
    } catch {
      // Jamais bloquant.
    }
  }
  /**
   * Ce dont dépend l'état gardé, lu sans le construire : une frappe ne fait
   * que réarmer la temporisation, la sérialisation (bornage compris) n'a
   * lieu qu'une fois, 300 ms après le dernier changement.
   */
  function openTabsDeps(): unknown[] {
    return [
      tabs,
      activeTab,
      lastConversationTab,
      tabKind,
      draft,
      sent.length,
      phase,
      projectPath,
      cwd,
      session,
      mockReady,
      startFailed,
      store,
      store.meta.sessionId,
      store.meta.cwd,
      verbose,
      agentsOpen,
      agentsDoneOpen,
      agentsWaitingOpen,
      agentsRunningOpen,
      improveDismissed,
      ...tabs.map((t) => [t.store.meta.sessionId, t.store.meta.cwd]),
    ];
  }
  $effect(() => {
    void openTabsDeps();
    if (!booted) return;
    if (openTabsTimer !== null) clearTimeout(openTabsTimer);
    openTabsTimer = setTimeout(flushOpenTabs, OPEN_TABS_SAVE_DELAY_MS);
  });

  /**
   * Magasin d'une session rattachée : la principale a les crochets de l'app
   * (palette, latence). La conversation d'une amélioration (J16) a un magasin
   * complet, sans limite, affiché dans son onglet : celui de l'onglet qui
   * l'attend s'il est encore vide, sinon un neuf (adopté par l'onglet quand
   * l'état de l'amélioration nomme la session).
   */
  function routedStore(key: SessionKey, role: "main" | "improve", cwd: string | null = null): SessionStore | null {
    if (role === "main") {
      const s = newStore();
      // J20 : cwd posé avant le rejeu de l'historique et du journal (`resyncStore`).
      setGraphCwd(s, cwd);
      return s;
    }
    const waiting = [
      ...(tabKind === "improve" ? [{ improveId, store }] : []),
      ...tabs.filter((t) => t.kind === "improve" && t.id !== activeTab),
    ].find((t) => statusOf(t.improveId)?.session === key && t.store.lastSeq < 0 && t.store.rows.length === 0);
    return waiting?.store ?? improveStore();
  }

  /** La session principale rattachée devient la session affichée (aucune session relancée). */
  async function adoptMain(r: SessionRouter, main: SessionResync): Promise<void> {
    const s = r.get(main.session);
    if (!s) return;
    phase = "start";
    cwd = main.cwd;
    store = s;
    noteInit(main.history?.events ?? []);
    noteInit(main.events);
    if (mockMode) await startMock(main);
    else if (main.running) session = main.session;
    else startFailed = { path: main.cwd, resumeId: main.resumed_from };
  }

  /** J17 : `LaunchInfo.restored` (mode simulé : `?restored=`, ou l'état laissé par un redémarrage simulé). */
  async function launchRestored(): Promise<RestartState | null> {
    if (mockMode) return mockSelfUpdate?.restored ?? null;
    return (await launchInfo()).restored ?? null;
  }

  /** `get_launch_info`, lu une seule fois (restauration puis démarrage) ; relu après un échec. */
  let launchInfoP: Promise<LaunchInfo> | null = null;
  function launchInfo(): Promise<LaunchInfo> {
    if (!launchInfoP) {
      const p = getLaunchInfo();
      launchInfoP = p;
      p.catch(() => {
        if (launchInfoP === p) launchInfoP = null;
      });
    }
    return launchInfoP;
  }

  /** Démarrage sans session rattachée (comportement d'avant J14). */
  async function startFresh(): Promise<void> {
    if (mockMode) {
      await startMock();
      return;
    }
    const info = await launchInfo();
    launchError = info.launch_error;
    if (info.cwd_from_args) await startNew(info.cwd);
    else phase = "projects";
  }

  /** Échec du montage (rattachement ou rejeu) : aucune session lancée, bouton « Réessayer ». */
  let mountError: string | null = $state(null);
  let mountRetrying = $state(false);
  const ATTACH_TRIES = 3;
  const ATTACH_RETRY_MS = 300;

  /**
   * `attach_sessions`, essayé 3 fois à 300 ms d'intervalle. Le même routeur
   * sert à chaque essai : un canal resté enregistré après un échec livre au
   * même endroit, et les doublons sont écartés par `seq`.
   */
  async function attachWithRetry(su: SelfUpdateApi, r: SessionRouter): Promise<SessionResync[]> {
    let last: unknown = null;
    for (let i = 0; i < ATTACH_TRIES; i++) {
      if (i > 0) await new Promise((res) => setTimeout(res, ATTACH_RETRY_MS));
      try {
        return (await su.attachSessions(r.onBatch)) ?? [];
      } catch (err) {
        last = err;
        console.warn(`attach_sessions (essai ${i + 1}/${ATTACH_TRIES})`, describeError(err));
      }
    }
    throw last;
  }

  /** Une image peinte après le rendu (`ui_ready` ne part qu'ensuite) ; repli à 1 s si rAF est suspendu (fenêtre cachée). */
  function painted(): Promise<void> {
    return new Promise((res) => {
      const t = setTimeout(res, 1000);
      requestAnimationFrame(() => {
        clearTimeout(t);
        res();
      });
    });
  }

  /**
   * Montage : rattachement, rejeu, puis `ui_ready`, puis démarrage habituel
   * s'il n'y avait rien à reprendre. Relancé tel quel par « Réessayer ».
   */
  async function boot(su: SelfUpdateApi, saved: UiSnapshot | null): Promise<void> {
    mountError = null;
    // « Réessayer » : les onglets ajoutés par un essai précédent repartent.
    tabs = tabs.filter((t) => t.id === activeTab);
    router?.dispose();
    const r = new SessionRouter(routedStore);
    router = r;
    // 1. Rattachement, AVANT tout démarrage : une session vivante n'est jamais
    //    relancée. En échec, AUCUNE session n'est lancée (le cœur n'a pas de
    //    garde : `start_session` en lancerait une deuxième à côté d'une vivante).
    let live: SessionResync[];
    try {
      live = await attachWithRetry(su, r);
    } catch (err) {
      r.dispose();
      mountError = `Rattachement aux sessions impossible : ${describeError(err)}. Aucune session n'a été lancée.`;
      return;
    }
    let main: SessionResync | null;
    try {
      r.resync(live);
      // Onglets : la session affichée avant le rechargement si elle vit
      // encore, sinon `mainOf` ; les autres sessions principales en cours
      // reprennent chacune leur onglet, à côté.
      main = live.find((x) => x.role === "main" && x.running && x.session === saved?.session) ?? mainOf(live);
      if (main) {
        await adoptMain(r, main);
        restoreUi(saved);
        if (!mockMode) {
          const shown = main.session;
          const others = live.filter((x) => x.role === "main" && x.running && x.session !== shown);
          const extra = others.flatMap((x) => {
            const s = r.get(x.session);
            return s ? [blankTab(nextTabId++, { store: s, session: x.session, phase: "start", cwd: x.cwd })] : [];
          });
          if (extra.length > 0) tabs = [...tabs, ...extra];
        }
      }
    } catch (err) {
      r.dispose();
      mountError = `Reprise des sessions impossible : ${describeError(err)}. Aucune session n'a été lancée.`;
      return;
    }
    // 1 bis. J17 : lancement après un redémarrage pour mise à jour du cœur
    //    (`LaunchInfo.restored`) : onglets rouverts dans leur ordre, une seule
    //    fois par processus (un rechargement de l'interface ne le rejoue pas).
    //    Sinon, décision 25 : onglets ouverts à la fermeture précédente
    //    (`state/openTabs.ts`), rouverts de la même façon (chaque conversation
    //    reprise par `--resume`). La reprise est marquée faite au premier
    //    montage même sans rien à rouvrir : une page rechargée reconstitue
    //    la barre depuis l'état gardé (`reload`), sans reprise automatique.
    //    L'état gardé n'est réécrit que si cette barre vient d'une
    //    restauration complète ou d'un démarrage vierge (`mayOverwriteKept`).
    let restoredTabs = false;
    let reopened = false;
    let restoreFailed = false;
    const applied = restoredApplied();
    let restarted: RestartState | null = null;
    if (!applied) {
      try {
        restarted = await launchRestored();
      } catch (err) {
        console.warn("état du redémarrage illisible", describeError(err));
      }
    }
    const kept = reopenEnabled ? loadOpenTabs() : null;
    try {
      const pick = chooseLaunchRestore(applied, restarted, kept);
      if (pick.state) {
        restoredTabs = applyRestored(pick.state, live, r, resumesDead(pick.source));
        reopened = restoredTabs && pick.source === "reopen";
      }
    } catch (err) {
      restoreFailed = true;
      console.warn("onglets du lancement précédent non rouverts", describeError(err));
    }
    if (!applied) markRestoredApplied();
    openTabsWritable = mayOverwriteKept(restoredTabs, kept, restoreFailed);
    // 2. État de l'interface, puis signal « prêt » au watchdog du cœur, une
    //    fois le rattachement répondu, le rejeu fait et une image peinte.
    //    Un échec de `get_ui_info` seul n'empêche pas `ui_ready` : l'interface
    //    reste utilisable (ligne d'état et palette indiquent l'état inconnu) ;
    //    le hash envoyé est alors celui de cette page.
    await refreshUiInfo();
    await tick();
    await painted();
    try {
      await su.uiReady(uiInfo?.source === "embedded" ? null : UI_HASH);
    } catch (err) {
      console.warn("ui_ready", describeError(err));
    }
    // J20 : fin du démarrage ; l'orbe de la colonne peut charger son rendu 3D.
    markStartupDone();
    // 3. Sans session à reprendre (ni onglets rendus par un redémarrage) : démarrage habituel.
    if (!main && !restoredTabs) {
      try {
        await startFresh();
        if (mockMode) restoreUi(saved);
      } catch (err) {
        startError = mockMode ? String(err) : describeError(err);
      }
    } else if (reopened && !mockMode) {
      // Onglets rouverts : l'avertissement de lancement reste affiché, et un
      // dossier passé en argument s'ouvre dans un onglet de plus.
      try {
        const info = await launchInfo();
        launchError = info.launch_error;
        if (info.cwd_from_args) {
          newTab();
          await startNew(info.cwd);
        }
      } catch (err) {
        console.warn("get_launch_info", describeError(err));
      }
    }
    // 4. J16 : conversation d'amélioration encore vivante (cycle en cours, ou
    //    fini mais onglet pas fermé) : son onglet est rouvert, actif s'il
    //    l'était (la bascule recharge la page pendant le cycle).
    reopenImprove(live, saved);
    settleDismissed();
    // Hôte simulé arrêté (`?host=stopped`) : la conversation affichée est
    // morte avec lui, comme ses `claude.exe` (Job Object de l'hôte).
    if (mockMode && mockHost === "stopped" && store.status !== "Exited")
      store.push([
        {
          kind: "exited",
          code: null,
          during_turn: false,
          stderr_tail: [],
          seq: store.lastSeq + 1,
          t: Date.now(),
          session: "mock-1",
        } as CoreEvent,
      ]);
    booted = true;
    saveUi();
  }

  /** Rouvre l'onglet d'amélioration au montage (voir `improveToReopen`). */
  function reopenImprove(live: SessionResync[], saved: UiSnapshot | null): void {
    try {
      const known = improveLive ?? uiInfo?.improve ?? null;
      const re = improveToReopen(live, known, improveDismissed);
      // Cycle en cours sans conversation encore (rechargé pendant la préparation) : onglet aussi.
      const st = re?.status ?? (known && !isFinal(known.step) && known.id !== improveDismissed ? known : null);
      if (!st) return;
      noteImprove(st);
      const activate = saved?.improveTab === true;
      openImproveTab(st, activate);
    } catch (err) {
      console.warn("onglet d'amélioration non rouvert", describeError(err));
    }
  }

  /**
   * Montage : l'onglet fermé avant le rechargement (« Abandonner » puis
   * rechargement avant l'état final) libère sa conversation côté cœur :
   * `improve_dismiss` tout de suite si son état connu est final, sinon à
   * son état final (`dismissWhenFinal`).
   */
  function settleDismissed(): void {
    const id = improveDismissed;
    switch (dismissOnMount(id, statusOf(id) ?? improveLive ?? uiInfo?.improve ?? null)) {
      case "dismiss":
        void selfUpdate?.improveDismiss(id!).catch(() => {});
        break;
      case "wait":
        dismissWhenFinal.add(id!);
        break;
    }
  }

  async function retryMount(): Promise<void> {
    const su = selfUpdate;
    if (!su || mountRetrying) return;
    mountRetrying = true;
    try {
      await boot(su, loadUiSnapshot());
    } finally {
      mountRetrying = false;
    }
  }

  onMount(() => {
    const saved = loadUiSnapshot();
    // Rien n'est écrit avant la fin du montage : un état à moitié rétabli
    // écraserait celui gardé par la page d'avant.
    const onHide = () => {
      if (!booted || restarting) return;
      if (saveTimer !== null) clearTimeout(saveTimer);
      saveTimer = null;
      saveUi();
      flushOpenTabs();
    };
    window.addEventListener("pagehide", onHide);
    window.addEventListener("beforeunload", onHide);
    let unImprove: (() => void) | null = null;
    let unmounted = false;
    (async () => {
      let su: SelfUpdateApi = tauriSelfUpdate;
      if (mockMode) {
        const m = await import("./lib/core/mock");
        const o = m.mockSelfUpdateFromUrl(location.search);
        const ms = new m.MockSelfUpdate(() => {}, o.stepMs ?? 300, o);
        ms.info.build_commit = UI_HASH;
        if (CONTRACT) ms.info.contract = CONTRACT;
        mockSelfUpdate = ms;
        su = ms;
        // J17 : redémarrage simulé = nouvelle page, sans l'état de celle-ci
        // (le `sessionStorage` du vrai processus ne survit pas au redémarrage).
        ms.onRestart = () => {
          restarting = true;
          try {
            sessionStorage.removeItem(UI_SNAPSHOT_KEY);
            sessionStorage.removeItem(RESTORED_APPLIED_KEY);
            sessionStorage.removeItem(PREPARED_KEY);
          } catch {
            // Stockage refusé : la page suivante repart de l'état gardé.
          }
          location.reload();
        };
        mockHost = ms.host;
        // Accès e2e avant tout démarrage (échec du rattachement).
        (window as unknown as Record<string, unknown>).__orchSelfUpdate = ms;
      }
      selfUpdate = su;
      // Avancement des améliorations (`IMPROVE_EVENT`, ou le cœur simulé) : badge et barre de l'onglet.
      su.onImproveStatus(onImproveStatus)
        .then((u) => {
          if (unmounted) u();
          else unImprove = u;
        })
        .catch((err) => console.warn("avancement des améliorations indisponible", describeError(err)));
      await boot(su, saved);
    })();
    return () => {
      unmounted = true;
      unImprove?.();
      window.removeEventListener("pagehide", onHide);
      window.removeEventListener("beforeunload", onHide);
      if (saveTimer !== null) clearTimeout(saveTimer);
      if (openTabsTimer !== null) clearTimeout(openTabsTimer);
    };
  });

  // --- Projets et sessions (J11) -------------------------------------------------

  /**
   * Magasin neuf pour une autre session : tout ce qui appartenait à la
   * précédente est oublié (saisie, historique ↑↓ des envois, noms de `init`
   * pour la palette, palette et sélecteur de modèle, agents dépliés, erreur
   * de démarrage).
   */
  function switchStore(path: string): SessionStore {
    phase = "start";
    cwd = path;
    // J20 : le graphe du magasin quitté n'est plus montré.
    disposeGraph(store);
    const s = newStore();
    setGraphCwd(s, path);
    store = s;
    draft = "";
    sent.length = 0;
    initNames = [];
    ctrlK = null;
    slashDismissed = null;
    pickerOpen = false;
    agentsOpen = [];
    agentDetail = null;
    startError = null;
    startFailed = null;
    return s;
  }

  /** Nouvelle session dans `path`, sur un magasin neuf (`patience` : `startSession`). */
  async function startNew(path: string, patience = 1): Promise<void> {
    // J18 : magasin et session quittés pris AVANT la coupure (qui attend) ;
    // un second déclenchement pendant ce temps est ignoré.
    const from = store;
    const fromKey = session;
    if (!switching.begin(from)) return;
    try {
      // La conversation quittée n'est plus exposée.
      await cutBeforeLeaving(from, fromKey);
      // Onglet changé pendant la coupure : rien n'est démarré ailleurs.
      if (store !== from) return;
      const s = switchStore(path);
      try {
        const started = await startSession(path, s.push, patience > 1 ? { patience } : {});
        // Un `exited` arrivé pendant le démarrage ne doit pas être écrasé.
        if (s.status !== "Exited") updateTabOf(s, { session: started.session });
      } catch (err) {
        updateTabOf(s, { startError: describeError(err), startFailed: failure(err, path, null, patience) });
      }
    } finally {
      switching.end(from);
    }
  }

  /**
   * Reprise de la session `id` du projet choisi : magasin neuf, puis
   * `stop_session`, `start_session --resume`, `load_history`
   * (`resumeSession`). Un historique illisible donne le bandeau
   * `history_unavailable`, et la session continue ; un historique tronqué,
   * la ligne « Début de l'historique omis » en tête du fil.
   */
  async function resume(path: string, id: string, patience = 1): Promise<void> {
    // J18 : magasin et session quittés pris AVANT la coupure (qui attend) ;
    // un second déclenchement pendant ce temps est ignoré.
    const from = store;
    const current = session;
    if (!switching.begin(from)) return;
    try {
      // La conversation quittée n'est plus exposée.
      await cutBeforeLeaving(from, current);
      // Onglet changé pendant la coupure : rien n'est repris ailleurs.
      if (store !== from) return;
      stoppedStores.add(from);
      const s = switchStore(path);
      s.resumedFrom = id;
      session = null;
      try {
        const { started } = await resumeSession(
          { startSession, stopSession },
          { current, cwd: path, sessionId: id, store: s, patience },
        );
        if (s.status !== "Exited") {
          updateTabOf(s, { session: started.session });
          void reattachRemote(s, started.session, id);
        }
      } catch (err) {
        updateTabOf(s, { startError: describeError(err), startFailed: failure(err, path, id, patience) });
      }
    } finally {
      switching.end(from);
    }
  }

  // --- Onglets ---------------------------------------------------------------

  /** État d'un onglet rangé (les variables de l'onglet actif sont celles de l'app). */
  type Tab = {
    id: number;
    store: SessionStore;
    session: SessionKey | null;
    mockReady: boolean;
    backend: Backend;
    phase: "start" | "projects" | "sessions";
    projectPath: string | null;
    cwd: string;
    startError: string | null;
    startFailed: StartFailure | null;
    draft: string;
    sent: string[];
    initNames: string[];
    agentsOpen: string[];
    verbose: boolean;
    /** J16 : onglet d'amélioration, et l'id de son amélioration. */
    kind: TabKind;
    improveId: string | null;
  };

  let nextTabId = 1;
  let activeTab = $state(0);
  /** Dernier onglet de conversation affiché (état gardé quand l'onglet d'amélioration est actif). */
  let lastConversationTab: number | null = $state(0);
  /** Onglets dans l'ordre de la barre ; l'entrée de l'onglet actif n'est relue qu'en le quittant. */
  let tabs: Tab[] = $state.raw([blankTab(0, { store: firstStore })]);

  /** Onglet d'amélioration qui tient un cycle en cours, ou `null`. */
  const runningTab = $derived(
    runningImproveTab(
      tabs.map((t) =>
        t.id === activeTab
          ? { id: t.id, kind: tabKind, improve: statusOf(improveId) }
          : { id: t.id, kind: t.kind, improve: statusOf(t.improveId) },
      ),
    ),
  );

  function blankTab(id: number, over: Partial<Tab> = {}): Tab {
    return {
      id,
      store: over.store ?? newStore(),
      session: null,
      mockReady: false,
      backend: tauriBackend,
      phase: "projects",
      projectPath: null,
      cwd: "",
      startError: null,
      startFailed: null,
      draft: "",
      sent: [],
      initNames: [],
      agentsOpen: [],
      verbose: false,
      kind: "conversation",
      improveId: null,
      ...over,
    };
  }

  /** L'onglet actif, tel qu'il est maintenant. */
  function captureTab(): Tab {
    return {
      id: activeTab,
      store,
      session,
      mockReady,
      backend,
      phase,
      projectPath,
      cwd,
      startError,
      startFailed,
      draft,
      sent: [...sent],
      initNames,
      agentsOpen,
      verbose,
      kind: tabKind,
      improveId,
    };
  }

  function loadTab(t: Tab): void {
    activeTab = t.id;
    store = t.store;
    session = t.session;
    mockReady = t.mockReady;
    backend = t.backend;
    phase = t.phase;
    projectPath = t.projectPath;
    cwd = t.cwd;
    startError = t.startError;
    startFailed = t.startFailed;
    draft = t.draft;
    sent.length = 0;
    sent.push(...t.sent);
    initNames = t.initNames;
    agentsOpen = t.agentsOpen;
    verbose = t.verbose;
    tabKind = t.kind;
    improveId = t.improveId;
    if (t.kind === "conversation") lastConversationTab = t.id;
    closeConfirm = false;
    remoteOpen = false;
    // Palette, sélecteur de modèle et Échap armé appartiennent à l'onglet quitté.
    ctrlK = null;
    slashDismissed = null;
    pickerOpen = false;
    interruptAsked = false;
    keys.disarm();
    void tick().then(() => prompt?.focus());
  }

  /**
   * Résultat d'un démarrage pour le magasin `s` : appliqué à l'onglet actif
   * s'il l'affiche, sinon à l'onglet rangé qui le porte (l'utilisateur a
   * changé d'onglet pendant le démarrage). Un magasin remplacé entre-temps
   * (nouvel essai) n'appartient plus à aucun onglet : rien n'est fait.
   */
  function updateTabOf(s: SessionStore, patch: Partial<Pick<Tab, "session" | "startError" | "startFailed">>): void {
    if (s === store) {
      if (patch.session !== undefined) session = patch.session;
      if (patch.startError !== undefined) startError = patch.startError;
      if (patch.startFailed !== undefined) startFailed = patch.startFailed;
      return;
    }
    tabs = tabs.map((t) => (t.store === s ? { ...t, ...patch } : t));
  }

  function selectTab(id: number): void {
    overviewOpen = false;
    if (id === ORB_TAB_ID) {
      openOrb();
      return;
    }
    orbActive = false;
    if (id === activeTab) {
      prompt?.focus();
      return;
    }
    const target = tabs.find((t) => t.id === id);
    if (!target) return;
    const current = captureTab();
    tabs = tabs.map((t) => (t.id === current.id ? current : t));
    loadTab(target);
  }

  /** « + » : nouvel onglet sur le sélecteur des projets. */
  function newTab(): void {
    overviewOpen = false;
    orbActive = false;
    const current = captureTab();
    const t = blankTab(nextTabId++);
    tabs = [...tabs.map((x) => (x.id === current.id ? current : x)), t];
    loadTab(t);
  }

  /**
   * Ferme l'onglet et arrête sa session (le dernier onglet reste). La
   * session d'un onglet d'amélioration n'est jamais arrêtée ici : son cycle
   * passe par `improve_cancel` / `improve_dismiss` (`requestClose`).
   * Onglet d'amélioration seul : un onglet neuf le remplace.
   */
  function closeTab(id: number): void {
    if (tabs.length <= 1) {
      const only = id === activeTab ? tabKind : tabs.find((t) => t.id === id)?.kind;
      if (only !== "improve") return;
      newTab();
    }
    const next = afterClose(
      tabs.map((t) => t.id),
      activeTab,
      id,
    );
    if (next === null) return;
    const closing = id === activeTab ? captureTab() : tabs.find((t) => t.id === id);
    if (id === activeTab) {
      const target = tabs.find((t) => t.id === next);
      if (target) loadTab(target);
    }
    tabs = tabs.filter((t) => t.id !== id);
    if (closing) {
      stoppedStores.add(closing.store);
      disposeGraph(closing.store);
    }
    if (!closing || closing.kind === "improve") return;
    const key = closing.session;
    // J18 : pont actif : `enabled:false` au mieux (2 s), puis l'arrêt.
    void cutBeforeLeaving(closing.store, mockMode ? (closing.mockReady ? "mock-1" : null) : key).then(() => {
      if (key && !mockMode) void stopSession(key).catch(() => {});
    });
  }

  // --- Aperçu global et ordre des onglets (2026-11-30) -------------------------

  /** Aperçu global affiché par-dessus la conversation (`Overview.svelte`). */
  let overviewOpen = $state(false);

  function closeOverview(): void {
    overviewOpen = false;
    void tick().then(() => prompt?.focus());
  }

  // --- J20 étape B : orbe des fichiers vus ---------------------------------------

  /** Id de l'onglet « Orbe » dans la barre (hors de `tabs`, jamais gardé au lancement suivant). */
  const ORB_TAB_ID = -1;
  /** Onglet « Orbe » ouvert (un seul à la fois). */
  let orbOpen = $state(false);
  /** Onglet « Orbe » affiché : l'onglet de conversation courant (`activeTab`) reste celui d'avant. */
  let orbActive = $state(false);
  /** Nœud dont la fiche est ouverte dans l'onglet « Orbe ». */
  let orbSelected: string | null = $state(null);
  /** Message bref de l'onglet « Orbe » (chemin copié, ouverture refusée). */
  let orbNotice: string | null = $state(null);
  let orbNoticeTimer: ReturnType<typeof setTimeout> | null = null;

  const isBusyStatus = (st: SessionStore["status"]) => st === "Requesting" || st === "Streaming" || st === "Interrupting";

  /** Conversation suivie par l'orbe (règle : `orbScope`), avec son nom et son flux. */
  const orbFollowed = $derived.by(() => {
    const list = tabs.map((t) =>
      t.id === activeTab
        ? { id: t.id, kind: tabKind, store, phase, cwd, projectPath }
        : { id: t.id, kind: t.kind, store: t.store, phase: t.phase, cwd: t.cwd, projectPath: t.projectPath },
    );
    const t = orbScope(list, activeTab, lastConversationTab);
    if (!t) return null;
    return {
      id: t.id,
      label: tabLabel(t),
      title: tabTitle(t),
      busy: isBusyStatus(t.store.status),
      graph: t.phase === "start" ? graphOf(t.store) : null,
    };
  });

  /**
   * Ctrl+C dans l'onglet « Orbe » : interrompt la conversation suivie si un
   * tour y est en cours (onglet courant : même chemin que Ctrl+C dans la
   * conversation ; autre onglet, quand l'onglet courant est une
   * amélioration : son propre backend).
   */
  function interruptOrbFollowed(): void {
    const list = tabs.map((t) =>
      t.id === activeTab
        ? { id: t.id, kind: tabKind, session, status: store.status, store }
        : {
            id: t.id,
            kind: t.kind,
            session: t.session ?? (mockMode && t.mockReady ? "mock-1" : null),
            status: t.store.status,
            store: t.store,
          },
    );
    const target = orbInterruptTarget(list, activeTab, lastConversationTab);
    if (!target) return;
    if (target.kind === "active") {
      if (!interruptAsked) void doInterrupt();
      return;
    }
    // Session de l'onglet suivi, nommée : jamais le backend de l'onglet
    // courant (`tauriBackend` lit la session de l'onglet actif).
    const s = list.find((x) => x.id === target.id)!.store;
    const run = mockMode
      ? (mockCalls.push({ cmd: "interrupt", args: { cancel_queued: false, session: target.session } }), Promise.resolve())
      : interrupt(target.session, false);
    run.catch((err) => s.addBanner("Error", "interrupt", describeError(err)));
  }

  /** Ouvre l'onglet « Orbe » (ou le fait passer au premier plan). */
  function openOrb(): void {
    overviewOpen = false;
    orbOpen = true;
    orbActive = true;
  }

  function closeOrb(): void {
    orbOpen = false;
    orbActive = false;
    orbSelected = null;
    void tick().then(() => prompt?.focus());
  }

  function showOrbNotice(text: string): void {
    orbNotice = text;
    if (orbNoticeTimer) clearTimeout(orbNoticeTimer);
    orbNoticeTimer = setTimeout(() => (orbNotice = null), 4000);
  }

  /** Actions de la fiche : éditeur associé, Explorateur (`open_path`), presse-papiers. */
  async function orbAction(mode: "open" | "reveal" | "copy", card: FileCard): Promise<void> {
    if (mode === "copy") {
      const text = card.kind === "search" ? card.path : copyablePath(card);
      try {
        await navigator.clipboard.writeText(text);
        showOrbNotice("Chemin copié");
      } catch {
        showOrbNotice("Copie impossible");
      }
      return;
    }
    if (!card.abs) return;
    if (mockMode) {
      mockCalls.push({ cmd: "open_path", args: { path: card.abs, mode } });
      showOrbNotice(mode === "open" ? "Ouvert dans l'éditeur (simulé)" : "Affiché dans l'Explorateur (simulé)");
      return;
    }
    try {
      await openPath(card.abs, mode);
    } catch (err) {
      showOrbNotice(
        mode === "open"
          ? `Ouverture impossible : ${describeError(err)} — essayez « Afficher dans l'Explorateur »`
          : `Affichage impossible : ${describeError(err)}`,
      );
    }
  }

  /**
   * Crochet de test (mode simulé, `__orch.orb`) : sélectionne un nœud de la
   * conversation suivie par son id ou son chemin, sans clic dans la vue 3D.
   */
  function orbSelect(q: string): boolean {
    const log = orbFollowed?.graph?.log;
    const n = log?.snapshot().nodes.find((x) => x.id === q || x.path === q || x.abs === q);
    if (!n) return false;
    orbSelected = n.id;
    return true;
  }

  /**
   * Déplace un onglet dans la barre (glisser ou Ctrl+Maj+← / →). L'ordre de
   * `tabs` est celui gardé pour le lancement suivant (`openTabs.ts`).
   */
  function reorderTab(id: number, to: number): void {
    // L'onglet « Orbe » reste en fin de barre.
    if (id === ORB_TAB_ID) return;
    tabs = moveTab(tabs, id, to) as Tab[];
  }

  /** Onglets tels que la barre les affiche (l'actif d'après les variables de l'app). */
  const tabViews: TabView[] = $derived(
    tabs.map((t) => {
      const live = t.id === activeTab;
      const naming = live ? { phase, cwd, projectPath } : t;
      const s = live ? store : t.store;
      const busy = s.status === "Requesting" || s.status === "Streaming" || s.status === "Interrupting";
      if ((live ? tabKind : t.kind) === "improve") {
        const st = statusOf(live ? improveId : t.improveId);
        return {
          id: t.id,
          label: improveTabLabel(st?.request ?? null),
          title: improveTabTitle(st),
          busy,
          waiting: false,
          improve: { badge: st ? improveBadge(st) : null, step: st?.step ?? null },
        };
      }
      return {
        id: t.id,
        label: tabLabel(naming),
        title: tabTitle(naming),
        busy,
        waiting: s.question !== null,
        remote: tabAntenna(s.bridge),
      };
    }),
  );

  /** Barre affichée : les onglets, puis l'onglet « Orbe » s'il est ouvert (J20). */
  const barViews: TabView[] = $derived(
    orbOpen
      ? [
          ...tabViews,
          {
            id: ORB_TAB_ID,
            label: "Orbe",
            title: orbFollowed ? `Orbe des fichiers vus : ${orbFollowed.label}` : "Orbe des fichiers vus",
            busy: orbFollowed?.busy ?? false,
            waiting: false,
            orb: true,
          },
        ]
      : tabViews,
  );

  /** Cartes de l'aperçu, dans l'ordre de la barre. */
  const overviewCards: OverviewCard[] = $derived(
    overviewOpen
      ? tabViews.map((v) => {
          const t = tabs.find((x) => x.id === v.id);
          const live = v.id === activeTab;
          const s = live ? store : (t?.store ?? store);
          return overviewCard({
            id: v.id,
            label: v.label,
            title: v.title,
            busy: v.busy,
            phase: live ? phase : (t?.phase ?? "start"),
            rows: s.rows,
            agents: s.agents,
            questions: s.questions,
          });
        })
      : [],
  );

  // --- J18 : accès mobile (Remote Control) -------------------------------------------

  /** Bulle de l'accès mobile de l'onglet actif ouverte. */
  let remoteOpen = $state(false);
  /** Magasins dont une requête `remote_control` est en cours. */
  let remotePending: SessionStore[] = $state.raw([]);
  /** Dernier refus de `remote_control` (texte du CLI), par magasin. */
  let remoteErrors: Map<SessionStore, string> = $state.raw(new Map());

  const remoteBusy = $derived(remotePending.includes(store));
  const remoteError = $derived(remoteErrors.get(store) ?? null);

  /** Raison du grisage du bouton « Accès mobile » de l'onglet actif, ou `null`. */
  const remoteReason = $derived(
    remoteDisabled({
      kind: tabKind,
      available: store.remoteAvailable,
      hasSession: mockMode ? mockReady : session !== null,
      status: store.status,
      exposed: isExposed(store.bridge),
    }),
  );

  function setRemoteError(s: SessionStore, text: string | null): void {
    const m = new Map(remoteErrors);
    if (text === null) m.delete(s);
    else m.set(s, text);
    remoteErrors = m;
  }

  /** `remote_control` pour la session `key` (mode simulé : `MockCore.remoteControl`). */
  async function callRemote(key: SessionKey | null, req: RemoteControlRequest): Promise<BridgeInfo> {
    if (mockMode) {
      mockCalls.push({ cmd: "remote_control", args: { req } });
      const m = mock as unknown as { remoteControl?: (r: RemoteControlRequest) => Promise<BridgeInfo> } | null;
      if (!m?.remoteControl) throw new Error("pont simulé indisponible");
      return m.remoteControl(req);
    }
    if (!key) throw new Error("session non démarrée");
    return remoteControl(key, req);
  }

  /** Une seule requête `remote_control` à la fois par magasin (double clic, deux `/rc`). */
  const remoteOps = new OnceAtATime<SessionStore>();
  /** Changement de conversation en cours dans un onglet (`resume`, `startNew`). */
  const switching = new OnceAtATime<SessionStore>();

  /** Magasin encore porté par un onglet (actif ou rangé). */
  function storeIsOpen(s: SessionStore): boolean {
    return s === store || tabs.some((t) => t.store === s);
  }

  /**
   * `fn` pour le magasin `s`, marqué en attente AVANT tout `await` ; rien
   * (`null`) si une requête est déjà en cours pour lui.
   */
  async function guardedRemote(s: SessionStore, fn: () => Promise<boolean>): Promise<boolean | null> {
    if (!remoteOps.begin(s)) return null;
    remotePending = [...remotePending, s];
    try {
      return await fn();
    } finally {
      remoteOps.end(s);
      remotePending = remotePending.filter((x) => x !== s);
    }
  }

  /** Envoie `req` pour le magasin `s` ; refus : bandeau de l'onglet et bulle. Rend vrai si accepté. */
  async function sendRemote(s: SessionStore, key: SessionKey | null, req: RemoteControlRequest): Promise<boolean> {
    setRemoteError(s, null);
    try {
      const info = await callRemote(key, req);
      if (req.enabled) {
        // Coupé, onglet fermé ou conversation quittée pendant l'activation :
        // la réponse n'expose rien, le pont est recoupé au mieux.
        if (s.remoteWanted !== true || !storeIsOpen(s)) {
          void withinMs(callRemote(key, DISABLE_REQUEST), CUT_TIMEOUT_MS);
          return false;
        }
        s.noteBridgeInfo(info);
      }
      return true;
    } catch (err) {
      const raw = describeError(err);
      setRemoteError(s, raw);
      s.addBanner("Error", "remote_control", `Accès mobile : ${translateRemoteError(raw)}`);
      return false;
    }
  }

  /** Titre de la conversation (`SessionSummary.title`) et son dernier prompt, s'ils sont connus. */
  async function conversationTitle(
    s: SessionStore,
    path: string,
  ): Promise<{ title: string | null; lastPrompt: string | null }> {
    let title: string | null = null;
    let lastPrompt: string | null = null;
    const id = s.cliSessionId;
    if (id && !mockMode && path) {
      try {
        const found = (await listSessions(path)).find((x) => x.id === id);
        title = found?.title ?? null;
        lastPrompt = found?.last_prompt ?? null;
      } catch {
        // Liste illisible : le dernier prompt du fil suffit.
      }
    }
    for (let i = s.rows.length - 1; i >= 0 && !lastPrompt; i--) {
      const r = s.rows[i];
      // Réponses d'un formulaire (`Form`) : pas un prompt de l'utilisateur.
      if (r.kind === "user" && r.origin !== "Replay" && r.origin !== "Interrupted" && r.origin !== "Form") lastPrompt = r.text;
    }
    return { title, lastPrompt };
  }

  /** Active l'accès mobile de l'onglet actif (bulle ouverte). */
  async function activateRemote(): Promise<void> {
    const reason = remoteReason;
    if (reason) {
      showNotice(`Accès mobile indisponible : ${reason}`);
      return;
    }
    const s = store;
    const key = mainKey();
    const path = s.meta.cwd ?? cwd;
    // En attente dès maintenant : un second clic ou `/rc` n'envoie rien.
    await guardedRemote(s, async () => {
      s.remoteWanted = true;
      remoteOpen = true;
      const { title, lastPrompt } = await conversationTitle(s, path);
      // Coupé ou onglet fermé pendant la recherche du titre : rien n'est envoyé.
      if (s.remoteWanted !== true || !storeIsOpen(s)) return false;
      const name = remoteName(baseName(path || "orchestrator"), title, lastPrompt);
      s.remoteName = name;
      // Conversation déjà exposée avant (entrée gardée) : même session claude.ai.
      const prev = remoteEntry(s.cliSessionId);
      return sendRemote(s, key, enableRequest(name, prev?.bridgeSessionId ?? null));
    });
  }

  /** Oublie l'exposition voulue de `s` : entrée de reconnexion effacée, plus jamais réécrite. */
  function unwantRemote(s: SessionStore): void {
    s.remoteWanted = false;
    forgetRemote(s.cliSessionId);
    if (s.resumedFrom && s.resumedFrom !== s.cliSessionId) forgetRemote(s.resumedFrom);
  }

  /** Coupe l'accès mobile du magasin `s` (entrée de reconnexion effacée). Rend vrai si accepté. */
  async function cutRemote(s: SessionStore, key: SessionKey | null): Promise<boolean> {
    unwantRemote(s);
    const ok = await guardedRemote(s, () => sendRemote(s, key, DISABLE_REQUEST));
    if (ok && s === store) {
      remoteOpen = false;
      showNotice(CUT_TEXT);
    }
    return ok === true;
  }

  /** Bouton de la ligne d'état et `/rc` : active, ou coupe si le pont est actif. */
  async function toggleRemote(): Promise<void> {
    if (remoteOps.has(store)) return;
    if (isExposed(store.bridge)) await cutRemote(store, mainKey());
    else await activateRemote();
  }

  /**
   * Fermeture de l'onglet ou changement de conversation : entrée de
   * reconnexion toujours effacée (quel que soit l'état du pont, même
   * `disconnected`, `failed` ou en activation) et plus jamais réécrite ;
   * pont actif coupé au mieux (2 s au plus).
   */
  async function cutBeforeLeaving(s: SessionStore, key: SessionKey | null): Promise<void> {
    unwantRemote(s);
    if (!isExposed(s.bridge) && !remoteOps.has(s)) return;
    await withinMs(callRemote(key, DISABLE_REQUEST), CUT_TIMEOUT_MS);
  }

  /** Attend `ready` du magasin `s` (drapeau `remote_control_available` lu), 30 s au plus. */
  async function readyOf(s: SessionStore): Promise<boolean> {
    for (let i = 0; i < 300; i++) {
      if (s.status === "Exited" || s.remoteWanted === false) return false;
      if (s.meta.version !== null || s.remoteAvailable !== null) return true;
      await new Promise((r) => setTimeout(r, 100));
    }
    return false;
  }

  /**
   * Après une reprise `--resume` de `cliId` : conversation exposée avant
   * (table de reconnexion, entrée de moins de 7 jours) : `remote_control`
   * avec `reattach_session_id`, même session claude.ai. Rien si l'onglet a
   * été fermé ou la conversation quittée entre-temps.
   */
  async function reattachRemote(s: SessionStore, key: SessionKey, cliId: string): Promise<void> {
    const req = reattachPlan(cliId, loadRemoteTable());
    if (!req || s.remoteWanted === false) return;
    s.remoteWanted = true;
    s.remoteName = req.name;
    if (!(await readyOf(s))) return;
    if (s.remoteWanted !== true || !storeIsOpen(s)) return;
    if (s.remoteAvailable === false) {
      s.addBanner("Warn", "remote_control", "Accès mobile non rétabli : Remote Control indisponible pour ce compte");
      return;
    }
    await guardedRemote(s, () => sendRemote(s, key, req));
  }

  /** « Ouvrir » de la bulle : le lien dans le navigateur par défaut. */
  function openRemoteUrl(url: string): void {
    if (!isClaudeUrl(url)) return;
    if (mockMode) {
      mockCalls.push({ cmd: "open_url", args: { url } });
      return;
    }
    openUrl(url).catch((err) => showNotice(`Ouverture impossible : ${describeError(err)}`));
  }

  /**
   * Après un échec de démarrage : même demande, magasin neuf. `longer` :
   * « Réessayer avec plus de temps », attente d'`initialize` doublée par
   * rapport à l'essai échoué (`MAX_START_PATIENCE` au plus).
   */
  function retryStart(longer = false): void {
    const f = startFailed;
    if (!f) return;
    const patience = longer ? Math.min((f.patience ?? 1) * 2, MAX_START_PATIENCE) : 1;
    if (f.resumeId) void resume(f.path, f.resumeId, patience);
    else void startNew(f.path, patience);
  }

  /** Après un échec de démarrage : retour au sélecteur des sessions du projet. */
  function backToSelectors(): void {
    const f = startFailed;
    startFailed = null;
    startError = null;
    projectPath = f?.path ?? projectPath;
    phase = projectPath ? "sessions" : "projects";
  }
</script>

<svelte:window onkeydown={onWindowKey} />

<main>
  <TitleBar version={store.meta.version} />
  <TabBar
    tabs={barViews}
    active={orbActive ? ORB_TAB_ID : activeTab}
    onselect={selectTab}
    onnew={newTab}
    onclose={requestClose}
    overview={overviewOpen}
    onoverview={() => (overviewOpen ? closeOverview() : (overviewOpen = true))}
    onmove={reorderTab}
  />
  {#each store.banners as b (b.id)}
    {#if b.code === VERSION_NOTICE_CODE}
      <VersionNotice
        message={b.message}
        version={noticeVersion(b.detail) ?? store.meta.version}
        onclose={() => prompt?.focus()}
      />
    {:else if !isHostNotice(b.code)}
      <div class="banner {b.level.toLowerCase()}">{b.message}</div>
    {/if}
  {/each}
  {#if hostShown}
    {@const hb = hostShown}
    <!-- J17 : hôte des sessions arrêté (reprise proposée) ou incompatible. -->
    <div class="banner error host" data-testid="host-banner" data-kind={hb.kind} role="alert">
      <span>{hb.text}</span>
      {#if hb.kind === "stopped"}
        <button data-testid="host-resume" disabled={hostResuming} onclick={() => resumeAfterHostStop(hb.key)}>Reprendre</button>
      {:else}
        <button data-testid="host-dismiss" onclick={() => dismissHost(hb)}>Fermer</button>
      {/if}
    </div>
  {/if}
  <UiNotice uiHash={UI_HASH} {uiInfo} contract={CONTRACT} />
  {#if startError}
    <div class="banner error">{startError}</div>
  {/if}
  {#if mountError}
    <div class="banner error" data-testid="mount-error">
      {mountError}
      <button data-testid="mount-retry" disabled={mountRetrying} onclick={() => void retryMount()}>Réessayer</button>
    </div>
  {/if}
  {#if launchError}
    <div class="banner" data-testid="launch-error">{launchError}</div>
  {/if}
  <div class="split">
    {#if overviewOpen}
      <Overview cards={overviewCards} onopen={selectTab} />
    {/if}
    {#if orbOpen}
      <!-- J20 : onglet « Orbe », par-dessus la conversation (gardée montée), sous l'aperçu global. -->
      <OrbTab
        feed={orbFollowed?.graph?.log ?? null}
        label={orbFollowed?.label ?? "Aucune conversation"}
        title={orbFollowed?.title ?? ""}
        busy={orbFollowed?.busy ?? false}
        shown={orbActive}
        notice={orbNotice}
        bind:selected={orbSelected}
        onaction={(mode, card) => void orbAction(mode, card)}
      />
    {/if}
    <div class="left">
      {#if phase === "projects"}
        <ProjectPicker
          onpick={(path) => {
            projectPath = path;
            phase = "sessions";
          }}
        />
      {:else if phase === "sessions" && projectPath}
        {@const path = projectPath}
        <SessionPicker
          cwd={path}
          openSessions={tabs.map((t) => t.store.cliSessionId).filter((x): x is string => x !== null)}
          onnew={() => void startNew(path)}
          onpick={(id) => void resume(path, id)}
          oncancel={() => (phase = "projects")}
        />
      {:else}
        {#if startFailed}
          <!-- Échec du démarrage (plan 1.9) : réessayer, ou revenir aux sélecteurs. -->
          <div class="start-failed term" data-testid="start-failed">
            <button data-testid="start-retry" onclick={() => retryStart()}>Réessayer</button>
            {#if startFailed.timedOut && (startFailed.patience ?? 1) < MAX_START_PATIENCE}
              <!-- claude.exe n'a pas répondu à `initialize` à temps : attente doublée. -->
              <button data-testid="start-retry-longer" onclick={() => retryStart(true)}>Réessayer avec plus de temps</button>
            {/if}
            <button data-testid="start-back" onclick={backToSelectors}>Revenir aux sélecteurs</button>
          </div>
        {/if}
        <Conversation {store} {verbose} bind:this={conversation} />
        <!-- Vue détaillée (Ctrl+O) : la barre « Showing detailed transcript » de la
             conversation remplace la saisie et la ligne d'état, comme le TUI (03b). -->
        {#if store.question && tabKind !== "improve"}
          <!-- La carte prend la place de la saisie et de la ligne d'état (`07`). -->
          <QuestionCard
            bind:this={card}
            question={store.question}
            onanswer={answer}
            onskip={skipQuestion}
            onchat={chatAboutQuestion}
          />
        {:else if !verbose}
          {#if tabKind === "improve"}
            <!-- J16 : état du cycle, « Valider », « Annuler l'amélioration », confirmation de fermeture. -->
            <ImproveControls
              status={activeImprove}
              {repoPath}
              confirming={closeConfirm}
              onvalidate={() => (improveId && selfUpdate ? selfUpdate.improveValidate(improveId) : Promise.resolve())}
              oncancel={() => (improveId && selfUpdate ? selfUpdate.improveCancel(improveId) : Promise.resolve())}
              onabandon={abandonImprove}
              oncontinue={() => {
                closeConfirm = false;
                prompt?.focus();
              }}
            />
          {/if}
          {#if tabKind === "conversation"}
            <!-- J19 : formulaires qui attendent une réponse, rappelés au-dessus de la saisie. -->
            <FormReminder forms={store.forms.open} agents={store.agents} onreveal={(id) => conversation?.revealForm(id)} />
          {/if}
          <Prompt
            bind:this={prompt}
            bind:draft
            bind:pickerOpen
            disabled={tabKind === "improve" ? improveBlocked !== null : !ready || store.status === "Exited"}
            {placeholder}
            hint={keys.hint ?? notice}
            {history}
            models={tabKind === "improve" ? [] : store.meta.models}
            currentModel={store.meta.model}
            onsubmit={submit}
            onslash={() => openPalette("slash")}
            onpick={(m) => void applyModel(m)}
            oninputchange={() => keys.disarm()}
            palette={paletteOpen ? { entries: paletteItems, sel: paletteSel, nameWidth: paletteNameWidth } : null}
            onpalettemove={movePalette}
            onpalettechoose={choosePalette}
          />
          <div class="status-wrap">
            {#if remoteOpen && tabKind === "conversation"}
              <RemoteAccess
                bridge={store.bridge}
                error={remoteError}
                pending={remoteBusy}
                onopen={openRemoteUrl}
                oncut={() => void cutRemote(store, mainKey())}
                onclose={() => {
                  remoteOpen = false;
                  prompt?.focus();
                }}
              />
            {/if}
            <StatusLine
              {store}
              core={coreView}
              {corePending}
              {coreError}
              oncore={(k) => void onCoreAction(k)}
              remoteDisabled={remoteReason}
              remotePending={remoteBusy}
              onremote={() => void toggleRemote()}
              onremoteshow={() => (remoteOpen = !remoteOpen)}
            />
          </div>
        {/if}
      {/if}
    </div>
    <AgentColumn {store} width="430px" detail bind:selected={agentDetail} bind:open={agentsOpen}
      orb={tabKind === "conversation" && phase === "start"
        ? { feed: graphOf(store)?.log ?? null, busy, paused: orbActive, onopen: openOrb }
        : null}
      bind:doneOpen={agentsDoneOpen}
      bind:waitingOpen={agentsWaitingOpen}
      bind:runningOpen={agentsRunningOpen}
    />
  </div>
  <!-- Barre d'état (maquette J15) : segments en flèche. -->
  <footer>
    {#if UI_HASH}
      <span class="seg accent first" data-testid="ui-hash" title="Interface exécutée"
        >ui {UI_HASH.slice(0, 7)}{uiInfo ? (uiInfo.source === "disk" ? " (disque)" : " (embarquée)") : ""}</span
      >
    {/if}
    <span class="seg surface path" class:alone={!UI_HASH}>{tabKind === "improve" ? (store.meta.cwd ?? cwd) : cwd}</span>
    <!-- data-* : mesures de la recette sur l'exe (J14 : lignes, trous de seq). -->
    <span
      class="mid"
      data-testid="footer-status"
      data-rows={store.rows.length}
      data-gaps={store.gaps}
      data-last-seq={store.lastSeq}>{store.status} · {store.rows.length} lignes</span
    >
    <span class="seg surface rev" title="Latence d'affichage d'un token (médiane)">p50 {p50} ms</span>
    <!-- Le bouton Clair/Sombre est posé sur le segment p95 (maquette J15). -->
    <span class="seg accent rev last">
      <span title="Latence d'affichage d'un token (95 %)">p95 {p95} ms</span>
      <ThemeToggle />
    </span>
  </footer>
</main>

<style>
  main {
    display: flex;
    flex-direction: column;
    height: 100%;
    background: var(--bg);
  }
  .split {
    position: relative;
    flex: 1 1 auto;
    min-height: 0;
    display: flex;
  }
  .left {
    flex: 1 1 auto;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  /* J18 : la bulle de l'accès mobile s'ouvre au-dessus de la ligne d'état. */
  .status-wrap {
    position: relative;
    flex: none;
  }
  .start-failed {
    flex: none;
    display: flex;
    gap: 2ch;
    padding: var(--t-lh) 1ch 0;
  }
  .start-failed button {
    background: var(--t-bg);
    color: var(--t-fg);
    border: 1px solid var(--tree);
    font: inherit;
    padding: 0 1ch;
    cursor: pointer;
  }
  .start-failed button:focus-visible {
    outline: 1px solid var(--t-fg);
  }
  .banner {
    padding: 2px 1ch;
    color: var(--warn);
    background: var(--warn-bg);
    border-bottom: 1px solid var(--rule);
  }
  .banner.error {
    color: var(--danger);
    background: var(--danger-bg);
  }
  .banner.host {
    display: flex;
    gap: 2ch;
    align-items: baseline;
  }
  .banner.host button {
    background: var(--t-bg);
    color: var(--t-fg);
    border: 1px solid var(--tree);
    font: inherit;
    padding: 0 1ch;
    cursor: pointer;
  }
  footer {
    flex: 0 0 auto;
    display: flex;
    align-items: stretch;
    height: 24px;
    font-size: 12px;
    background: var(--bar);
    white-space: nowrap;
  }
  .seg {
    display: flex;
    align-items: center;
    min-width: 0;
    overflow: hidden;
  }
  .seg.accent {
    background: var(--accent-grad);
    color: var(--on-accent);
    font-weight: 700;
  }
  .seg.surface {
    background: var(--surface);
    color: var(--fg);
  }
  .seg.first {
    flex: 0 0 auto;
    padding: 0 18px 0 12px;
    clip-path: polygon(0 0, calc(100% - 10px) 0, 100% 50%, calc(100% - 10px) 100%, 0 100%);
  }
  .seg.path {
    flex: 0 1 auto;
    padding: 0 20px 0 16px;
    margin-left: -8px;
    text-overflow: ellipsis;
    clip-path: polygon(0 0, calc(100% - 10px) 0, 100% 50%, calc(100% - 10px) 100%, 0 100%, 10px 50%);
  }
  .seg.rev {
    flex: 0 0 auto;
    padding: 0 12px 0 20px;
    clip-path: polygon(10px 0, 100% 0, 100% 100%, 10px 100%, 0 50%);
  }
  /* Sans hash d'interface : le dossier ouvre la barre, sans encoche à gauche. */
  .seg.path.alone {
    margin-left: 0;
    clip-path: polygon(0 0, calc(100% - 10px) 0, 100% 50%, calc(100% - 10px) 100%, 0 100%);
  }
  .seg.last {
    gap: 10px;
    padding-right: 3px;
    margin-left: -8px;
  }
  .mid {
    flex: 1 1 auto;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0 1ch;
    color: var(--muted);
    overflow: hidden;
  }
</style>
