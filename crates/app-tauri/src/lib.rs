//! `app-tauri` (Track C): Tauri v2 desktop shell, dual-window manager, tray, and thin IPC commands.

mod aivis_runtime;
pub mod commands;
mod live2d;
mod memory_scheduler;
mod runtime;
mod screen_peek;
mod shortcuts;
#[cfg(windows)]
mod single_instance;
mod smtc;
pub mod tray;
pub mod window;

use std::path::PathBuf;

pub use runtime::AppState;
use specta_typescript::Typescript;
use tauri::Manager;
use tauri_specta::{collect_commands, Builder};

pub fn specta_builder() -> Builder<tauri::Wry> {
    Builder::<tauri::Wry>::new()
        .commands(collect_commands![
            commands::app::get_app_health,
            commands::voice_commands::list_smtc_sessions,
            commands::voice_commands::execute_smtc_command,
            commands::voice_commands::match_voice_command,
            commands::voice_commands::report_avatar_capabilities,
            commands::voice_commands::get_avatar_capabilities,
            commands::voice_commands::reset_pet_window_zoom,
            commands::app::get_config,
            commands::app::list_characters,
            commands::app::switch_character,
            commands::app::upsert_character,
            commands::app::duplicate_character,
            commands::app::delete_character,
            commands::app::get_avatar_frame_rates,
            commands::app::save_avatar_frame_rates,
            commands::app::update_config,
            commands::app::patch_pet_ui,
            commands::audio::synthesize_wake_reply,
            commands::app::get_shortcut_defaults,
            commands::app::get_inactive_shortcuts,
            commands::app::open_settings_window,
            commands::app::set_pet_click_through,
            commands::app::set_pet_hover_ptt_active,
            commands::app::hide_settings_window,
            commands::app::get_pet_cursor_position,
            commands::app::begin_pet_drag,
            commands::app::zoom_pet_window,
            commands::app::show_pet_context_menu,
            commands::app::set_bubble_visible,
            commands::app::set_pet_toolbar_height,
            commands::app::set_bubble_geometry,
            commands::app::get_bubble_geometry,
            commands::app::begin_bubble_drag,
            commands::aivis::get_aivis_status,
            commands::aivis::start_aivis_engine,
            commands::aivis::stop_aivis_engine,
            commands::aivis::delete_aivis_engine,
            commands::aivis::is_aivis_engine_managed,
            commands::aivis::get_aivis_installation,
            commands::aivis::pick_aivis_engine_directory,
            commands::aivis::inspect_aivis_cuda_status,
            commands::aivis::pick_aivis_cuda_engine_directory,
            commands::aivis::import_aivmx,
            commands::aivis::download_aivis_engine,
            commands::aivis::cancel_aivis_download,
            commands::aivis::open_aivis_website,
            commands::audio::list_tts_speakers,
            commands::audio::list_voice_personas,
            commands::audio::fetch_voice_persona_sample,
            commands::audio::preview_tts,
            commands::voice_clone::inspect_voice_clone_sample,
            commands::voice_clone::create_cloned_voice,
            commands::voice_clone::list_cloned_voices,
            commands::voice_clone::delete_cloned_voice,
            commands::voice_clone::start_system_audio_capture,
            commands::voice_clone::stop_system_audio_capture,
            commands::voice_clone::cancel_system_audio_capture,
            commands::audio::resolve_tts_request,
            commands::audio::preload_tts,
            commands::audio::synthesize_tts,
            commands::audio::start_continuous_conversation,
            commands::audio::stop_continuous_conversation,
            commands::audio::ack_continuous_utterance,
            commands::audio::release_continuous_turn,
            commands::audio::accept_wake_reply,
            commands::audio::finish_wake_reply,
            commands::audio::set_hard_mute,
            commands::audio::notify_tts_playback_state,
            commands::audio::get_wake_status,
            commands::audio::test_wake_phrase_g2p,
            commands::audio::set_wake_exclusive_hold,
            commands::audio::push_tts_reference_envelope,
            commands::audio::get_mic_status,
            commands::audio::start_mic_recording,
            commands::audio::stop_mic_and_transcribe,
            commands::audio::cancel_mic_recording,
            commands::audio::tokenize_jp,
            commands::audio::furigana_jp,
            commands::chat::run_chat_turn,
            screen_peek::capture_and_peek_screen,
            commands::chat::lookup_word,
            commands::chat::enrich_word,
            commands::chat::list_scenes,
            commands::chat::get_active_scene,
            commands::chat::set_active_scene,
            commands::chat::test_llm_connection,
            commands::chat::generate_persona_reading,
            commands::chat::generate_character_wake_replies,
            commands::chat::list_provider_models,
            commands::chat::clear_chat_history,
            commands::chat::get_chat_generation,
            commands::chat::list_recent_chat_turns,
            commands::chat::update_recent_chat_turn_user_text,
            commands::chat::delete_recent_chat_turn,
            commands::chat::get_chat_session_summary,
            commands::chat::upsert_memory_episode,
            commands::study::get_vocab_daily_batch,
            commands::study::submit_vocab_answer,
            commands::study::advance_vocab_day,
            commands::study::get_pattern_daily_batch,
            commands::study::submit_pattern_answer,
            commands::study::get_memory_profile,
            commands::study::save_memory_profile,
            commands::study::list_memory_episodes_page,
            commands::study::delete_memory_episode,
            commands::study::extract_memory_from_recent,
            commands::study::list_wordbook,
            commands::study::delete_wordbook_entry,
            commands::study::list_pattern_progress,
            commands::assets::list_asset_manifest,
            commands::backgrounds::list_bubble_backgrounds,
            commands::backgrounds::save_bubble_background,
            commands::backgrounds::patch_bubble_backgrounds,
            commands::backgrounds::delete_bubble_background,
            commands::assets::download_asset,
            commands::assets::set_jp_dictionary_engine,
            commands::assets::save_network_settings,
            commands::assets::delete_asset,
            commands::assets::cancel_asset_download,
            commands::assets::import_local_asset,
            commands::assets::import_local_asset_report,
            commands::assets::import_dropped_resources,
            commands::assets::import_v1_data,
            commands::assets::list_recent_logs,
            commands::assets::open_data_dir,
            commands::assets::get_asset_paths,
            commands::assets::open_models_dir,
            commands::assets::clear_app_cache,
            commands::assets::export_data_backup,
            commands::live2d::import_live2d_core,
            commands::live2d::import_live2d_model,
            commands::live2d::list_live2d_models,
            commands::live2d::select_live2d_model,
            commands::live2d::delete_live2d_model,
        ])
        .typ::<nihonco_core::dto::DownloadProgressEvent>()
        .typ::<nihonco_core::dto::VoiceSampleProgress>()
        .typ::<aivis_runtime::AivisDownloadProgress>()
}

pub fn export_typescript_bindings_to(output_path: &PathBuf) -> Result<(), String> {
    let builder = specta_builder();
    let ts = Typescript::default()
        .header("// @ts-nocheck\n// Auto-generated by tauri-specta. DO NOT EDIT MANUALLY.\n");
    builder
        .export(ts, output_path)
        .map_err(|e| format!("failed to export TypeScript bindings: {e}"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = specta_builder();

    let desktop = tauri::Builder::default();
    #[cfg(windows)]
    let desktop = desktop.plugin(single_instance::init());
    desktop
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| shortcuts::handle(app, shortcut, event.state))
                .build(),
        )
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            #[cfg(debug_assertions)]
            {
                let bindings_path =
                    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/src/bindings.ts");
                export_typescript_bindings_to(&bindings_path)
                    .expect("exporting web/src/bindings.ts should succeed");
            }
            app.manage(AppState::new(app)?);
            app.manage(nihonco_audio::loopback::SystemAudioCapture::default());
            app.manage(shortcuts::Shortcuts::default());
            shortcuts::Shortcuts::init(app.handle())?;
            builder.mount_events(app);
            window::init_windows(app)?;
            app.state::<AppState>().set_pet_visible(true)?;
            runtime::wake::start(app.handle().clone())?;
            app.state::<AppState>()
                .start_mic_warmup(app.handle().clone());
            tray::setup_tray(app)?;
            #[cfg(windows)]
            app.state::<single_instance::Primary>()
                .listen(app.handle().clone())?;
            app.state::<AppState>()
                .memory_scheduler
                .start(app.handle().clone());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Nihonco V2 Tauri application")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested { .. } => {
                app.state::<AppState>().memory_scheduler.shutdown();
            }
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } if label == "pet" => {
                let state = app.state::<AppState>();
                state.memory_scheduler.shutdown();
                state.stop_conversation_for_destroyed_pet(app);
            }
            tauri::RunEvent::Exit => {
                #[cfg(windows)]
                app.state::<single_instance::Primary>().stop();
                let state = app.state::<AppState>();
                state.memory_scheduler.shutdown();
                state.aivis.shutdown();
            }
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_typescript_bindings() {
        let bindings_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/src/bindings.ts");
        export_typescript_bindings_to(&bindings_path)
            .expect("exporting web/src/bindings.ts should succeed");
        assert!(
            bindings_path.exists(),
            "bindings.ts must exist at {}",
            bindings_path.display()
        );
    }
}

#[cfg(test)]
mod test_http;
