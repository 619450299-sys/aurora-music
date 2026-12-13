//! Tauri Commands —— 前端唯一入口
//!
//! 所有阻塞操作（扫描目录、解析时长、网络请求、下载）都放到
//! `spawn_blocking` 里，主线程只做轻量状态变更，保证长时间运行不卡死。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::audio_meta::{self, is_audio_file};
use crate::download::{self, DownloadSettings, DownloadTask, Quality, QueueStats, RemoteSong,
    CoverArt, TrackMeta};
use crate::lrc::{self, ParsedLyrics};
use crate::media;
use crate::state::{new_id, now_ts, AppState, LibraryData, Snapshot, Song, LIBRARY_ID};

static BUSY_SCAN: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportOutcome {
    pub added: usize,
    pub skipped: usize,
    /// 因"平台加密格式"被跳过的数量（.ncm / .kgm / .qmc* 等）。
    /// 单独计数是为了让前端能提示"这不是损坏，是加密格式"——
    /// 混进 `skipped` 里用户只会以为文件坏了。
    #[serde(default)]
    pub locked: usize,
    pub snapshot: Snapshot,
}

fn make_song(state: &AppState, filepath: &str) -> Option<Song> {
    if !is_audio_file(filepath) {
        return None;
    }
    let path = Path::new(filepath);
    if !path.is_file() {
        return None;
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "未命名".into());
    let (artist, title) = audio_meta::split_artist_title(&stem);
    let duration = audio_meta::read_duration_ms(filepath);
    let lrc_path = audio_meta::find_matching_lrc(filepath).unwrap_or_default();
    Some(Song {
        id: new_id(),
        filepath: filepath.to_string(),
        title: if title.is_empty() { stem } else { title },
        artist,
        album: String::new(),
        duration,
        lrc_path,
        added_at: now_ts(),
    })
}

fn path_key(p: &str) -> String {
    let s = p.replace('/', "\\");
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

fn import_paths(state: &AppState, paths: Vec<String>) -> ImportOutcome {
    let mut added = 0usize;
    let mut skipped = 0usize;

    let existing: Vec<String> = state.read(|d| d.songs.iter().map(|s| path_key(&s.filepath)).collect());
    let mut seen: std::collections::HashSet<String> = existing.into_iter().collect();

    let mut fresh: Vec<Song> = Vec::new();
    for p in paths {
        if !is_audio_file(&p) {
            skipped += 1;
            continue;
        }
        let key = path_key(&p);
        if seen.contains(&key) {
            skipped += 1;
            continue;
        }
        match make_song(state, &p) {
            Some(song) => {
                seen.insert(key);
                fresh.push(song);
                added += 1;
            }
            None => skipped += 1,
        }
    }

    if added > 0 {
        state.write(|d| d.songs.extend(fresh));
        state.save_library();
    }

    ImportOutcome {
        added,
        skipped,
        locked: 0,
        snapshot: state.snapshot(),
    }
}

// ---------------------------------------------------------------- 数据读取

#[tauri::command]
pub fn get_snapshot(state: State<'_, AppState>) -> Snapshot {
    state.snapshot()
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Value {
    state.settings_value()
}

#[tauri::command]
pub fn set_setting(state: State<'_, AppState>, key: String, value: Value) {
    state.set_setting(&key, value);
}

#[tauri::command]
pub fn media_url(path: String) -> String {
    media::media_url(&path)
}

// ---------------------------------------------------------------- 导入 / 扫描

#[tauri::command]
pub async fn import_files(app: AppHandle, paths: Vec<String>) -> ImportOutcome {
    // 每个文件都要 lofty 读时长：拖一批进来就是几百次文件 IO，绝不能占主线程。
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        import_paths(&state, paths)
    })
    .await
    .unwrap_or_else(|_| ImportOutcome {
        added: 0,
        skipped: 0,
        locked: 0,
        snapshot: app.state::<AppState>().snapshot(),
    })
}

#[tauri::command]
pub async fn import_folder(app: AppHandle, folder: String) -> ImportOutcome {
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut files: Vec<String> = Vec::new();
        let mut locked = 0usize;
        for entry in walkdir::WalkDir::new(&folder)
            .max_depth(12)
            .follow_links(false)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if entry.file_type().is_file() {
                let p = entry.path().to_string_lossy().to_string();
                if is_audio_file(&p) {
                    files.push(p);
                } else if crate::audio_meta::is_locked_audio(&p) {
                    locked += 1;
                }
            }
        }
        files.sort();
        let state = handle.state::<AppState>();
        let mut out = import_paths(&state, files);
        out.locked = locked;
        // 记住目录，供下次启动自动增量扫描
        let mut folders: Vec<String> = state
            .get_setting("importedFolders")
            .and_then(|v| v.as_array().cloned())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if !folders.contains(&folder) {
            folders.push(folder);
            state.set_setting("importedFolders", Value::from(folders));
        }
        out
    })
    .await;
    result.unwrap_or_else(|_e| ImportOutcome {
        added: 0,
        skipped: 0,
        locked: 0,
        snapshot: app.state::<AppState>().snapshot(),
    })
}

/// 启动时的自动增量扫描：清理已删除的文件 + 补入目录中新增的音频
#[tauri::command]
pub async fn rescan_folders(app: AppHandle) -> ImportOutcome {
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        if BUSY_SCAN.swap(true, Ordering::SeqCst) {
            return ImportOutcome {
                added: 0,
                skipped: 0,
                locked: 0,
                snapshot: state.snapshot(),
            };
        }
        let folders: Vec<String> = state
            .get_setting("importedFolders")
            .and_then(|v| v.as_array().cloned())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let mut changed = false;
        if !folders.is_empty() {
            // 1. 移除本地已不存在的歌曲
            let mut removed = false;
            state.write(|d| {
                let before = d.songs.len();
                d.songs.retain(|s| Path::new(&s.filepath).is_file());
                removed = d.songs.len() != before;
                if removed {
                    let alive: std::collections::HashSet<String> =
                        d.songs.iter().map(|s| s.id.clone()).collect();
                    for pl in &mut d.playlists {
                        pl.song_ids.retain(|id| alive.contains(id));
                    }
                }
            });
            changed |= removed;

            // 2. 补入新增文件
            let mut files: Vec<String> = Vec::new();
            for folder in &folders {
                if !Path::new(folder).is_dir() {
                    continue;
                }
                for entry in walkdir::WalkDir::new(folder)
                    .max_depth(12)
                    .into_iter()
                    .filter_map(|e| e.ok())
                {
                    if entry.file_type().is_file() {
                        let p = entry.path().to_string_lossy().to_string();
                        if is_audio_file(&p) {
                            files.push(p);
                        }
                    }
                }
            }
            if !files.is_empty() {
                let out = import_paths(&state, files);
                changed |= out.added > 0;
            }
        }

        if changed {
            state.save_library();
        }
        BUSY_SCAN.store(false, Ordering::SeqCst);
        ImportOutcome {
            added: 0,
            skipped: 0,
            locked: 0,
            snapshot: state.snapshot(),
        }
    })
    .await;
    result.unwrap_or_else(|_| ImportOutcome {
        added: 0,
        skipped: 0,
        locked: 0,
        snapshot: app.state::<AppState>().snapshot(),
    })
}

/// 补齐缺失时长（迁移过来的旧数据、或解析失败的曲目）
#[tauri::command]
pub async fn probe_durations(app: AppHandle) -> Snapshot {
    let handle = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let targets: Vec<(String, String)> = state.read(|d| {
            d.songs
                .iter()
                .filter(|s| s.duration == 0 && Path::new(&s.filepath).is_file())
                .map(|s| (s.id.clone(), s.filepath.clone()))
                .collect()
        });
        if targets.is_empty() {
            return;
        }
        let mut fixes: Vec<(String, u64)> = Vec::new();
        for (id, path) in targets {
            let ms = audio_meta::read_duration_ms(&path);
            if ms > 0 {
                fixes.push((id, ms));
            }
        }
        if !fixes.is_empty() {
            state.write(|d| {
                for (id, ms) in fixes {
                    if let Some(song) = d.songs.iter_mut().find(|s| s.id == id) {
                        song.duration = ms;
                    }
                }
            });
            state.save_library();
        }
    })
    .await;
    app.state::<AppState>().snapshot()
}

// ---------------------------------------------------------------- 音乐库操作

#[tauri::command]
pub fn remove_songs(state: State<'_, AppState>, ids: Vec<String>) -> Snapshot {
    let set: std::collections::HashSet<String> = ids.into_iter().collect();
    state.write(|d| {
        d.songs.retain(|s| !set.contains(&s.id));
        for pl in &mut d.playlists {
            pl.song_ids.retain(|id| !set.contains(id));
        }
    });
    state.save_library();
    state.snapshot()
}

#[tauri::command]
pub fn set_current(state: State<'_, AppState>, id: String) -> Snapshot {
    state.write(|d: &mut LibraryData| {
        if id == LIBRARY_ID || d.playlists.iter().any(|p| p.id == id) {
            d.current_id = id;
        }
    });
    state.save_library();
    state.snapshot()
}

#[tauri::command]
pub fn attach_lyric(state: State<'_, AppState>, song_id: String, path: String) -> Snapshot {
    state.write(|d| {
        if let Some(song) = d.songs.iter_mut().find(|s| s.id == song_id) {
            song.lrc_path = path.clone();
        }
    });
    state.save_library();
    state.snapshot()
}

#[tauri::command]
pub fn update_song_meta(
    state: State<'_, AppState>,
    song_id: String,
    title: Option<String>,
    artist: Option<String>,
) -> Snapshot {
    state.write(|d| {
        if let Some(song) = d.songs.iter_mut().find(|s| s.id == song_id) {
            if let Some(t) = title {
                if !t.trim().is_empty() {
                    song.title = t;
                }
            }
            if let Some(a) = artist {
                song.artist = a;
            }
        }
    });
    state.save_library();
    state.snapshot()
}

// ---------------------------------------------------------------- 歌单

#[tauri::command]
pub fn create_playlist(state: State<'_, AppState>, name: String) -> Snapshot {
    let name = if name.trim().is_empty() {
        "新歌单".to_string()
    } else {
        name.trim().to_string()
    };
    let id = new_id();
    state.write(|d| {
        d.playlists.push(crate::state::Playlist {
            id: id.clone(),
            name,
            song_ids: Vec::new(),
        });
        d.current_id = id;
    });
    state.save_library();
    state.snapshot()
}

#[tauri::command]
pub fn rename_playlist(state: State<'_, AppState>, id: String, name: String) -> Snapshot {
    state.write(|d| {
        if let Some(pl) = d.playlists.iter_mut().find(|p| p.id == id) {
            pl.name = name.trim().to_string();
        }
    });
    state.save_library();
    state.snapshot()
}

#[tauri::command]
pub fn delete_playlist(state: State<'_, AppState>, id: String) -> Snapshot {
    state.write(|d| {
        d.playlists.retain(|p| p.id != id);
        if d.current_id == id {
            d.current_id = LIBRARY_ID.to_string();
        }
    });
    state.save_library();
    state.snapshot()
}

#[tauri::command]
pub fn add_to_playlist(
    state: State<'_, AppState>,
    playlist_id: String,
    song_ids: Vec<String>,
) -> Snapshot {
    state.write(|d| {
        if let Some(pl) = d.playlists.iter_mut().find(|p| p.id == playlist_id) {
            for sid in song_ids {
                if !pl.song_ids.contains(&sid) && d.songs.iter().any(|s| s.id == sid) {
                    pl.song_ids.push(sid);
                }
            }
        }
    });
    state.save_library();
    state.snapshot()
}

#[tauri::command]
pub fn remove_from_playlist(
    state: State<'_, AppState>,
    playlist_id: String,
    song_id: String,
) -> Snapshot {
    state.write(|d| {
        if let Some(pl) = d.playlists.iter_mut().find(|p| p.id == playlist_id) {
            pl.song_ids.retain(|id| id != &song_id);
        }
    });
    state.save_library();
    state.snapshot()
}

// ---------------------------------------------------------------- 歌词

#[tauri::command]
pub async fn read_lyrics(path: String) -> Result<ParsedLyrics, String> {
    // 读文件 + 解析 LRC：切歌时调用，不能在主线程做。
    tauri::async_runtime::spawn_blocking(move || lrc::read_file(&path))
        .await
        .map_err(|e| format!("读取歌词任务异常: {e}"))?
}

/// 分析整首歌的能量包络（离线，不依赖播放状态）。
///
/// 前端拿它来判定「哪个字在拖长音」，从而驱动长音涟漪。
/// 结果应当由前端缓存 —— 同一首歌只需要分析一次。
#[tauri::command]
pub async fn analyze_energy(path: String) -> Result<crate::audio::decoder::EnergyEnvelope, String> {
    // 🔴 这是**整曲解码**（秒级），同步命令会直接冻住主线程。
    tauri::async_runtime::spawn_blocking(move || {
        crate::audio::decoder::energy_envelope(std::path::Path::new(&path))
    })
    .await
    .map_err(|e| format!("能量分析任务异常: {e}"))?
}

#[tauri::command]
pub async fn find_lyric(filepath: String) -> Option<String> {
    // 要遍历同目录找同名 .lrc：目录 IO，切歌时调用，移出主线程。
    tauri::async_runtime::spawn_blocking(move || audio_meta::find_matching_lrc(&filepath))
        .await
        .ok()
        .flatten()
}

// ---------------------------------------------------------------- 系统调用

/// 在资源管理器中定位文件（打开所在文件夹并选中）
#[tauri::command]
pub fn reveal_path(path: String) -> Result<(), String> {
    if cfg!(target_os = "windows") {
        // explorer 的参数解析很挑：
        //  1. 必须是**反斜杠路径**（正斜杠会被当成 URL 或解析失败）
        //  2. `/select,` 与路径之间不能有空格；路径含空格/中文时还会被截断
        //     → 必须自己给路径加双引号（斜杠见下面的 replace）
        //  3. `Command::arg` 会把**整串**加引号（"/select,C://a b.mp3"），
        //     explorer 不认这种形式，所以这里用 raw_arg 自己拼好。
        let mut win = path.replace('/', "\\");
        while win.contains("\\\\") {
            win = win.replace("\\\\", "\\");
        }
        // 文件还在就用规范化绝对路径（同时去掉 Windows 的 \\?\ 前缀）；
        // 文件已不存在时退回原串，让资源管理器自己去报错。
        if let Ok(canon) = std::fs::canonicalize(Path::new(&path)) {
            let c = canon.to_string_lossy().to_string();
            let c = c.strip_prefix(r"\\?\").map(|x| x.to_string()).unwrap_or(c);
            win = c.replace('/', "\\");
        }
        // raw_arg 在 Windows 扩展 trait 上（允许传"已含引号的原始参数"）
        #[cfg(windows)]
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{win}\""))
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    } else {
        let parent = Path::new(&path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "/".into());
        std::process::Command::new("xdg-open")
            .arg(parent)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

#[tauri::command]
pub fn open_data_dir(state: State<'_, AppState>) -> Result<(), String> {
    let dir = state.dir.to_string_lossy().to_string();
    if cfg!(target_os = "windows") {
        std::process::Command::new("explorer")
            .arg(&dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    } else {
        std::process::Command::new("xdg-open")
            .arg(&dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

// ---------------------------------------------------------------- 窗口

/// 桌面歌词窗口在 `tauri.conf.json` 里预先创建（visible:false），
/// 这样运行时只需要 show/hide —— 不再依赖 per-webview capability 的运行时建窗权限，
/// 也不会因为每次新建 webview 导致「点了没反应 / 要等几秒才出来」。
fn lyrics_window(app: &AppHandle) -> Result<tauri::WebviewWindow, String> {
    if let Some(win) = app.get_webview_window("lyrics") {
        return Ok(win);
    }
    // 兜底：配置里没有时（例如旧配置残留）再尝试建一个
    tauri::WebviewWindowBuilder::new(app, "lyrics", tauri::WebviewUrl::App("lyrics.html".into()))
        .title("Aurora 桌面歌词")
        .inner_size(760.0, 200.0)
        .min_inner_size(380.0, 120.0)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(true)
        .visible(false)
        .build()
        .map_err(|e| format!("创建歌词窗口失败: {e}"))
}

/// 用上次保存的尺寸/位置恢复歌词窗口。
/// 返回 `false` 表示没有可用记录，由调用方居中摆放。
///
/// **显示权必须留在后端**：之前这里只把窗口准备好就返回，让前端
/// "测完宽度再 show"。前端那段 show 挂在 `shownRef` 一次性开关和
/// `[fontSize, lines]` 依赖上，窗口只要显示过一次（或测量链里任何一步
/// 抛错被 catch 吞掉），后面每次点按钮就只打一行"已就绪"、窗口纹丝不动。
fn restore_lyrics_geometry(app: &AppHandle, win: &tauri::WebviewWindow) -> bool {
    let Some(st) = app.try_state::<AppState>() else {
        return false;
    };
    let w = st.get_i64("lyricWinWidth", 0);
    let h = st.get_i64("lyricWinHeight", 176);
    let x = st.get_i64("lyricWinX", 0);
    let y = st.get_i64("lyricWinY", 0);

    // 尺寸记过就先用上（宽度前端随后会按歌词实测再微调，至少不会从 720 跳）
    if (380..=4000).contains(&w) && (120..=1200).contains(&h) {
        let _ = win.set_size(tauri::LogicalSize::new(w as f64, h as f64));
    } else {
        // 没有历史尺寸：给一个按字号估算的高度兜底，避免用配置里的 200
        let fallback_h = h.clamp(120, 400);
        let _ = win.set_size(tauri::LogicalSize::new(720.0, fallback_h as f64));
    }

    // (0,0) 视为「从未拖过」（旧版前端会把 0,0 写进来），位置交给居中逻辑
    if x == 0 && y == 0 {
        return false;
    }
    // 换显示器/改分辨率后旧坐标可能落在屏幕外 → 落不进任何屏幕就当无效
    let inside = win
        .available_monitors()
        .map(|ms| {
            ms.into_iter().any(|m| {
                let (mp, msz) = (m.position(), m.size());
                let (mx, my) = (mp.x as i64, mp.y as i64);
                x >= mx && y >= my && x < mx + msz.width as i64 && y < my + msz.height as i64
            })
        })
        .unwrap_or(false);
    if inside {
        let _ = win.set_position(tauri::LogicalPosition::new(x as f64, y as f64));
    }
    inside
}

#[tauri::command]
pub fn open_lyrics_window(app: AppHandle) -> Result<(), String> {
    let win = lyrics_window(&app)?;
    if !restore_lyrics_geometry(&app, &win) {
        place_lyrics_window(&win);
    }
    let _ = win.set_always_on_top(true);
    // show 是**后端**的职责，前端只负责按歌词实测宽度改尺寸。
    // 这样不管前端状态如何（是否显示过、测量是否失败），按钮一定有效。
    win.show().map_err(|e| format!("显示歌词窗口失败: {e}"))?;
    crate::logger::log("桌面歌词窗口已显示");
    Ok(())
}

/// 首次显示时放到主窗口底部居中；之后沿用用户拖动的位置
fn place_lyrics_window(win: &tauri::WebviewWindow) {
    let (Ok(size), Ok(scale)) = (win.outer_size(), win.scale_factor()) else {
        return;
    };
    let (w, h) = (size.width as f64, size.height as f64);
    let monitor = win
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| win.primary_monitor().ok().flatten());
    if let Some(m) = monitor {
        let ms = m.size();
        let mp = m.position();
        let x = mp.x as f64 + (ms.width as f64 - w) / 2.0;
        let y = mp.y as f64 + ms.height as f64 - h - 96.0 * scale;
        let _ = win.set_position(tauri::LogicalPosition::new(x / scale, y / scale));
    }
}

#[tauri::command]
pub fn close_lyrics_window(app: AppHandle) {
    // 用 hide 而不是 close：close 会销毁 webview，下次要重新加载（白屏 1-2 秒）
    if let Some(win) = app.get_webview_window("lyrics") {
        let _ = win.hide();
    }
}

#[tauri::command]
pub fn toggle_lyrics_window(app: AppHandle) -> Result<bool, String> {
    if let Some(win) = app.get_webview_window("lyrics") {
        if win.is_visible().unwrap_or(false) {
            let _ = win.hide();
            crate::logger::log("桌面歌词窗口已隐藏");
            return Ok(false);
        }
    }
    open_lyrics_window(app)?;
    Ok(true)
}

/// 桌面歌词窗口**当前是否真的可见**。
///
/// 🔴 前端原来存了一个 `lyricsWindowOpen` 布尔值，只在自己的 toggle 里更新。
/// 但用户还可能用窗口的关闭按钮 / Alt+F4 关掉歌词窗 —— 那时前端毫不知情，
/// 侧边栏按钮就一直亮着"已打开"。而且这个布尔值还被持久化了，
/// 重启后读出来是 true、窗口实际是隐藏，按钮从一开始就是错的。
///
/// 所以判断状态**以窗口实际可见性为准**，不查缓存。
#[tauri::command]
pub fn lyrics_window_visible(app: AppHandle) -> bool {
    app.get_webview_window("lyrics")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

#[tauri::command]
pub fn save_window_size(state: State<'_, AppState>, width: u32, height: u32) {
    state.set_setting("windowWidth", Value::from(width));
    state.set_setting("windowHeight", Value::from(height));
}

/// 记住桌面歌词窗口的尺寸与位置（拖动结束 / 缩放结束 / 点 A± 时调用）
#[tauri::command]
pub fn save_lyrics_geometry(state: State<'_, AppState>, width: u32, height: u32, x: i32, y: i32) {
    state.set_setting("lyricWinWidth", Value::from(width));
    state.set_setting("lyricWinHeight", Value::from(height));
    state.set_setting("lyricWinX", Value::from(x));
    state.set_setting("lyricWinY", Value::from(y));
}

/// 关闭软件（X 按钮调用）。
///
/// 真正的退出逻辑在 `shutdown` 模块（照 WaveFlow 的分层退出）：
/// 门闩防重入 → 立刻静音 → 收歌词窗 → 有界停音频 → `app.exit(0)`，
/// 最终清理在 `RunEvent::Exit` 汇聚。强杀只在超过宽限期后兜底。
#[tauri::command]
pub fn quit_app(app: AppHandle) {
    crate::shutdown::request_quit(&app, "X 按钮");
}

// ---------------------------------------------------------------- 网络导入 / 下载队列

/// 解析分享链接（或裸歌曲 ID），返回可下载的曲目信息。
///
/// 解析本身是阻塞网络 IO，不能放在命令线程上跑（会卡住 webview 的 IPC）。
#[tauri::command]
pub async fn resolve_link(state: State<'_, AppState>, text: String) -> Result<RemoteSong, String> {
    let preferred = crate::download::Quality::parse(&state.get_str("downloadQuality", "lossless"))
        .unwrap_or(crate::download::Quality::Lossless);
    let creds = state.credentials.all();
    tauri::async_runtime::spawn_blocking(move || download::resolve_with(&text, preferred, &creds))
        .await
        .map_err(|e| format!("解析任务异常: {e}"))?
}

/// 把已解析曲目加入下载队列。立即返回任务 id，进度走事件。
#[tauri::command]
pub async fn download_enqueue(
    state: State<'_, AppState>,
    remote: RemoteSong,
) -> Result<String, String> {
    state.downloads.enqueue(remote)
}

#[tauri::command]
pub fn download_list(state: State<'_, AppState>) -> (Vec<DownloadTask>, QueueStats) {
    state.downloads.list()
}

#[tauri::command]
pub fn download_pause(state: State<'_, AppState>, id: String) -> bool {
    state.downloads.pause(&id)
}

#[tauri::command]
pub fn download_resume(state: State<'_, AppState>, id: String) -> bool {
    state.downloads.resume(&id)
}

#[tauri::command]
pub fn download_cancel(state: State<'_, AppState>, id: String) -> bool {
    state.downloads.cancel(&id)
}

#[tauri::command]
pub fn download_retry(state: State<'_, AppState>, id: String) -> bool {
    state.downloads.retry(&id)
}

#[tauri::command]
pub fn download_remove(state: State<'_, AppState>, id: String) -> bool {
    state.downloads.remove(&id)
}

#[tauri::command]
pub fn download_pause_all(state: State<'_, AppState>) -> usize {
    state.downloads.pause_all()
}

#[tauri::command]
pub fn download_clear_finished(state: State<'_, AppState>) -> usize {
    state.downloads.clear_finished()
}

#[tauri::command]
pub fn download_settings_get(state: State<'_, AppState>) -> DownloadSettings {
    state.downloads.settings()
}

#[tauri::command]
pub fn download_settings_set(state: State<'_, AppState>, settings: DownloadSettings) -> DownloadSettings {
    state.downloads.set_settings(settings);
    let now = state.downloads.settings();
    state.set_setting("downloadQuality", Value::from(now.preferred_quality.as_str()));
    state.set_setting("downloadConcurrency", Value::from(now.concurrency as u64));
    state.set_setting("downloadEmbedCover", Value::from(now.embed_cover));
    state.set_setting("downloadSaveLyrics", Value::from(now.save_lyrics));
    state.set_setting("downloadDir", Value::from(now.save_dir.clone()));
    now
}

/// 平台能力列表（设置页 / 导入弹窗展示）
#[tauri::command]
pub fn download_platforms() -> Vec<crate::download::PlatformCapability> {
    download::capabilities()
}

/// 下载完成后把文件收录进音乐库（前端在任务完成事件里调用一次）
#[tauri::command]
pub async fn download_ingest(app: AppHandle, task_id: String) -> Result<Snapshot, String> {
    // make_song 里要 lofty 读时长：移到阻塞线程池，主线程只等结果。
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        download_ingest_blocking(&app, &state, &task_id)
    })
    .await
    .map_err(|e| format!("收录任务异常: {e}"))?
}

fn download_ingest_blocking(
    app: &AppHandle,
    state: &AppState,
    task_id: &str,
) -> Result<Snapshot, String> {
    let task = state.downloads.task_of(task_id);
    if task.audio_path.is_empty() {
        return Err("该任务还没有产出文件".into());
    }
    let key = path_key(&task.audio_path);
    let existing = state.read(|d| d.songs.iter().any(|s| path_key(&s.filepath) == key));
    if existing {
        return Ok(state.snapshot());
    }
    let mut song = make_song(state, &task.audio_path).ok_or_else(|| "音频文件无效".to_string())?;
    if !task.song.name.is_empty() {
        song.title = task.song.name.clone();
    }
    if !task.song.artist.is_empty() {
        song.artist = task.song.artist.clone();
    }
    if !task.song.album.is_empty() {
        song.album = task.song.album.clone();
    }
    if song.duration == 0 {
        song.duration = task.song.duration;
    }
    if !task.lrc_path.is_empty() {
        song.lrc_path = task.lrc_path.clone();
    }
    state.write(|d| d.songs.push(song));
    state.save_library();
    let snap = state.snapshot();
    let _ = app.emit("library-changed", ());
    Ok(snap)
}

// ---------------------------------------------------------------- 本地音轨元数据

/// 读取本地音轨的标签 + 内嵌封面。
///
/// `cover` 为 `None` 表示没有内嵌图，前端用 AvatarFallback 兜底 ——
/// **不要**退化成读一个不存在的占位图片。
#[tauri::command]
pub async fn get_track_meta(path: String) -> Result<TrackMeta, String> {
    tauri::async_runtime::spawn_blocking(move || {
        download::read_track_meta(&path).ok_or_else(|| format!("无法读取标签: {path}"))
    })
    .await
    .map_err(|e| format!("读取任务异常: {e}"))?
}

/// 只取封面（播放栏 / 队列列表高频调用，走这个省得整份元数据序列化）
#[tauri::command]
pub async fn get_track_cover(path: String) -> Result<Option<CoverArt>, String> {
    tauri::async_runtime::spawn_blocking(move || Ok(download::read_cover(&path)))
        .await
        .map_err(|e| format!("读取任务异常: {e}"))?
}

/// 远程封面：后端代取，统一转 data: URL。
///
/// 为什么不直接 `<img src="https://...">`：
/// 1. 很多 CDN 校验 Referer/UA，浏览器直连会被 403
/// 2. 需要认证的图带不上 Cookie
/// 3. 前端不应该接触二进制 / 也不需要知道来源
#[tauri::command]
pub async fn fetch_cover(url: String, referer: String) -> Result<CoverArt, String> {
    tauri::async_runtime::spawn_blocking(move || download::fetch_remote_cover(&url, &referer))
        .await
        .map_err(|e| format!("取封面任务异常: {e}"))?
}

/// 解析出的音质档位（前端 Select 用同一套枚举，避免自己拼字符串）
#[tauri::command]
pub fn download_quality_list() -> Vec<(String, String)> {
    [
        Quality::Master,
        Quality::Lossless,
        Quality::High,
        Quality::Standard,
        Quality::Low,
    ]
    .into_iter()
    .map(|q| (q.as_str().to_string(), q.label().to_string()))
    .collect()
}

// ---------------------------------------------------------------- 关键词搜索

/// 聚合搜索：并发查所有音源，单个源失败只标记不抛错。
///
/// `search_all` 内部用线程 + `recv_timeout`，本身是阻塞的，
/// 所以必须放 `spawn_blocking`，不能让 webview 的 IPC 线程卡 8 秒。
#[tauri::command]
pub async fn music_search(
    state: State<'_, AppState>,
    query: String,
    preferred: Option<Quality>,
) -> Result<crate::download::SearchResponse, String> {
    let pref = preferred.unwrap_or_else(|| {
        Quality::parse(&state.get_str("downloadQuality", "lossless")).unwrap_or(Quality::Lossless)
    });
    let limit = state.get_u64("searchLimit", 12).clamp(1, 30) as usize;
    let creds = state.credentials.all();
    tauri::async_runtime::spawn_blocking(move || {
        download::search::search_all_with(&query, pref, limit, &creds)
    })
    .await
    .map_err(|e| format!("搜索任务异常: {e}"))
}

/// 把搜索结果的 `source_id + track_id` 换成完整曲目，交给 `download_enqueue`。
///
/// 这是「搜索 → 下载」唯一的衔接点，不新开下载入口。
#[tauri::command]
pub async fn resolve_track(
    state: State<'_, AppState>,
    source_id: String,
    track_id: String,
    preferred: Option<Quality>,
) -> Result<RemoteSong, String> {
    let pref = preferred.unwrap_or_else(|| {
        Quality::parse(&state.get_str("downloadQuality", "lossless")).unwrap_or(Quality::Lossless)
    });
    let creds = state.credentials.all();
    tauri::async_runtime::spawn_blocking(move || {
        download::resolve_track_with(&source_id, &track_id, pref, &creds)
    })
    .await
    .map_err(|e| format!("取曲目任务异常: {e}"))?
}

// ---------------------------------------------------------------- 音源账号

/// 用系统默认浏览器打开一个链接。
///
/// 🔴 **不能用前端的 `window.open()`** —— Tauri 的 WebView2 默认拦截
/// 脚本弹窗，`window.open` 会静默失败，表现就是「点了没反应」。
/// 必须走后端起进程，交给系统默认浏览器。
#[tauri::command]
pub fn open_external(url: String) -> Result<(), String> {
    // 只放行 http(s)，避免被拼成 file:// 或命令注入
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err("只支持 http/https 链接".into());
    }
    crate::logger::log(&format!("[open] {url}"));

    #[cfg(target_os = "windows")]
    {
        // start 是 cmd 内建命令；第三个参数给空字符串，
        // 否则第一个带引号的路径会被当成窗口标题吞掉
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &url])
            .spawn()
            .map_err(|e| format!("打开浏览器失败: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&url)
            .spawn()
            .map_err(|e| format!("打开浏览器失败: {e}"))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&url)
            .spawn()
            .map_err(|e| format!("打开浏览器失败: {e}"))?;
    }
    Ok(())
}

/// 各平台登录状态（脱敏，前端只用来渲染）
#[tauri::command]
pub fn credential_status(state: State<'_, AppState>) -> Vec<crate::download::CredentialStatus> {
    state.credentials.all_status()
}

/// 保存登录凭据。
///
/// 写入系统凭据管理器（Windows Credential Manager / macOS Keychain）。
/// 前端传的是明文，但**只在这一次 IPC 里出现** —— 之后任何读取命令
/// 都只回脱敏摘要。
#[tauri::command]
pub fn credential_save(
    state: State<'_, AppState>,
    platform: String,
    account: String,
    fields: std::collections::HashMap<String, String>,
) -> Result<Vec<crate::download::CredentialStatus>, String> {
    // 只接受已注册的平台，避免往系统凭据库里写垃圾条目
    let known = ["netease", "kugou", "qqmusic"];
    if !known.contains(&platform.as_str()) {
        return Err(format!("未知音源: {platform}"));
    }
    // 必须至少填一个非空字段
    let cleaned: std::collections::HashMap<String, String> = fields
        .into_iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| (k, v.trim().to_string()))
        .collect();
    if cleaned.is_empty() {
        return Err("请至少填写一项登录信息".into());
    }

    let cred = crate::download::PlatformCredential {
        platform,
        account: account.trim().to_string(),
        fields: cleaned,
    };
    state.credentials.save(cred)?;
    Ok(state.credentials.all_status())
}

#[tauri::command]
pub fn credential_clear(
    state: State<'_, AppState>,
    platform: String,
) -> Vec<crate::download::CredentialStatus> {
    state.credentials.clear(&platform);
    state.credentials.all_status()
}

// ---------------------------------------------------------------- 嗅探规则

/// 当前的规则三元组：生效值 / 用户覆盖原文 / 内置默认。
/// 前端设置页据此展示、对比、恢复默认。
#[tauri::command]
pub fn sniffer_rules_get() -> serde_json::Value {
    let user_text = crate::download::rules::user_rules_text();
    let valid = if user_text.trim().is_empty() {
        true
    } else {
        crate::download::rules::validate_and_merge(&user_text).is_ok()
    };
    serde_json::json!({
        "effective": crate::download::rules::effective(),
        "userText": user_text,
        "default": crate::download::rules::default_rules(),
        "valid": valid,
    })
}

/// 校验规则文本（保存前预检，不写盘）。
#[tauri::command]
pub fn sniffer_rules_validate(json: String) -> serde_json::Value {
    match crate::download::rules::validate_and_merge(&json) {
        Ok(_) => serde_json::json!({ "ok": true, "errors": [] }),
        Err(e) => serde_json::json!({ "ok": false, "errors": [e] }),
    }
}

/// 保存规则：校验通过才写盘 + 热重载；失败时旧规则不动。
#[tauri::command]
pub fn sniffer_rules_set(json: String) -> Result<bool, String> {
    crate::download::rules::save_user_rules(&json)?;
    Ok(true)
}

/// 恢复内置默认（删除用户覆盖文件 + 热重载）。
#[tauri::command]
pub fn sniffer_rules_reset() -> bool {
    crate::download::rules::reset_user_rules();
    true
}

/// 用给定关键词实测一次某平台的探测，返回诊断文本。
/// 让用户在改完规则后能立刻验证"规则生效了没有"。
#[tauri::command]
pub async fn sniffer_rules_test(platform: String, probe: String) -> String {
    // 真正执行放到 spawn_blocking，避免阻塞 webview IPC
    tauri::async_runtime::spawn_blocking(move || {
        let resp = crate::download::search::search_all_with(&probe, Quality::Lossless, 5, &[]);
        let rows: Vec<String> = resp
            .results
            .iter()
            .filter(|r| r.source_id == platform)
            .take(5)
            .map(|r| {
                format!(
                    "{} | 探测={} | 档位={:?} | 实际={:?}",
                    r.title, r.qualities_probed, r.available_qualities, r.effective_quality
                )
            })
            .collect();
        if rows.is_empty() {
            format!("[{platform}] 没有拿到结果。检查规则里的 search endpoint 和字段映射。")
        } else {
            format!("[{platform}] 共 {} 条：\n{}", rows.len(), rows.join("\n"))
        }
    })
    .await
    .unwrap_or_else(|e| format!("探测任务异常: {e}"))
}

/// 按当前署名规则**重新解析**文件名里的歌名/艺术家。
///
/// 用于修复历史数据：早期版本把 `歌名-五年.mp3` 拆成了
/// 「标题=五年 / 艺术家=歌名」，这条命令按新规则重算一遍。
///
/// 只处理「文件名能解析出歌名」的曲目；解析不出就保留原值，
/// 不做盲目互换（互换对 `从未爱过（对唱版）-五年` 这种会出错）。
///
/// 界面上没有入口（署名设置项已移除），保留它是因为：
/// 以后改了文件名规则、或用户手工整理了文件后，可能需要重新对齐一次。
/// 需要时从 devtools 调 `window.__TAURI__.core.invoke("reparse_titles")`。
#[tauri::command]
pub fn reparse_titles(state: State<'_, AppState>) -> Snapshot {
    let mut changed = 0usize;

    state.write(|d| {
        for song in d.songs.iter_mut() {
            let path = std::path::Path::new(&song.filepath);
            let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().to_string()) else {
                continue;
            };
            let (artist, title) = audio_meta::split_artist_title(&stem);
            if title.is_empty() {
                continue;
            }
            // 只在「新结果与旧值不同」时才写，避免无意义改动
            if song.title != title || song.artist != artist {
                crate::logger::log(&format!(
                    "[reparse] {}: ({} / {}) → ({} / {})",
                    stem, song.title, song.artist, title, artist
                ));
                song.title = title;
                song.artist = artist;
                changed += 1;
            }
        }
    });

    if changed > 0 {
        state.save_library();
        crate::logger::log(&format!("[reparse] 共修正 {changed} 首"));
    }
    state.snapshot()
}

// ---------------------------------------------------------------- 删除本地文件

/// 删除本地文件（进回收站）。
///
/// 🔴 与 `remove_songs` 是两个完全不同的动作：
///   - `remove_songs`：只从音乐库索引里移出，文件还在磁盘上
///   - 本命令：把文件送进**回收站**，然后才移出索引
///
/// 五道放行 + 逐条判定在 `local_delete::precheck` 里，任一条不通过就只清索引、
/// 不动文件，并把原因逐条回给前端（结果面板要显示）。
#[tauri::command]
pub async fn delete_local_files(app: AppHandle, ids: Vec<String>) -> crate::local_delete::DeleteReport {
    let handle = app.clone();
    let total_req = ids.len();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();

        // 把目标和导入目录一次性取出，后面不再持锁
        let targets: Vec<crate::local_delete::Target> = state.read(|d| {
            d.songs
                .iter()
                .filter(|s| ids.contains(&s.id))
                .map(|s| crate::local_delete::Target {
                    id: s.id.clone(),
                    path: s.filepath.clone(),
                    duration: s.duration,
                })
                .collect()
        });
        let imported: Vec<String> = state
            .get_setting("importedFolders")
            .and_then(|v| v.as_array().cloned())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();

        let playing_path = crate::native_playback::loaded_path().unwrap_or_default();
        let playing = crate::native_playback::is_playing();

        let mut items: Vec<crate::local_delete::DeleteItem> = Vec::new();
        let mut trashed = 0usize;
        let mut missing = 0usize;

        for t in &targets {
            // ① 在播文件：先暂停引擎释放句柄，然后照删（不再拒绝）
            let is_playing_file = !playing_path.is_empty()
                && t.path.eq_ignore_ascii_case(&playing_path);
            if is_playing_file {
                let _ = crate::native_playback::native_pause();
                crate::logger::log(&format!("[delete] 在播文件，先暂停再删: {}", t.path));
            }

            match crate::local_delete::precheck(t, &imported, &playing_path, playing) {
                Err(reason) => {
                    // 只有「路径根本不是文件」会走到这里
                    crate::logger::log(&format!("[delete] 跳过 {}: {}", t.path, reason));
                    items.push(crate::local_delete::DeleteItem {
                        id: t.id.clone(),
                        path: t.path.clone(),
                        ok: false,
                        reason,
                        warnings: Vec::new(),
                    });
                }
                Ok(mut warnings) => {
                    // ②③④ 已放宽为软提示：照删，但把原因带回去给用户看
                    if is_playing_file {
                        warnings.insert(0, "删除的是正在播放的文件，已自动暂停".into());
                    }
                    match crate::local_delete::trash(&t.path) {
                        Ok(true) => {
                            trashed += 1;
                            crate::logger::log(&format!("[delete] 已进回收站 {}", t.path));
                            items.push(crate::local_delete::DeleteItem {
                                id: t.id.clone(),
                                path: t.path.clone(),
                                ok: true,
                                reason: "已移入回收站".into(),
                                warnings,
                            });
                        }
                        Ok(false) => {
                            missing += 1;
                            items.push(crate::local_delete::DeleteItem {
                                id: t.id.clone(),
                                path: t.path.clone(),
                                ok: true,
                                reason: "文件本来就不存在，已清理索引".into(),
                                warnings,
                            });
                        }
                        Err(reason) => {
                            // ⑤ 回收站失败是硬失败：绝不降级成永久删除
                            crate::logger::log(&format!("[delete] 失败 {}: {}", t.path, reason));
                            items.push(crate::local_delete::DeleteItem {
                                id: t.id.clone(),
                                path: t.path.clone(),
                                ok: false,
                                reason,
                                warnings,
                            });
                        }
                    }
                }
            }
        }

        // 只有确实删掉（或本来就是幽灵记录）的才移出索引；
        // 被拦下的保持原样，用户能在列表里看到并处理。
        let removed: Vec<String> = items
            .iter()
            .filter(|i| i.ok)
            .map(|i| i.id.clone())
            .collect();
        if !removed.is_empty() {
            let set: std::collections::HashSet<String> = removed.into_iter().collect();
            state.write(|d| {
                d.songs.retain(|s| !set.contains(&s.id));
                for pl in &mut d.playlists {
                    pl.song_ids.retain(|id| !set.contains(id));
                }
            });
            state.save_library();
        }

        let skipped = items.iter().filter(|i| !i.ok).count();
        let _ = app.emit("library-changed", ());
        crate::local_delete::DeleteReport {
            trashed,
            missing,
            skipped,
            items,
        }
    })
    .await;

    result.unwrap_or_else(|e| {
        crate::logger::log(&format!("[delete] 后台任务失败: {e}"));
        crate::local_delete::DeleteReport {
            trashed: 0,
            missing: 0,
            skipped: total_req,
            items: Vec::new(),
        }
    })
}

// ---------------------------------------------------------------- 曲库体检

/// 体检概览：各维度计数（重复维度会把明细一并带回来，因为算它最贵）。
#[tauri::command]
pub async fn health_scan(app: AppHandle) -> crate::library_health::HealthOverview {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let songs = state.read(|d| d.songs.clone());
        crate::library_health::scan_overview(&songs)
    })
    .await
    .unwrap_or_else(|e| {
        crate::logger::log(&format!("[health] 扫描失败: {e}"));
        crate::library_health::HealthOverview {
            total: 0,
            dims: Vec::new(),
        }
    })
}

/// 某个维度的完整明细。点开维度时才调用 —— 全量预扫太慢。
#[tauri::command]
pub async fn health_detail(app: AppHandle, dim: String) -> crate::library_health::DimensionResult {
    let handle = app.clone();
    let fallback_dim = dim.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let songs = state.read(|d| d.songs.clone());
        crate::library_health::detail(&dim, &songs)
    })
    .await
    .unwrap_or_else(|e| {
        crate::logger::log(&format!("[health] 明细失败: {e}"));
        crate::library_health::DimensionResult {
            key: fallback_dim.clone(),
            label: fallback_dim,
            count: 0,
            items: Vec::new(),
        }
    })
}

/// 把文本写到指定路径（导出 CSV 用）。
///
/// 只做写入，不做"选路径"——路径由前端 `save()` 对话框拿到。
/// 父目录不存在时直接报错，不偷偷创建（用户选的路径写错了应该看到提示）。
#[tauri::command]
pub fn write_text_file(path: String, content: String) -> Result<(), String> {
    let p = std::path::Path::new(&path);
    if let Some(dir) = p.parent() {
        if !dir.is_dir() {
            return Err(format!("目录不存在：{}", dir.display()));
        }
    }
    std::fs::write(p, content).map_err(|e| format!("写入失败：{e}"))
}

// ---------------------------------------------------------------- 批量改名

/// 预演批量改名：**只算不改**。
///
/// 前端拿到这张表后展示「原名 → 新名 + 状态」，用户确认后才调 `rename_apply`。
/// 冲突（目标已存在 / 批内撞名）在这里就判定，且**不会**自动加后缀或覆盖 ——
/// 用户明确要求"直接拒绝提醒"。
#[tauri::command]
pub async fn rename_plan(
    app: AppHandle,
    ids: Vec<String>,
    template: String,
) -> Vec<crate::rename::RenamePlanItem> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let tpl = match template.as_str() {
            "trackTitle" => crate::rename::NameTemplate::TrackTitle,
            _ => crate::rename::NameTemplate::ArtistTitle,
        };
        let state = handle.state::<AppState>();
        let songs = state.read(|d| d.songs.clone());
        crate::rename::plan_rename(&songs, &ids, tpl)
    })
    .await
    .unwrap_or_default()
}

/// 批量改名的返回：执行结果 + **改完之后的整个快照**。
///
/// 🔴 必须回快照，不能只回计数。
///    前端要靠它 `applySnapshot()` 才能让歌曲列表立刻显示新名字。
///    原来只回 `RenameOutcome`，前端拿不到任何新数据，
///    列表就停在旧名字上 —— 用户以为"改名没生效"。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameApplyResult {
    pub outcome: crate::rename::RenameOutcome,
    pub snapshot: crate::state::Snapshot,
}

/// 执行批量改名。返回执行结果 + 新快照，并把撤销记录写进设置（`renameUndo`）。
#[tauri::command]
pub async fn rename_apply(
    app: AppHandle,
    items: Vec<crate::rename::RenamePlanItem>,
) -> RenameApplyResult {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let songs = state.read(|d| d.songs.clone());

        let (outcome, undo) = crate::rename::apply_rename(&items);

        // 撤销记录：只留**最近一次**批量改名（用户要求"撤销上一次"）。
        // 多条历史意义不大，反而让"撤销"变得不可预测。
        if let Some(u) = undo {
            if let Ok(json) = serde_json::to_value(&u) {
                let _ = state.set_setting("renameUndo", json);
            }
        }

        // 同步标签 + 刷新索引里的路径，保证列表立刻显示新名字
        crate::rename::sync_tags_after_rename(&songs, &items);

        // 把索引里的 filepath 换掉。不做整库重扫 —— 那会卡几秒，
        // 而且用户的排序/当前播放都会被重置。
        // 🔴 索引要同时更新 **路径 + 歌名**。
        //
        //    原来只改了 `filepath`，`title` 还是旧值 —— 而歌曲列表显示的
        //    正是 `title`。于是用户改完名，文件名变了、列表却纹丝不动，
        //    看起来像"根本没改"。
        //
        //    歌名从**新文件名**反解（`歌手 - 歌名` 取后半段），
        //    这与用户最终看到的文件名同源，不会再出现两边不一致。
        let moved: Vec<(String, String, String)> = items
            .iter()
            .filter(|i| i.status == "ok")
            .map(|i| {
                let stem = std::path::Path::new(&i.new_name)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| i.new_name.clone());
                let (_, title) = crate::audio_meta::split_artist_title(&stem);
                let title = if title.trim().is_empty() { stem } else { title };
                (i.old_path.clone(), i.new_path.clone(), title)
            })
            .collect();
        if !moved.is_empty() {
            state.write(|d| {
                for song in d.songs.iter_mut() {
                    if let Some((_, newp, new_title)) =
                        moved.iter().find(|(old, _, _)| *old == song.filepath)
                    {
                        song.filepath = newp.clone();
                        song.title = new_title.clone();
                        // 歌词路径也可能跟着改了（见 rename_sidecars）
                        if !song.lrc_path.is_empty() {
                            let old_lrc = std::path::Path::new(&song.lrc_path);
                            if let (Some(stem_old), Some(dir)) =
                                (old_lrc.file_stem(), old_lrc.parent())
                            {
                                let new_stem = std::path::Path::new(newp)
                                    .file_stem()
                                    .map(|s| s.to_string_lossy().to_string())
                                    .unwrap_or_default();
                                let ext = old_lrc
                                    .extension()
                                    .map(|e| e.to_string_lossy().to_string())
                                    .unwrap_or_else(|| "lrc".to_string());
                                let cand = dir.join(format!("{new_stem}.{ext}"));
                                if cand.is_file() {
                                    crate::logger::log(&format!(
                                        "歌词路径已跟随更新: {} → {}",
                                        stem_old.to_string_lossy(),
                                        new_stem
                                    ));
                                    song.lrc_path = cand.to_string_lossy().to_string();
                                }
                            }
                        }
                    }
                }
            });
            // 索引变了要落盘，否则重启后回到旧名字
            state.save_library();
        }

        let snapshot = state.snapshot();
        RenameApplyResult { outcome, snapshot }
    })
    .await
    .unwrap_or_else(|_| RenameApplyResult {
        outcome: crate::rename::RenameOutcome {
            renamed: 0,
            skipped: 0,
            failed: vec![("".into(), "改名任务异常退出".into())],
        },
        snapshot: app.state::<AppState>().snapshot(),
    })
}

/// 撤销上一次批量改名。
#[tauri::command]
pub async fn rename_undo(app: AppHandle) -> Result<String, String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let raw = state.get_setting("renameUndo");
        let Some(raw) = raw else {
            return Err("没有可撤销的改名记录".to_string());
        };
        let undo: crate::rename::RenameUndo =
            serde_json::from_value(raw).map_err(|e| format!("撤销记录损坏: {e}"))?;

        let (ok, errors) = crate::rename::undo_rename(&undo);

        // 索引里的路径也要搬回去
        state.write(|d| {
            for song in d.songs.iter_mut() {
                if let Some((_, orig)) = undo.pairs.iter().find(|(cur, _)| *cur == song.filepath) {
                    song.filepath = orig.clone();
                }
            }
        });

        // 撤销只能做一次：立刻清掉记录，防止连点造成状态错乱
        let _ = state.set_setting("renameUndo", serde_json::Value::Null);

        if errors.is_empty() {
            Ok(format!("已撤销 {ok} 个改名"))
        } else {
            Err(format!(
                "撤销 {ok} 个成功，{} 个失败：{}",
                errors.len(),
                errors.join("；")
            ))
        }
    })
    .await
    .map_err(|e| format!("撤销任务异常: {e}"))?
}

/// 是否有可撤销的改名记录（前端据此决定按钮是否可点）
#[tauri::command]
pub fn rename_can_undo(state: State<'_, AppState>) -> bool {
    state
        .get_setting("renameUndo")
        .map(|v| !v.is_null())
        .unwrap_or(false)
}

// ---------------------------------------------------------------- 歌词 / 封面抓取

/// 第一步：扫出缺项。
#[tauri::command]
pub async fn enrich_scan(
    app: AppHandle,
    req: crate::download::enrich::ScanRequest,
) -> crate::download::enrich::ScanResult {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let songs: Vec<Song> = state.read(|d| {
            if req.ids.is_empty() {
                d.songs.clone()
            } else {
                d.songs
                    .iter()
                    .filter(|s| req.ids.contains(&s.id))
                    .cloned()
                    .collect()
            }
        });
        let total = songs.len();
        let mut items: Vec<crate::download::enrich::ScanItem> = Vec::new();
        for s in &songs {
            let (has_lyric, has_cover, has_artist) =
                crate::download::enrich::scan_one(&s.filepath, &s.lrc_path);
            let item = crate::download::enrich::ScanItem {
                id: s.id.clone(),
                path: s.filepath.clone(),
                title: s.title.clone(),
                artist: s.artist.clone(),
                has_lyric,
                has_cover,
                has_artist,
            };
            // 缺项判定与 want / overwrite 相关，逻辑留在 enrich 模块里
            if crate::download::enrich::should_process(&item, req.want, req.overwrite) {
                items.push(item);
            }
        }
        let clean = total.saturating_sub(items.len());
        crate::logger::log(&format!(
            "[enrich] 扫描完成：共 {total} 首，待处理 {} 首",
            items.len()
        ));
        crate::download::enrich::ScanResult {
            items,
            clean,
            total,
        }
    })
    .await
    .unwrap_or_else(|e| {
        crate::logger::log(&format!("[enrich] 扫描失败: {e}"));
        crate::download::enrich::ScanResult {
            items: Vec::new(),
            clean: 0,
            total: 0,
        }
    })
}

/// 第二步：联网匹配 + 写回。
///
/// `apply` 为空 = 只匹配（预演，什么也不写）；
/// 非空 = 对列出的这几项执行写回。
/// 进度通过 `enrich:progress` 事件回推，前端显示进度条。
#[tauri::command]
pub async fn enrich_run(
    app: AppHandle,
    ids: Vec<String>,
    want: crate::download::enrich::Want,
    overwrite: bool,
    apply: Vec<crate::download::enrich::ApplyItem>,
) -> crate::download::enrich::RunReport {
    let handle = app.clone();
    let total_req = ids.len();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let creds = state.credentials.all();

        let songs: Vec<Song> = state.read(|d| {
            d.songs
                .iter()
                .filter(|s| ids.contains(&s.id))
                .cloned()
                .collect()
        });

        if apply.is_empty() {
            // ---------- 只匹配
            let total = songs.len();
            let mut matches: Vec<crate::download::enrich::MatchItem> = Vec::new();
            for (i, s) in songs.iter().enumerate() {
                let _ = app.emit(
                    "enrich:progress",
                    serde_json::json!({ "phase": "match", "done": i, "total": total, "title": s.title }),
                );
                let (need_lyric, need_cover) =
                    crate::download::enrich::gaps_of(&s.filepath, &s.lrc_path);
                let lyric_wanted = want.lyric && (overwrite || need_lyric);
                let cover_wanted = want.cover && (overwrite || need_cover);
                match crate::download::enrich::match_one(
                    &s.title, &s.artist, s.duration, &creds,
                ) {
                    Some(mut m) => {
                        m.id = s.id.clone();
                        m.will_write_lyric = lyric_wanted && m.has_lyric;
                        m.will_write_cover = cover_wanted && m.has_cover;
                        if lyric_wanted && !m.has_lyric {
                            m.note = "这个来源没有歌词".into();
                        } else if cover_wanted && !m.has_cover {
                            m.note = "这个来源没有封面".into();
                        }
                        matches.push(m);
                    }
                    None => matches.push(crate::download::enrich::MatchItem {
                        id: s.id.clone(),
                        title: s.title.clone(),
                        artist: s.artist.clone(),
                        source: String::new(),
                        source_id: String::new(),
                        track_id: String::new(),
                        found_title: String::new(),
                        found_artist: String::new(),
                        duration_delta_ms: 0,
                        found_duration_secs: 0,
                        score: 0.0,
                        confidence: "none".into(),
                        has_lyric: false,
                        has_cover: false,
                        will_write_lyric: false,
                        will_write_cover: false,
                        note: "没有找到匹配的曲目".into(),
                    }),
                }
            }
            let _ = app.emit(
                "enrich:progress",
                serde_json::json!({ "phase": "match", "done": total, "total": total, "title": "" }),
            );
            crate::download::enrich::RunReport {
                applied: crate::download::enrich::ApplyReport {
                    ok: 0,
                    failed: 0,
                    items: Vec::new(),
                },
                matches,
            }
        } else {
            // ---------- 写回
            let by_id: std::collections::HashMap<String, Song> =
                songs.into_iter().map(|s| (s.id.clone(), s)).collect();
            let total = apply.len();
            let mut report = crate::download::enrich::ApplyReport {
                ok: 0,
                failed: 0,
                items: Vec::new(),
            };
            for (i, req) in apply.iter().enumerate() {
                let Some(song) = by_id.get(&req.id) else {
                    report.failed += 1;
                    report.items.push(crate::download::enrich::ApplyItemResult {
                        id: req.id.clone(),
                        ok: false,
                        wrote_lyric: false,
                        wrote_cover: false,
                        lyric_path: String::new(),
                        message: "这首歌已不在音乐库中".into(),
                    });
                    continue;
                };
                let _ = app.emit(
                    "enrich:progress",
                    serde_json::json!({ "phase": "apply", "done": i, "total": total, "title": song.title }),
                );
                let r = crate::download::enrich::apply_one(&song.filepath, req, &creds);
                if r.ok {
                    report.ok += 1;
                } else {
                    report.failed += 1;
                }
                // 歌词写成功 → 把新 .lrc 路径记进音乐库，列表立刻显示「有歌词」
                if r.wrote_lyric && !r.lyric_path.is_empty() {
                    let path = r.lyric_path.clone();
                    let sid = req.id.clone();
                    state.write(|d| {
                        if let Some(s) = d.songs.iter_mut().find(|s| s.id == sid) {
                            s.lrc_path = path;
                        }
                    });
                }
                report.items.push(r);
            }
            state.save_library();
            let _ = app.emit(
                "enrich:progress",
                serde_json::json!({ "phase": "apply", "done": total, "total": total, "title": "" }),
            );
            let _ = app.emit("library-changed", ());
            crate::download::enrich::RunReport {
                applied: report,
                matches: Vec::new(),
            }
        }
    })
    .await;

    result.unwrap_or_else(|e| {
        crate::logger::log(&format!("[enrich] 执行失败: {e}"));
        crate::download::enrich::RunReport {
            applied: crate::download::enrich::ApplyReport {
                ok: 0,
                failed: total_req,
                items: Vec::new(),
            },
            matches: Vec::new(),
        }
    })
}
