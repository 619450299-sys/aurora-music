mod audio;
mod audio_meta;
mod boot_sound;
mod commands;
mod download;
mod logger;
mod library_health;
mod rename;
mod local_delete;
mod lrc;
mod media;
mod native_playback;
mod pcm_scale;
mod shutdown;
mod state;

use state::AppState;
use tauri::{Manager, WindowEvent};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // 单例放最前：第二次启动时把已有窗口拉到前台，避免两个实例同时写同一份 JSON
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.show();
                let _ = win.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        // 音频流协议：支持 Range + CORS，供 Web Audio 做真实频谱
        .register_asynchronous_uri_scheme_protocol("media", |_ctx, request, responder| {
            std::thread::spawn(move || {
                let response = media::handle(&request);
                responder.respond(response);
            });
        })
        .setup(|app| {
            let dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."));
            let st = AppState::load(dir);
            logger::init(&st.dir);
            // 嗅探规则：用户覆盖优先，校验失败自动回退默认（写日志）
            download::rules::init(&st.dir);
            native_playback::init(app.handle());
            // 下载队列：注入 AppHandle 并起常驻调度线程
            st.downloads.set_app(app.handle().clone());
            st.downloads.start();
            logger::log(&format!(
                "数据目录 {} · 歌曲 {} 首 · 歌单 {}",
                st.dir.display(),
                st.read(|d| d.songs.len()),
                st.read(|d| d.playlists.len())
            ));

            // 恢复上次窗口尺寸
            let w = st.get_u64("windowWidth", 1320);
            let h = st.get_u64("windowHeight", 860);
            app.manage(st);
            if let Some(win) = app.get_webview_window("main") {
                if (1080..=6000).contains(&w) && (700..=4000).contains(&h) {
                    let _ = win.set_size(tauri::LogicalSize::new(w as f64, h as f64));
                    let _ = win.center();
                }
            }

            // 透明 + 置顶 + 无边框的歌词窗口，某些 Windows 组合下创建即空白，
            // 这里显式关掉窗口阴影/圆角，避免与 DWM 叠加出黑框
            if let Some(lyr) = app.get_webview_window("lyrics") {
                let _ = lyr.set_always_on_top(true);
            }

            // 强杀兜底：只在退出门闩置位后才计时（照 WaveFlow 的"有界清理"）。
            // 正常优雅退出根本不会触发它。
            shutdown::arm_watchdog(app.handle());

            // 🔴 主窗口看门狗：本项目的 Tauri 2 上窗口事件实测不稳，
            // 轮询"主窗口还在不在"这个**可观测事实**做兜底。
            // WaveFlow 用 Builder::on_window_event 抓 CloseRequested/Destroyed，
            // 我们两条都留：事件先到就走事件，没到就靠这个轮询。
            {
                let h = app.handle().clone();
                std::thread::Builder::new()
                    .name("aurora-window-watch".into())
                    .spawn(move || loop {
                        std::thread::sleep(std::time::Duration::from_millis(400));
                        if shutdown::quitting() || h.get_webview_window("main").is_some() {
                            continue;
                        }
                        // 主窗口没了，且没人请求过退出 → 补一次。
                        shutdown::request_quit(&h, "主窗口消失（看门狗）");
                    })
                    .ok();
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_snapshot,
            commands::get_settings,
            commands::set_setting,
            commands::media_url,
            commands::import_files,
            commands::import_folder,
            commands::rescan_folders,
            commands::probe_durations,
            commands::reparse_titles,
            commands::remove_songs,
            commands::delete_local_files,
            commands::health_scan,
            commands::health_detail,
            commands::write_text_file,
            commands::rename_plan,
            commands::rename_apply,
            commands::rename_undo,
            commands::rename_can_undo,
            commands::enrich_scan,
            commands::enrich_run,
            commands::set_current,
            commands::attach_lyric,
            commands::update_song_meta,
            commands::create_playlist,
            commands::rename_playlist,
            commands::delete_playlist,
            commands::add_to_playlist,
            commands::remove_from_playlist,
            commands::read_lyrics,
            commands::find_lyric,
            commands::analyze_energy,
            commands::reveal_path,
            commands::open_data_dir,
            commands::open_lyrics_window,
            commands::close_lyrics_window,
            commands::toggle_lyrics_window,
            commands::lyrics_window_visible,
            commands::save_window_size,
            commands::save_lyrics_geometry,
            commands::quit_app,
            commands::sniffer_rules_get,
            commands::sniffer_rules_validate,
            commands::sniffer_rules_set,
            commands::sniffer_rules_reset,
            commands::sniffer_rules_test,
            commands::resolve_link,
            commands::music_search,
            commands::open_external,
            commands::credential_status,
            commands::credential_save,
            commands::credential_clear,
            commands::resolve_track,
            commands::download_enqueue,
            commands::download_list,
            commands::download_pause,
            commands::download_resume,
            commands::download_cancel,
            commands::download_retry,
            commands::download_remove,
            commands::download_pause_all,
            commands::download_clear_finished,
            commands::download_settings_get,
            commands::download_settings_set,
            commands::download_platforms,
            commands::download_ingest,
            commands::download_quality_list,
            commands::get_track_meta,
            commands::get_track_cover,
            commands::fetch_cover,
            native_playback::native_start,
            native_playback::native_status,
            native_playback::native_diag,
            native_playback::native_log,
            native_playback::native_load,
            native_playback::native_play_file,
            native_playback::native_play,
            native_playback::native_pause,
            native_playback::native_seek,
            native_playback::native_set_volume,
            native_playback::native_position,
            native_playback::native_duration_of,
            native_playback::native_set_eq,
            native_playback::native_eq_state,
            native_playback::native_set_spectrum,
            native_playback::native_stop,
            native_playback::native_devices,
            native_playback::native_set_exclusive,
            native_playback::native_is_eq_bypassed,
            native_playback::native_set_dynamics,
            native_playback::native_ended,
            native_playback::native_probe_rate,
            boot_sound::boot_sound_path,
            boot_sound::import_boot_sound,
            boot_sound::clear_boot_sound,
            boot_sound::boot_sound_duration,
        ])
        // 🔴 照 WaveFlow：窗口事件注册在 Builder 上（不是 run 回调里），
        // 这是 Tauri 唯一保证送达 CloseRequested / Destroyed 的位置。
        // 本项目历史注释说"事件收不到"，真相是旧代码没在这里注册过。
        .on_window_event(|window, event| {
            // 只关心主窗口：歌词窗是 visible:false 的预建窗口，
            // 它的关闭不应触发整个应用退出。
            if window.label() != "main" {
                return;
            }
            match event {
                WindowEvent::CloseRequested { .. } => {
                    let app = window.app_handle().clone();
                    // 不能在事件回调里同步 destroy/exit（会和事件循环互锁），
                    // 丢到线程里走统一的退出入口。
                    let _ = std::thread::Builder::new()
                        .name("aurora-close-requested".into())
                        .spawn(move || shutdown::request_quit(&app, "主窗口 CloseRequested"));
                }
                WindowEvent::Destroyed => {
                    // 兜底：万一 CloseRequested 没来（WM_CLOSE 直接销毁），
                    // 这里补一次。门闩保证只执行一次。
                    let app = window.app_handle().clone();
                    let _ = std::thread::Builder::new()
                        .name("aurora-destroyed".into())
                        .spawn(move || shutdown::request_quit(&app, "主窗口 Destroyed"));
                }
                _ => {}
            }
        })
        .build(tauri::generate_context!())
        .expect("Aurora Music 启动失败")
        .run(|_app, event| {
            // 🔴 照 WaveFlow：RunEvent::Exit 是所有退出方式的唯一汇聚点
            // （含 app.exit / 窗口关闭 / 会话注销）。做最终兜底清理。
            if matches!(event, tauri::RunEvent::Exit) {
                shutdown::on_run_exit();
            }
        });
}
