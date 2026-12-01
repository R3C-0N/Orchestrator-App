//! Cœur de l'application : pilote `claude.exe` en stream-json et relaie des
//! `CoreEvent` normalisés à l'interface Svelte.

pub mod api;
pub mod archive;
pub mod build_info;
pub mod colors;
pub mod errors;
pub mod host;
pub mod logging;
pub mod process;
pub mod protocol;
pub mod selfupdate;
pub mod sessions;
pub mod state;
pub mod ui;

use api::archive as archive_cmd;
use api::commands::{self, AppState};
use api::files;
use api::self_update;
use tauri::Manager;

pub fn run() {
    // Identité de l'exe lancé (taille, date) : `/ameliorer` est refusé s'il
    // est remplacé sur disque pendant que l'app tourne (installation).
    self_update::record_running_exe();
    // Journal dans %LOCALAPPDATA%\orchestrator\logs (plan 1.9) ; l'app
    // continue sans journal s'il est indisponible.
    logging::init();

    // `<app> .` : le premier argument devient le cwd de claude.exe ; sans
    // argument, l'interface ouvre le sélecteur des projets (décision 11).
    // `--restored <id>` (relance par le lanceur de mise à jour, J17) est
    // ignoré ici et lu par `take_restored`.
    let launch = sessions::launch_dir_from_args(std::env::args());
    if let Some(e) = &launch.error {
        tracing::warn!("dossier de projet en argument inutilisable : {e}");
    }
    // J17 : état des onglets confié avant une mise à jour du cœur
    // (`restart.json`, lu et effacé une seule fois).
    let restored = self_update::take_restored(std::env::args());
    let mut state = AppState::with_launch(launch);
    state.launch.restored = restored;
    // J17 : les commandes de sessions attendent le choix du backend (hôte
    // de sessions ou app), fait dans `setup` ; posé avant que la page
    // puisse appeler une commande.
    state.begin_backend_choice();

    // J14 : interface servie depuis %LOCALAPPDATA%\orchestrator\ui (version
    // active valide), sinon l'interface embarquée, en bloc (décision 15). Le
    // watchdog de démarrage (15 s) s'arme au premier chargement de
    // `/index.html` ; celui de la bascule (5 s) à chaque activation.
    let mut context = tauri::generate_context!();
    let ui = ui::UiHost::new(
        ui::UiHost::default_root()
            .unwrap_or_else(|| std::env::temp_dir().join("orchestrator").join("ui")),
    );
    // Verrous de build laissés par un arrêt brutal : aucun build ne tourne.
    self_update::clear_orphan_build_locks(ui.root());
    // Version active construite pour un autre contrat ou par un autre exe
    // (exe réinstallé, ou recompilé après une « relance requise ») : jamais
    // servie, retour à une servable ou à l'embarquée (spec, règle de
    // démarrage). Pas en `tauri dev` : l'interface vient de Vite, et le
    // dossier des versions est celui de l'app installée.
    if !cfg!(dev) {
        self_update::leave_incompatible_ui(&ui, build_info::CONTRACT, build_info::BUILD_COMMIT);
    }
    ui.install_assets(&mut context);

    let app = tauri::Builder::default()
        .manage(state)
        .manage(ui)
        .manage(selfupdate::SelfUpdate::default())
        .register_uri_scheme_protocol(ui::visual::SCHEME, ui::visual::handler)
        .setup(|app| {
            // Clone de l'app en tâche de fond, cycle d'amélioration géré.
            self_update::setup(app.handle());
            // J21 : archivage des fils d'agents interrompu (arrêt brutal) :
            // terminé ou annulé proprement (`archive::manifest`).
            tauri::async_runtime::spawn_blocking(archive::recover_system);
            // J17 : sessions principales dans l'hôte de sessions (lancé au
            // besoin), sinon dans l'app. Borné : au-delà, sessions dans
            // l'app, pour ne jamais bloquer les commandes.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppState>();
                let policy = commands::BackendPolicy::from_env();
                if tokio::time::timeout(BACKEND_CHOICE_TIMEOUT, state.choose_backend(policy))
                    .await
                    .is_err()
                {
                    let reason = format!(
                        "pas de réponse de l'hôte de sessions en {} s",
                        BACKEND_CHOICE_TIMEOUT.as_secs()
                    );
                    tracing::warn!("{reason} : sessions dans l'app");
                    state.choose_local_instead(reason);
                }
            });
            Ok(())
        })
        // Rechargement de la webview (J14, décision 15) : les sessions sont
        // détachées, pas fermées ; la nouvelle page s'y rattache par
        // `attach_sessions`, sinon elles sont fermées après 60 s. Appel
        // direct (pas de tâche) : la génération de page avance avant que la
        // nouvelle page puisse appeler `attach_sessions`.
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Started {
                // Thread de la webview : contexte du runtime pour la
                // fermeture différée (`tokio::spawn`).
                let rt = tauri::async_runtime::handle();
                let _enter = rt.inner().enter();
                webview.app_handle().state::<AppState>().detach_all();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_launch_info,
            commands::start_session,
            commands::send_message,
            commands::interrupt,
            commands::set_model,
            commands::remote_control,
            commands::open_url,
            files::open_path,
            archive_cmd::session_footprint,
            archive_cmd::archive_subagents,
            archive_cmd::restore_archive,
            archive_cmd::clear_archives,
            archive_cmd::archived_threads,
            commands::answer_question,
            commands::form_answer,
            commands::form_resend,
            commands::skip_question,
            commands::list_projects,
            commands::list_sessions,
            commands::load_history,
            commands::stop_session,
            commands::get_diagnostics,
            commands::attach_sessions,
            self_update::ui_ready,
            self_update::get_ui_info,
            self_update::improve_start,
            self_update::improve_cancel,
            self_update::ui_rollback,
            self_update::improve_send,
            self_update::improve_validate,
            self_update::improve_interrupt,
            self_update::improve_dismiss,
            self_update::prepare_restart,
            self_update::restart_now,
            self_update::core_build_retry,
        ])
        .build(context)
        .expect("échec de la construction de l'app Tauri");

    app.run(|handle, event| {
        if let tauri::RunEvent::Exit = event {
            // Fermer stdin, attendre 3 s, puis fermer le Job Object (plan 1.9).
            // Si l'app est tuée brutalement, le noyau ferme le Job : même effet.
            // J17 : sessions de l'hôte arrêtées aussi (`StopAll`), sauf après
            // `HoldForRestart` (redémarrage avec rattachement : l'hôte les
            // garde). En repli (hôte changé), elles sont arrêtées : la
            // nouvelle app les reprend par `--resume`.
            let state = handle.state::<AppState>();
            if let Some(core) = handle.try_state::<self_update::CoreUpdate>() {
                if core.0.is_installing() {
                    tracing::info!("fermeture pour la mise à jour du cœur");
                }
            }
            tauri::async_runtime::block_on(state.stop_all());
        }
    });
}

/// J17 : délai du choix du backend au démarrage (connexion à l'hôte, ou son
/// lancement) ; au-delà, sessions dans l'app.
const BACKEND_CHOICE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
