//! 网络下载核心模块。
//!
//! 领域拆分（对标 hotdownloader-core 的组织方式，但按本项目重写）：
//!
//! | 文件 | 职责 |
//! |---|---|
//! | `types`    | 共享数据模型（音质、候选流、封面、元数据） |
//! | `http`     | 传输层：UA/Referer、Range 续传、错误分类 |
//! | `adapters` | 音源适配层：`MusicSourceAdapter` 及各平台实现 |
//! | `tasks`    | 任务模型 + 状态机 + 队列表 + 配置 |
//! | `jobs`     | 单个任务的执行流程（含音质降级、后处理） |
//! | `manager`  | 并发 worker、重试调度、事件回推 |
//! | `tagging`  | lofty 标签 / 封面读写 |
//! | `probe`    | 传输前探测：5 级扩展名推断 + 错误页识别 |
//! | `quality`  | 落盘后判定：真假无损（码率 / STREAMINFO） |
//!
//! **与播放管线完全解耦**：这里不 import `crate::audio`，也不碰 cpal / 解码线程。
//! 播放器要的元数据由 `tagging` 独立提供。

pub mod adapters;
pub mod credential;
pub mod eapi;
pub mod enrich;
pub mod http;
pub mod jobs;
pub mod manager;
pub mod probe;
pub mod quality;
pub mod rules;
pub mod rulesync;
pub mod search;
pub mod tagging;
pub mod tasks;
pub mod types;
pub mod updatecheck;

pub use manager::DownloadManager;
pub use credential::{
    CredentialStatus, CredentialStore, PlatformCredential,
};
pub use tasks::{DownloadSettings, DownloadTask, QueueStats};
pub use types::{
    CoverArt, PlatformCapability, Quality, RemoteSong, SearchResponse, TrackMeta,
};

use crate::download::adapters::{MusicSourceAdapter, ResolveInput};


/// 解析一条分享链接（或直接给曲目刷新地址）。
///
/// `preferred` 是用户偏好音质；内部会把它整理成降级链再交给 adapter。
/// 带登录凭据的解析。登录后 `available_quality` 能拿到更高的档位。
pub fn resolve_with(
    text: &str,
    preferred: Quality,
    creds: &[crate::download::credential::PlatformCredential],
) -> Result<RemoteSong, String> {
    let client = http::client().map_err(|e| e.message())?;
    let chain = types::normalize_chain(&[preferred]);
    let Some(adapter) = adapters::detect_with(text, creds) else {
        return Err(
            "暂不支持这个平台，目前支持：网易云音乐、酷狗音乐、QQ 音乐".into(),
        );
    };
    adapter
        .resolve(&client, ResolveInput::Raw(text), &chain)
        .map_err(|e| e.message())
}

/// 平台能力列表（前端设置页渲染用）
pub fn capabilities() -> Vec<PlatformCapability> {
    adapters::capabilities()
}

/// 按音质刷新某首已解析曲目的地址（链接过期时用）
#[allow(dead_code)]
pub fn refresh(platform: &str, song: &RemoteSong, preferred: Quality) -> Result<Vec<types::AudioStream>, String> {
    let chain = types::normalize_chain(&[preferred]);
    let streams = jobs::refresh_streams(platform, song, &chain, &[]);
    if streams.is_empty() {
        Err("刷新音频地址失败".into())
    } else {
        Ok(streams)
    }
}

/// 按 `source_id + track_id` 取完整曲目（搜索 → 下载的衔接点）。
///
/// 走 adapter 的 `resolve_track`，**不新开下载入口** —— 拿到的
/// `RemoteSong` 直接交给 `download_enqueue`。
pub fn resolve_track_with(
    source_id: &str,
    track_id: &str,
    preferred: Quality,
    creds: &[crate::download::credential::PlatformCredential],
) -> Result<RemoteSong, String> {
    let client = http::client().map_err(|e| e.message())?;
    let chain = types::normalize_chain(&[preferred]);
    let Some(adapter) = adapters::find_with(source_id, creds) else {
        return Err(format!("未知音源: {source_id}"));
    };
    adapter
        .resolve_track(&client, track_id, &chain)
        .map_err(|e| e.message())
}

/// 供测试 / 命令层做分发
#[allow(dead_code)]
pub fn adapter_for(text: &str) -> Option<Box<dyn MusicSourceAdapter>> {
    adapters::detect_with(text, &[])
}

pub use tagging::{fetch_remote_cover, read_cover, read_track_meta};
