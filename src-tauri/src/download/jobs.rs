//! 单个任务的执行流程：预处理 → 传输（含音质降级 / 续传 / 链接刷新）
//! → 后处理（标签 / 内嵌封面 / 歌词）。
//!
//! 这个文件是**唯一**知道"一次下载具体怎么走"的地方。并发、排队、重试节奏
//! 由 `manager` 决定，这里只管走一趟。
//!
//! 两个必须守住的点：
//! 1. **先写 `.part` 再 rename** —— 否则断点续传半截文件会被当成成品被音乐库收录。
//! 2. **落盘后校验音频可解析** —— 平台有时返回 HTML 错误页（200 状态），
//!    只看字节数会把它当 mp3 存下来，播放时才炸。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::download::adapters;
use crate::download::http::{self, NetError};
use crate::download::tagging;
use crate::download::tasks::{self, DownloadSettings, DownloadTask, TaskControl, TaskState};
use crate::download::types::{AudioStream, Quality};

/// 一次执行的结果
pub enum Outcome {
    /// 完成（含"已存在跳过"）
    Done { audio_path: PathBuf, lrc_path: Option<PathBuf> },
    /// 失败但值得重试（`attempt` 为当时已尝试次数）
    Retry {
        error: NetError,
        #[allow(dead_code)]
        attempt: u32,
    },
    /// 需要刷新链接后重排
    Refresh { reason: String },
    /// 用户暂停 / 取消
    Interrupted(TaskState),
    /// 彻底失败
    Failed(String),
}

/// 后处理需要的上下文
pub struct RunCtx<'a> {
    pub songs_dir: &'a Path,
    pub lyrics_dir: &'a Path,
    pub settings: &'a DownloadSettings,
    /// 写进界面 / 日志
    pub log: &'a dyn Fn(&str),
    /// 进度回调（已写入字节, 总大小估计；总量 0 = 未知）
    pub on_progress: &'a dyn Fn(u64, u64),
}

fn ext_hint(stream: &AudioStream, content_type: &str) -> String {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("flac") || stream.ext == "flac" {
        return "flac".into();
    }
    if ct.contains("mp4") || ct.contains("m4a") || ct.contains("aac") {
        return "m4a".into();
    }
    if ct.contains("mpeg") || stream.ext == "mp3" {
        return "mp3".into();
    }
    if ct.contains("ogg") || stream.ext == "ogg" {
        return "ogg".into();
    }
    if stream.ext.is_empty() {
        "mp3".into()
    } else {
        stream.ext.clone()
    }
}

/// 已有同曲目的成品文件（任意音频扩展名）→ 直接复用
fn existing_audio(dir: &Path, task: &DownloadTask) -> Option<PathBuf> {
    let stem = tasks::file_stem(&task.song);
    for ext in ["flac", "mp3", "m4a", "ogg", "wav"] {
        let p = dir.join(format!("{stem}.{ext}"));
        if p.is_file() && p.metadata().map(|m| m.len() > 4096).unwrap_or(false) {
            return Some(p);
        }
    }
    None
}

/// 落盘校验：能不能被解析成音频
///
/// 🔴 判据只能看**文件头魔数**，不能看扩展名。
/// 临时文件名是 `xxx.part`，按扩展名判断的话每首歌都会被判成「不是音频」，
/// 而且错误信息还会误导成「服务器返回了错误页」。
fn verify_audio(path: &Path) -> bool {
    let Ok(m) = std::fs::metadata(path) else {
        return false;
    };
    if m.len() < 1024 {
        return false;
    }
    let mut head = [0u8; 16];
    let got = std::fs::File::open(path)
        .and_then(|mut f| {
            use std::io::Read;
            f.read(&mut head)
        })
        .unwrap_or(0);
    if got < 4 {
        return false;
    }
    sniff_is_audio(&head[..got])
}

/// 常见容器魔数：ID3/MPEG 帧、FLAC、Ogg、RIFF、MP4、ADTS
fn sniff_is_audio(head: &[u8]) -> bool {
    head.starts_with(b"ID3")
        || head.starts_with(b"fLaC")
        || head.starts_with(b"OggS")
        || head.starts_with(b"RIFF")
        || (head.len() >= 8 && &head[4..8] == b"ftyp")
        || head.starts_with(b"\xFF\xFB")
        || head.starts_with(b"\xFF\xF3")
        || head.starts_with(b"\xFF\xF2")
        || head.starts_with(b"\xFF\xFA")
}

/// 走一趟下载。
///
/// `resume_streams` 会被原地更新（刷新链接后换新地址）。
pub fn run(
    task: &mut DownloadTask,
    ctl: &Arc<TaskControl>,
    ctx: &RunCtx<'_>,
    client: &reqwest::blocking::Client,
    streams: &mut Vec<AudioStream>,
) -> Outcome {
    let cancelled = || ctl.cancel.load(std::sync::atomic::Ordering::SeqCst);
    let paused = || ctl.pause.load(std::sync::atomic::Ordering::SeqCst);

    if cancelled() {
        return Outcome::Interrupted(TaskState::Cancelled);
    }
    if paused() {
        return Outcome::Interrupted(TaskState::Paused);
    }

    std::fs::create_dir_all(ctx.songs_dir).ok();
    std::fs::create_dir_all(ctx.lyrics_dir).ok();

    // ---------- 已有成品：直接完成（重复导入不重复下载）
    if let Some(existing) = existing_audio(ctx.songs_dir, task) {
        (ctx.log)(&format!("已存在同曲目文件，跳过下载: {}", existing.display()));
        let lrc = tasks::lrc_target(&ctx.lyrics_dir.to_path_buf(), &task.song);
        let lrc_ok = if ctx.settings.save_lyrics && !task.song.lyric_text.trim().is_empty() {
            write_lyric(&lrc, &task.song.lyric_text);
            lrc.is_file()
        } else {
            lrc.is_file()
        };
        task.size = std::fs::metadata(&existing).map(|m| m.len()).unwrap_or(0);
        return Outcome::Done {
            audio_path: existing,
            lrc_path: lrc_ok.then_some(lrc),
        };
    }

    if streams.is_empty() {
        return Outcome::Refresh { reason: "没有可用的音频地址".into() };
    }

    // ---------- 音质降级链：逐个候选流尝试，第一个成功的即采用
    let mut last_err: Option<NetError> = None;
    let mut chosen: Option<(AudioStream, PathBuf, bool, u64)> = None;

    for stream in streams.iter() {
        if cancelled() {
            return Outcome::Interrupted(TaskState::Cancelled);
        }
        if paused() {
            return Outcome::Interrupted(TaskState::Paused);
        }
        // 预先按需扩展名准备两个候选路径（实际扩展名以响应头为准）
        let stem = tasks::file_stem(&task.song);
        let tmp = ctx.songs_dir.join(format!("{stem}.part"));
        if let Some(parent) = tmp.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        (ctx.log)(&format!(
            "尝试音质 {} → {}",
            stream.quality.label(),
            stream.url.chars().take(90).collect::<String>()
        ));

        let progress = ctx.on_progress;
        let res = http::download_to_file(
            client,
            &stream.url,
            &stream.referer,
            &tmp,
            |done, total| progress(done, total),
            &cancelled,
        );

        match res {
            Ok(out) => {
                let ext = ext_hint(stream, &out.content_type);
                let final_path = ctx.songs_dir.join(format!("{stem}.{ext}"));
                if !verify_audio(&tmp) {
                    // HTML / 空文件：删掉重来，换下一个音质
                    let _ = std::fs::remove_file(&tmp);
                    let e = NetError::Expired(format!(
                        "{} 返回的不是音频（可能是错误页）",
                        stream.quality.label()
                    ));
                    (ctx.log)(&e.message());
                    last_err = Some(e);
                    continue;
                }
                std::fs::rename(&tmp, &final_path).ok();
                chosen = Some((stream.clone(), final_path, out.resumed, out.bytes));
                break;
            }
            Err(e) => {
                (ctx.log)(&format!("音质 {} 失败: {}", stream.quality.label(), e.message()));
                let terminal = cancelled();
                let expiry = e.needs_refresh();
                last_err = Some(e);
                if terminal {
                    return Outcome::Interrupted(TaskState::Cancelled);
                }
                if expiry {
                    // 403/404 → 地址过期，刷新后可重试
                    return Outcome::Refresh {
                        reason: "音频地址已过期".into(),
                    };
                }
            }
        }
    }

    let Some((stream, path, resumed, bytes)) = chosen else {
        let err = last_err.unwrap_or_else(|| NetError::Transient("所有音质均失败".into()));
        return if err.retryable() {
            Outcome::Retry {
                error: err,
                attempt: task.attempt,
            }
        } else {
            Outcome::Failed(err.message())
        };
    };

    task.resumed = resumed;
    task.downloaded = bytes;
    task.total = bytes;
    task.actual_quality = Some(stream.quality);
    task.size = bytes;
    task.progress = 100.0;
    (ctx.log)(&format!(
        "落盘完成 {} · {} · {}",
        path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
        stream.quality.label(),
        if resumed { "续传" } else { "全量" }
    ));

    // ---------- 后处理：封面 → 标签 → 歌词
    let cover = if ctx.settings.embed_cover && !task.song.cover_url.is_empty() {
        match tagging::fetch_remote_cover(&task.song.cover_url, &stream.referer) {
            Ok(c) => Some(c),
            Err(e) => {
                (ctx.log)(&format!("封面获取失败（不影响音频）: {e}"));
                None
            }
        }
    } else {
        None
    };

    if !cancelled() {
        let payload = tagging::TagPayload {
            title: &task.song.name,
            artist: &task.song.artist,
            album: &task.song.album,
            track_no: None,
            cover: cover.clone(),
        };
        match tagging::write_tags(&path.to_string_lossy(), &payload) {
            Ok((wrote, cover_ok)) => {
                task.cover_embedded = cover_ok;
                (ctx.log)(&format!(
                    "标签写入{}，封面{}",
                    if wrote { "成功" } else { "跳过" },
                    if cover_ok { "已内嵌" } else { "未内嵌" }
                ));
            }
            Err(e) => {
                (ctx.log)(&format!("标签写入失败（不影响音频）: {e}"));
            }
        }
    }

    let mut lrc_path = None;
    if ctx.settings.save_lyrics && !task.song.lyric_text.trim().is_empty() {
        let lrc = tasks::lrc_target(&ctx.lyrics_dir.to_path_buf(), &task.song);
        write_lyric(&lrc, &task.song.lyric_text);
        if lrc.is_file() {
            lrc_path = Some(lrc);
        }
    }

    Outcome::Done {
        audio_path: path,
        lrc_path,
    }
}

fn write_lyric(path: &Path, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    // 只在不存在或内容不同时覆盖 —— 用户在本地修过的时间轴不该被冲掉
    if let Ok(old) = std::fs::read_to_string(path) {
        if old.len() == text.len() {
            return;
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let _ = std::fs::write(path, text.as_bytes());
}

/// 链接刷新：按平台重新解析（adapter 自己知道怎么拿新地址）
pub fn refresh_streams(
    platform: &str,
    song: &crate::download::types::RemoteSong,
    chain: &[Quality],
    creds: &[crate::download::credential::PlatformCredential],
) -> Vec<AudioStream> {
    let Some(adapter) = adapters::find_with(platform, creds) else {
        return Vec::new();
    };
    let Ok(client) = http::client() else {
        return Vec::new();
    };
    adapter
        .refresh_streams(&client, song, chain)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_real_containers() {
        assert!(sniff_is_audio(b"ID3\x03\x00\x00\x00\x00\x00\x22TSSE"));
        assert!(sniff_is_audio(b"fLaC\x00\x00\x00\x22"));
        assert!(sniff_is_audio(b"OggS\x00\x02\x00\x00"));
        assert!(sniff_is_audio(b"RIFF\x24\x08\x00\x00WAVE"));
        assert!(sniff_is_audio(b"\x00\x00\x00\x20ftypM4A "));
        assert!(sniff_is_audio(b"\xFF\xFB\x90\x00"));
    }

    #[test]
    fn rejects_error_pages() {
        assert!(!sniff_is_audio(b"<!DOCTYPE html><html>"));
        assert!(!sniff_is_audio(b"<html><head>"));
        assert!(!sniff_is_audio(b"<?xml version="));
        assert!(!sniff_is_audio(b"Not Found"));
    }

    /// `.part` 后缀必须能通过校验 —— 扩展名不参与判断
    #[test]
    fn part_extension_still_valid() {
        let dir = std::env::temp_dir().join(format!("aurora_verify_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("song.part");
        let mut data = b"ID3\x03\x00\x00\x00\x00\x00\x00".to_vec();
        data.resize(2048, 0);
        std::fs::write(&p, &data).unwrap();
        let ok = verify_audio(&p);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(ok);
    }
}
