// Inget konsolfönster på Windows i release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activity;
mod agents;
mod app;
mod chat;
mod chat_link;
mod commands;
mod delegation;
mod desktop;
mod frame;
mod instance;
use sc_core::markdown;
mod open_file;
mod overview;
mod pair_phone;
mod permissions;
mod phones;
mod presence;
use sc_core::questions;
mod relay;
mod remote;
mod remote_control;
mod screenshot;
mod selection;
mod settings;
use sc_core::side;
mod sync;
mod ui;
mod update;
mod usage;
mod vm_setup;
mod voice;
mod workflow;

use app::{App, with_app};
use uuid::Uuid;

slint::include_modules!();

fn uuid(s: &str) -> Option<Uuid> {
    Uuid::parse_str(s).ok()
}

fn main() -> anyhow::Result<()> {
    // Ledaren startar oss som MCP-server: `simplecoding mcp`.
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        return sc_mcp::serve_stdio();
    }
    if let Some(dir) = std::env::var_os("SIMPLECODING_SCREENSHOT") {
        return screenshot::run(std::path::Path::new(&dir));
    }
    let data_dir = sc_core::data_dir();
    sc_core::private::own_dir(&data_dir)?;
    let mut args = std::env::args_os().skip(1);
    let handover = if args.next().as_deref() == Some(std::ffi::OsStr::new("--after-update")) {
        Some(serde_json::from_str::<update::Handover>(
            &args.next().unwrap_or_default().to_string_lossy(),
        )?)
    } else {
        None
    };
    let hidden = handover.as_ref().is_some_and(|s| s.hidden);
    let lock = if handover.is_some() {
        Some(instance::handover(&data_dir)?)
    } else {
        instance::acquire(&data_dir)?
    };
    let Some(_instance_lock) = lock else {
        return Ok(());
    };
    let store_path = delegation::db_path();
    // Måste avgöras före Store::open, som skapar databasen.
    let first_start =
        sc_core::config::is_first_start(sc_core::config::path().as_deref(), &store_path);
    let store = sc_store::Store::open(&store_path)
        .map_err(|e| anyhow::anyhow!("could not open {}: {e}", store_path.display()))?;
    app::helpers::recover_startup(&store);
    let (mut config, config_error) = match sc_core::config::load() {
        Ok(c) => (c, None),
        Err(e) => (Default::default(), Some(format!("{e:#}"))),
    };
    if first_start {
        config.awaiting_first_provider = true;
        // Sparas direkt: nästa start har en databas men ska visa samma sak tills något läggs till.
        let marker = sc_core::config::Config {
            awaiting_first_provider: true,
            ..Default::default()
        };
        let _ = sc_core::config::save(&marker);
    }

    update::cleanup();
    let mut backend = slint::BackendSelector::new();
    // ClearType-text finns bara i vår kopia av mjukvarurenderaren (vendor/), som dessutom slipper
    // ladda grafikdrivrutinen. SLINT_BACKEND gäller fortfarande om den är satt.
    let software = cfg!(windows) && std::env::var_os("SLINT_BACKEND").is_none();
    if software {
        backend = backend.renderer_name("software".into());
    }
    if handover.is_some() {
        backend = backend.with_winit_window_attributes_hook(|attrs| attrs.with_active(false));
    }
    if software || handover.is_some() {
        backend.select()?;
    }
    let window = MainWindow::new()?;
    window.set_app_version(update::VERSION.into());
    // Måste sättas före show(), annars skapas fönstret med systemets ram.
    window.set_custom_frame(cfg!(windows));
    window.invoke_set_theme(app::theme_index(&config));
    wire(&window);
    let mut app = App::new(window.clone_strong(), store, config);
    voice::set_language(app.config.voice_language);
    // Bara den riktiga appen hämtar röstmodellen på egen hand.
    voice::start_background_downloads();
    // Bara den riktiga appen får mäta och rensa den delade byggcachen.
    app.build_cache.root = sc_adapters::shared_target_root();
    if let Some(e) = config_error {
        app.status(format!("Configuration error: {e}"));
    }
    app::install(app);
    if let Some(state) = handover {
        state.restore_window(window.window());
        with_app(|a| {
            if let Some(id) = state.chat {
                if a.store.task(id).ok().flatten().is_some() {
                    a.select_task(id);
                } else {
                    a.select_chat(id);
                }
            }
            if hidden {
                a.background.enter();
            }
        });
    }
    let enabled_for_models = with_app(|a| a.config.enabled_providers())
        .unwrap_or_else(|| sc_core::Provider::ALL.to_vec());
    agents::fetch_models(enabled_for_models);
    sc_adapters::update::keep_current_filtered(
        || {
            sc_core::config::load()
                .unwrap_or_default()
                .enabled_providers()
        },
        || {
            app::post(|a| {
                let enabled = a.config.enabled_providers();
                agents::fetch_models(enabled);
            });
        },
    );
    with_app(remote::reattach);
    // Förfallna lokala väckningar och hjälparrapporter körs direkt vid start.
    with_app(App::poll_wakeups);
    with_app(App::poll_helper_reports);

    // Kvoten på startsidan: läs nu och håll texterna ("om 2 h") aktuella.
    with_app(|a| overview::probe(a, false));
    let overview_timer = slint::Timer::default();
    overview_timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(60),
        || {
            with_app(overview::tick);
        },
    );
    let tasks_timer = slint::Timer::default();
    tasks_timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(1),
        || {
            with_app(App::poll_tasks);
            with_app(remote::poll);
            // Fångar det som ändras utan att chatten ritas om, t.ex. en VM som tappas.
            with_app(|a| a.show_continue());
            with_app(|a| {
                if a.config.update_automatically
                    && a.window.get_update_state() == "ready"
                    && a.ready_for_update()
                {
                    update::restart(a);
                } else {
                    a.poll_background();
                }
            });
        },
    );

    // Ledarnas beställningar av hjälpagenter tas utan att ledaren märker någon väntan.
    let helper_timer = slint::Timer::default();
    helper_timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(300),
        || {
            with_app(App::host_helpers);
        },
    );

    // Sync var femte minut och direkt vid start, om en server är inställd.
    with_app(|a| sync::start_with(a, true));
    let sync_timer = slint::Timer::default();
    sync_timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(300),
        || {
            with_app(|a| sync::start_with(a, true));
        },
    );

    // Ny version? Vid start och var sjätte timme.
    with_app(|a| update::check(a, false));
    let update_timer = slint::Timer::default();
    update_timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(6 * 3600),
        || {
            with_app(|a| update::check(a, false));
        },
    );

    activity::app_input();
    window.invoke_focus_input();
    let _desktop_timer = desktop::init(&data_dir);
    let result = (if hidden { Ok(()) } else { window.show() })
        .and_then(|()| slint::run_event_loop_until_quit());
    with_app(App::stop_all);
    app::uninstall();
    drop(_instance_lock);
    result?;
    Ok(())
}

/// Kopplar UI:ts callbacks till appen.
fn wire(w: &MainWindow) {
    settings::wire(w);
    frame::wire(w);
    app::chat_select::wire(w);
    w.global::<ChatClipboard>().on_copy(|text| {
        if let Err(error) = agents::copy_text(text.to_string()) {
            with_app(|a| a.status(format!("Could not copy: {error}")));
        }
    });
    w.global::<ChatLinks>().on_open(|url| {
        with_app(|a| a.open_link(&url));
    });
    w.on_open_link(|url| {
        with_app(|a| a.open_link(&url));
    });
    {
        let weak = w.as_weak();
        w.global::<ChatLinks>().on_preview_image(move |img, path| {
            if let Some(w) = weak.upgrade() {
                w.set_lightbox_image(img);
                w.set_lightbox_path(path);
                w.set_lightbox_open(true);
            }
        });
    }
    w.window().on_close_requested(|| {
        // Är appen upptagen just nu ligger fönstret kvar, annars kunde den bli osynlig men igång.
        with_app(App::on_close_requested).unwrap_or(slint::CloseRequestResponse::KeepWindowShown)
    });
    w.on_search_changed(|t| {
        with_app(|a| a.search(&t));
    });
    w.on_select_chat(|id| {
        if let Some(id) = uuid(&id) {
            with_app(|a| a.select_chat(id));
        }
    });
    w.on_toggle_project(|id| {
        if let Ok(id) = id.parse() {
            with_app(|a| a.toggle_project(id));
        }
    });
    w.on_select_project(|id| {
        if let Some(id) = uuid(&id) {
            with_app(|a| a.select_project(id));
        }
    });
    w.on_new_chat(|project| {
        with_app(|a| a.new_chat(uuid(&project)));
    });
    w.on_delete_chat(|id| {
        if let Some(id) = uuid(&id) {
            with_app(|a| a.request_delete_chat(id));
        }
    });
    w.on_confirm_delete_chat(|id| {
        if let Some(id) = uuid(&id) {
            with_app(|a| a.confirm_delete_chat(id));
        }
    });
    w.on_pick_mode(|i| {
        with_app(|a| a.pick_mode(i.max(0) as usize));
    });
    w.on_keep_planning(|key| {
        with_app(|a| a.keep_planning(&key));
    });
    w.on_carry_out_plan(|| {
        with_app(App::carry_out_plan);
    });
    w.on_dismiss_plan(|| {
        with_app(App::dismiss_plan);
    });
    w.on_zoom_step(|direction| {
        with_app(|a| a.zoom(direction));
    });
    w.on_add_project(|path, target| {
        with_app(|a| a.add_project(&path, target.max(0) as usize));
    });
    w.on_toggle_run(|start| {
        with_app(|a| a.toggle_run(start.max(0) as usize));
    });
    w.on_show_earlier(|| {
        with_app(App::show_earlier);
    });
    w.on_toggle_item(|i| {
        with_app(|a| a.toggle_item(i.max(0) as usize));
    });
    w.on_answer_approval(|key, allow, always| {
        with_app(|app| {
            if let Some(s) = app.current_session() {
                app.answer_approval(
                    s.id,
                    sc_core::ApprovalAnswer::new(key.to_string(), allow, always),
                    "Desktop",
                );
            }
        });
    });
    w.on_queue_action(|key, now| {
        with_app(|app| {
            if let Some(s) = app.current_session()
                && let Some(key) = uuid(&key)
            {
                app.queue_action(s.id, key, now);
            }
        });
    });
    w.on_send(|text| {
        with_app(|a| a.send(&text));
    });
    w.on_stop(|| {
        with_app(App::stop);
    });
    w.on_continue_chat(|| {
        with_app(App::continue_chat);
    });
    w.on_leader_changed(|i| {
        with_app(|a| a.leader_changed(i.max(0) as usize));
    });
    w.on_install_agent(|i| {
        with_app(|a| agents::install_row(a, i));
    });
    w.on_agent_login(|i, copy| {
        with_app(|a| agents::action(a, i, copy));
    });
    w.on_logout_agent(|i| {
        with_app(|a| agents::logout(a, i));
    });
    w.on_add_agent_account(|p, label| {
        with_app(|a| agents::add_account(a, p, &label));
    });
    w.on_remove_agent_account(|i| {
        with_app(|a| agents::remove_account(a, i));
    });
    w.on_disable_provider(|p| {
        with_app(|a| agents::disable_provider(a, p));
    });
    w.on_pick_model(|i| {
        with_app(|a| {
            let provider = a.provider_for_slot(a.window.get_leader_index().max(0) as usize);
            let list = a.catalog.get(provider);
            let id = list
                .get((i - 1) as usize)
                .map(|(id, _)| id.clone())
                .unwrap_or_default();
            a.window.set_custom_model(i as usize > list.len());
            a.window.set_model_text(id.as_str().into());
            a.model_edited(&id);
        });
    });
    w.on_model_edited(|t| {
        with_app(|a| a.model_edited(&t));
    });
    w.on_continue_toggled(|on| {
        with_app(|a| a.continue_toggled(on));
    });
    w.on_yolo_toggled(|on| {
        with_app(|a| a.yolo_toggled(on));
    });
    w.on_request_trust_folder(|| {
        with_app(|a| a.open_trust_confirmation());
    });
    w.on_confirm_trust_folder(|id| {
        if let Some(id) = uuid(&id) {
            with_app(|a| a.trust_chat_folder(id, true));
        }
    });
    w.on_untrust_folder(|| {
        with_app(|a| {
            if let Some(id) = a.current_session().map(|s| s.id) {
                a.trust_chat_folder(id, false);
            }
        });
    });
    w.on_reset_allowed_tools(|| {
        with_app(|a| {
            if let Some(id) = a.current_session().map(|s| s.id) {
                a.reset_allowed_tools(id);
            }
        });
    });
    w.on_remote_control_toggled(|on| {
        with_app(|a| a.remote_control_toggled(on));
    });
    w.on_switcher_query(|t| {
        with_app(|a| a.switcher_query(&t));
    });
    w.on_open_settings(|| {
        with_app(App::open_settings);
    });
    w.on_theme_changed(|i| {
        with_app(|a| a.theme_changed(i));
    });
    w.on_save_settings(|| {
        with_app(App::save_settings);
    });
    w.on_settings_closed(|| {
        with_app(App::settings_closed);
    });
    w.on_poll_voice(|| {
        with_app(App::poll_voice);
    });
    w.on_retry_voice_download(|| {
        with_app(App::retry_voice_download);
    });
    w.on_refresh_cli(|| {
        with_app(|a| a.refresh_cli());
    });
    w.on_sync_now(|| {
        with_app(App::sync_now);
    });
    w.on_archive_chat(|id, on| {
        if let Some(id) = uuid(&id) {
            with_app(|a| a.archive_chat(id, on));
        }
    });
    w.on_toggle_archived(|| {
        with_app(App::toggle_archived);
    });
    w.on_delete_project(|id| {
        if let Some(id) = uuid(&id) {
            with_app(|a| a.delete_project(id));
        }
    });
    w.on_pick_effort(|i| {
        with_app(|a| a.pick_effort(i.max(0) as usize));
    });
    w.on_pick_workflow(|i| {
        with_app(|a| a.pick_workflow(i.max(0) as usize));
    });
    w.on_open_workflows(|| {
        with_app(App::open_workflows);
    });
    app::rules::bind(w);
    w.on_wf_close_request(|| {
        with_app(App::wf_close_request);
    });
    w.on_wf_open_folder(|| {
        with_app(|a| a.wf_open_folder());
    });
    w.on_wf_select(|id, scope| {
        with_app(|a| a.wf_select(&id, &scope));
    });
    w.on_wf_start_edit(|| {
        with_app(App::wf_start_edit);
    });
    w.on_wf_draft_edited(|t| {
        with_app(|a| a.wf_draft_edited(&t));
    });
    w.on_wf_save(|| {
        with_app(App::wf_save);
    });
    w.on_wf_cancel_edit(|| {
        with_app(App::wf_cancel_edit);
    });
    w.on_wf_reset_default(|| {
        with_app(App::wf_reset_default);
    });
    w.on_wf_request_delete(|| {
        with_app(App::wf_request_delete);
    });
    w.on_wf_delete_confirm(|| {
        with_app(App::wf_delete_confirm);
    });
    w.on_wf_open_new(|| {
        with_app(App::wf_open_new);
    });
    w.on_wf_new_name_edited(|t| {
        with_app(|a| a.wf_new_name_edited(&t));
    });
    w.on_wf_new_scope_changed(|i| {
        with_app(|a| a.wf_new_scope_changed(i));
    });
    w.on_wf_create_new(|| {
        with_app(App::wf_create_new);
    });
    w.on_wf_discard_confirm(|save_first| {
        with_app(|a| a.wf_discard_confirm(save_first));
    });
    w.on_wf_discard_cancel(|| {
        with_app(App::wf_discard_cancel);
    });
    w.on_wf_ai_generate(|| {
        with_app(App::wf_ai_generate);
    });
    w.on_wf_ai_stop(|| {
        with_app(App::wf_ai_stop);
    });
    w.on_input_edited(|t| {
        with_app(|a| a.input_edited(&t));
    });
    w.on_send_side(|t| {
        with_app(|a| a.side_note(&t));
    });
    w.on_question_pick(|i| {
        with_app(|a| a.question_pick(i.max(0) as usize));
    });
    w.on_question_next(|t| {
        with_app(|a| a.question_next(&t));
    });
    w.on_question_back(|| {
        with_app(App::question_back);
    });
    w.on_question_recommended(|| {
        with_app(App::question_recommended);
    });
    w.on_question_dismiss(|| {
        with_app(App::question_dismiss);
    });
    w.on_recheck_presence(|| {
        with_app(App::recheck_presence);
    });
    w.on_toggle_chat_tasks(|id| {
        if let Some(id) = uuid(&id) {
            with_app(|a| a.toggle_chat_tasks(id));
        }
    });
    w.on_toggle_sidebar_group(|chat_id, group| {
        if let Some(chat_id) = uuid(&chat_id) {
            with_app(|a| a.toggle_sidebar_group(chat_id, &group));
        }
    });
    w.on_select_task(|id| {
        if let Some(id) = uuid(&id) {
            with_app(|a| a.select_task(id));
        }
    });
    w.on_back_to_parent(|| {
        with_app(App::back_to_parent);
    });
    w.on_open_home(|| {
        with_app(|a| {
            a.open_home();
            overview::probe(a, false);
        });
    });
    w.on_refresh_overview(|| {
        with_app(|a| {
            a.refresh_project_overview();
            overview::probe(a, true);
        });
    });
    w.on_rank_days_changed(|| {
        with_app(|a| overview::show(a));
    });
    w.on_open_home_project(|id| {
        if let Some(id) = uuid(&id) {
            with_app(|a| a.open_home_project(id));
        }
    });
    w.on_close_home_project(|| {
        with_app(|a| {
            a.close_home_project();
            overview::probe(a, false);
        });
    });
    w.on_open_notes(|| {
        with_app(App::open_notes);
    });
    w.on_open_notes_tab(|tab| {
        with_app(|a| a.open_notes_tab(tab));
    });
    w.on_select_notes_tab(|tab| {
        with_app(|a| a.select_notes_tab(tab));
    });
    w.on_toggle_notes_show_all(|all| {
        with_app(|a| a.set_notes_show_all(all));
    });
    w.on_toggle_note_item(|line| {
        with_app(|a| a.toggle_note_item(line));
    });
    w.on_refresh_notes(|| {
        with_app(App::refresh_notes);
    });
    w.on_toggle_diff_panel(|| {
        with_app(App::toggle_diff_panel);
    });
    w.on_set_git_whole(|whole| {
        with_app(|a| a.set_git_whole(whole));
    });
    w.on_open_git_file(|| {
        with_app(App::open_git_file);
    });
    w.on_refresh_actions(|| {
        with_app(App::refresh_actions);
    });
    w.on_toggle_action_run(|run| {
        with_app(|a| a.toggle_action_run(&run));
    });
    w.on_toggle_action_job(|job| {
        with_app(|a| a.toggle_action_job(&job));
    });
    w.on_show_action_log(|run, job| {
        with_app(|a| a.show_action_log(&run, &job));
    });
    w.on_open_action_url(|url| {
        // Aldrig en fil eller en annan sida, även om en VM skickar något annat.
        if sc_core::actions::is_run_url(&url) {
            with_app(|a| a.open_link(&url));
        }
    });
    w.on_clear_build_cache(|| {
        with_app(App::clear_build_cache);
    });
    w.on_close_action_log(|| {
        with_app(App::close_action_log);
    });
    w.on_refresh_git(|| {
        with_app(App::refresh_git);
    });
    w.on_switch_git_branch(|branch| {
        with_app(|a| a.switch_git_branch(&branch));
    });
    w.on_select_diff_file(|path| {
        with_app(|a| a.select_diff_file(&path));
    });
    w.on_new_standalone_chat(|| {
        with_app(App::new_standalone_chat);
    });
    w.on_pick_image(|| {
        with_app(App::pick_image);
    });
    w.on_paste_clipboard(|image_only| {
        let mut attached = false;
        with_app(|app| attached = app.paste_clipboard(image_only));
        attached
    });
    w.on_remove_image(|i| {
        with_app(|a| a.remove_pending_image(i.max(0) as usize));
    });
    w.on_toggle_voice(|| {
        with_app(App::toggle_voice);
    });
    w.on_check_update(|| {
        with_app(|a| update::check(a, true));
    });
    w.on_download_update(|| {
        with_app(|a| update::download(a));
    });
    w.on_restart_update(|| {
        with_app(update::restart);
    });
    w.on_open_usage(|| {
        with_app(usage::open);
    });
    w.on_show_usage(|| {
        with_app(usage::switch);
    });
    w.on_refresh_usage(|| {
        with_app(|a| usage::refresh(a, true));
    });
}
