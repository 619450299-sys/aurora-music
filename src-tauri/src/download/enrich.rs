//! 歌词 / 封面抓取器。
//!
//! 目标：本地歌缺 `.lrc`、缺内嵌封面、缺歌手标签时，**联网找回来并写回磁盘**。
//!
//! 复用而非重造：
//! - 搜索走 `download::search::search_all_with`（已有 5s/8s 超时 + 单源失败隔离）
//! - 取详情走 `MusicSourceAdapter::resolve_track`（`RemoteSong.lyric_text` 就是 LRC 原文）
//! - 写封面只调 `tagging` 的写路径，**不覆盖已有 title/artist/album**
//!
//! 三条硬约束：
//! 1. **默认只补缺项**，不覆盖用户已有内容（覆盖要显式传 `overwrite`）
//! 2. **低置信度必须人工勾选**，绝不自动写（打分在 `score()` 里）
//! 3. 写盘是阻塞 IO → 命令层全部 `spawn_blocking`

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::download::adapters;
use crate::download::http;
use crate::download::search;
use crate::download::tagging;
use crate::download::types::Quality;

/// 时长差超过这个值直接判定「不是同一首」
const MAX_DURATION_DELTA_MS: u64 = 8000;
/// 高分门槛：达到就算「高置信度」，默认勾选
const HIGH_CONFIDENCE: f32 = 0.74;

// ---------------------------------------------------------------- 请求 / 结果模型

/// 要补什么。前端用复选框拼出来。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Want {
    #[serde(default)]
    pub lyric: bool,
    #[serde(default)]
    pub cover: bool,
}

impl Want {
    fn any(&self) -> bool {
        self.lyric || self.cover
    }
}

/// 扫描范围
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanRequest {
    /// 目标歌曲 id；空 = 整库
    #[serde(default)]
    pub ids: Vec<String>,
    pub want: Want,
    /// true = 已有内容也覆盖；false = 只补缺项（默认）
    #[serde(default)]
    pub overwrite: bool,
}

/// 一首歌的缺项状态
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanItem {
    pub id: String,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub has_lyric: bool,
    pub has_cover: bool,
    pub has_artist: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    /// 需要处理的曲目
    pub items: Vec<ScanItem>,
    /// 扫过但不需要处理的曲目数
    pub clean: usize,
    /// 曲目总数
    pub total: usize,
}

/// 一首歌的匹配结果（前端表格一行）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchItem {
    pub id: String,
    pub title: String,
    pub artist: String,
    /// 命中的平台中文名；未命中为空
    pub source: String,
    pub source_id: String,
    pub track_id: String,
    /// 平台上的歌名 / 歌手（用来眼见为实）
    pub found_title: String,
    pub found_artist: String,
    pub duration_delta_ms: u64,
    pub found_duration_secs: u64,
    /// 0..1
    pub score: f32,
    pub confidence: String,
    pub has_lyric: bool,
    pub has_cover: bool,
    /// 是否会被写歌词 / 写封面（按 want + overwrite 算好，前端直接显示）
    pub will_write_lyric: bool,
    pub will_write_cover: bool,
    pub note: String,
}

/// 写回一项的请求
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyItem {
    pub id: String,
    pub source_id: String,
    pub track_id: String,
    pub want_lyric: bool,
    pub want_cover: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyItemResult {
    pub id: String,
    pub ok: bool,
    pub wrote_lyric: bool,
    pub wrote_cover: bool,
    pub lyric_path: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyReport {
    pub ok: usize,
    pub failed: usize,
    pub items: Vec<ApplyItemResult>,
}

/// `enrich_run` 的返回：匹配阶段只填 `matches`，写回阶段只填 `applied`
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
    pub applied: ApplyReport,
    pub matches: Vec<MatchItem>,
}

// ---------------------------------------------------------------- 扫描

/// 判定一首歌缺什么。走 `tagging::read_track_meta`（lofty 自探测格式）。
pub fn scan_one(path: &str, lrc_path: &str) -> (bool, bool, bool) {
    // 歌词：库里记了路径且文件还在，或者同目录有同名 lrc
    let lyric_ok = (!lrc_path.is_empty() && Path::new(lrc_path).is_file())
        || crate::audio_meta::find_matching_lrc(path).is_some();
    let meta = tagging::read_track_meta(path);
    let cover_ok = meta.as_ref().map(|m| m.cover.is_some()).unwrap_or(false);
    let artist_ok = meta
        .as_ref()
        .and_then(|m| m.artist.clone())
        .map(|a| !a.trim().is_empty())
        .unwrap_or(false);
    (lyric_ok, cover_ok, artist_ok)
}

/// 判断「这首歌是否需要进入匹配阶段」。
///
/// 覆盖模式下：只要用户勾了那一项就算要处理（哪怕本来就有）。
/// 非覆盖模式：只处理确实缺的那一项。
pub fn should_process(item: &ScanItem, want: Want, overwrite: bool) -> bool {
    if !want.any() {
        return false;
    }
    let lyric_need = want.lyric && (overwrite || !item.has_lyric);
    let cover_need = want.cover && (overwrite || !item.has_cover);
    lyric_need || cover_need
}

/// 现在（去看磁盘）还缺哪些项。返回 `(缺歌词, 缺封面)`。
///
/// 扫描到匹配之间用户可能已经手动补过，所以匹配阶段重新看一眼。
pub fn gaps_of(path: &str, lrc_path: &str) -> (bool, bool) {
    let (has_lyric, has_cover, _) = scan_one(path, lrc_path);
    (!has_lyric, !has_cover)
}

// ---------------------------------------------------------------- 匹配

/// 归一化：去掉空格、括号内容、大小写差异，用于相似度比较。
fn norm_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0i32;
    for ch in s.chars() {
        match ch {
            '(' | '（' | '[' | '【' => depth += 1,
            ')' | '）' | ']' | '】' => {
                if depth > 0 {
                    depth -= 1
                }
            }
            _ if depth > 0 => {}
            _ => {
                if ch.is_alphanumeric() || (ch as u32) > 0x2e80 {
                    out.push(ch)
                }
            }
        }
    }
    out.to_lowercase()
}

/// 字符级 Jaccard 相似度。中文歌名用编辑距离收益不大，交集比例够用。
fn similarity(a: &str, b: &str) -> f32 {
    let a = norm_text(a);
    let b = norm_text(b);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let sa: std::collections::HashSet<char> = a.chars().collect();
    let sb: std::collections::HashSet<char> = b.chars().collect();
    let inter = sa.intersection(&sb).count() as f32;
    let union = sa.union(&sb).count() as f32;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// 综合打分：歌名 0.55 + 歌手 0.30 + 时长 0.15
fn score(
    title: &str,
    artist: &str,
    duration_ms: u64,
    found_title: &str,
    found_artist: &str,
    found_secs: u64,
) -> (f32, u64) {
    let ts = similarity(title, found_title);
    // 本地没歌手时，不给歌手分也不扣分（按歌名判）
    let asim = if artist.trim().is_empty() {
        ts
    } else {
        // 平台返回 "A/B" 多歌手，任一方向匹配即算
        found_artist
            .split(['/', '&', ',', '、'])
            .map(|p| similarity(artist, p.trim()))
            .fold(0.0f32, f32::max)
    };
    let delta = if duration_ms > 0 && found_secs > 0 {
        duration_ms.abs_diff(found_secs.saturating_mul(1000))
    } else {
        0
    };
    // 🔴 时长差过大必须是**否决项**，不能只是扣分。
    // 只扣分的话「歌名歌手全对、时长差 200 秒」仍能拿到 0.85，
    // 会被当成高置信度自动勾选 —— 那是另一个版本（现场 / 伴奏）。
    let dur_score = if duration_ms == 0 || found_secs == 0 {
        0.5 // 未知时长：给中性分，不奖励也不惩罚
    } else if delta > MAX_DURATION_DELTA_MS {
        return (0.0, delta);
    } else {
        1.0 - (delta as f32 / MAX_DURATION_DELTA_MS as f32)
    };
    (ts * 0.55 + asim * 0.30 + dur_score * 0.15, delta)
}

/// 给一首歌找最佳匹配。`creds` 用于登录态搜索。
pub fn match_one(
    title: &str,
    artist: &str,
    duration_ms: u64,
    creds: &[crate::download::credential::PlatformCredential],
) -> Option<MatchItem> {
    let query = if artist.trim().is_empty() {
        title.to_string()
    } else {
        format!("{title} {artist}")
    };
    let resp = search::search_all_with(&query, Quality::Lossless, 5, creds);
    let mut best: Option<MatchItem> = None;
    for r in resp.results {
        let (s, delta) = score(
            title,
            artist,
            duration_ms,
            &r.title,
            &r.artist,
            r.duration_secs as u64,
        );
        if delta > 0 && delta > MAX_DURATION_DELTA_MS {
            continue;
        }
        if best.as_ref().map(|b| s > b.score).unwrap_or(true) {
            let (has_lyric, has_cover) = probe_detail(&r.source_id, &r.track_id, creds);
            best = Some(MatchItem {
                id: String::new(),
                title: title.to_string(),
                artist: artist.to_string(),
                source: r.source_name.clone(),
                source_id: r.source_id.clone(),
                track_id: r.track_id.clone(),
                found_title: r.title.clone(),
                found_artist: r.artist.clone(),
                duration_delta_ms: delta,
                found_duration_secs: r.duration_secs as u64,
                score: s,
                confidence: if s >= HIGH_CONFIDENCE {
                    "high".into()
                } else if s >= 0.45 {
                    "mid".into()
                } else {
                    "low".into()
                },
                has_lyric,
                has_cover,
                will_write_lyric: false,
                will_write_cover: false,
                note: String::new(),
            });
        }
    }
    best
}

/// 轻量探测：这条命中有没有歌词 / 封面。
///
/// 走 `resolve_track` 会把整条流地址都解析出来，比较重；
/// 但 adapter 没有「只问歌词」的接口，只能借用它。命中的数量不大
/// （只对每首歌的最佳候选探测一次），可以接受。
fn probe_detail(
    source_id: &str,
    track_id: &str,
    creds: &[crate::download::credential::PlatformCredential],
) -> (bool, bool) {
    let Ok(client) = http::client() else {
        return (false, false);
    };
    let list = adapters::registry_with(creds);
    let Some(adapter) = list.iter().find(|a| a.key() == source_id) else {
        return (false, false);
    };
    let chain = crate::download::types::normalize_chain(&[Quality::Lossless]);
    match adapter.resolve_track(&client, track_id, &chain) {
        Ok(remote) => (
            !remote.lyric_text.trim().is_empty(),
            !remote.cover_url.trim().is_empty(),
        ),
        Err(_) => (false, false),
    }
}

// ---------------------------------------------------------------- 写回

/// 歌词落同级同名 `.lrc`。返回写入路径（失败返回错误）。
///
/// 用 UTF-8 无 BOM：Windows 的 foobar / 各类播放器都认。
pub fn write_lyric_sidecar(audio_path: &str, lyric: &str) -> Result<String, String> {
    let p = Path::new(audio_path);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| "无法从路径取出文件名".to_string())?;
    let dir = p.parent().ok_or_else(|| "路径没有父目录".to_string())?;
    let target: PathBuf = dir.join(format!("{stem}.lrc"));
    let body = lyric.replace("\r\n", "\n");
    // 已经是 LRC（含 [mm:ss]）就原样写；纯文本歌词补一层无时间轴的头
    let text = if body.contains('[') {
        body
    } else {
        format!("[00:00.00]{body}")
    };

    // 🔴 覆盖前先备份。
    //
    //    补全是在联网匹配基础上做的，**匹配错了是很常见的事**
    //    （同名不同版本、翻唱、纯音乐被匹到人声版）。
    //    一旦覆盖，用户精心对齐过的原始歌词就永久丢失了 ——
    //    这种损失比"多一个 .bak 文件"严重得多。
    //
    //    命名用 `.lrc.bak` 而不是 `.lrc.旧`：中文文件名在某些
    //    zip / 同步工具里容易出错，纯 ASCII 后缀最稳。
    //
    //    只在目标已存在时备份；备份失败不阻断写入（宁可写进去，
    //    也不要因为备份出问题导致整个补全流程失败）。
    if target.is_file() {
        let bak = dir.join(format!("{stem}.lrc.bak"));
        match std::fs::copy(&target, &bak) {
            Ok(_) => crate::logger::log(&format!(
                "已备份原歌词: {} → {}",
                target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                bak.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
            )),
            Err(e) => crate::logger::log(&format!("备份原歌词失败（继续覆盖）: {e}")),
        }
    }

    std::fs::write(&target, text.as_bytes())
        .map_err(|e| format!("写歌词文件失败: {e}"))?;
    Ok(target.to_string_lossy().to_string())
}

/// 从平台取封面并内嵌。只加 `CoverFront` 图，不动其它标签字段。
pub fn embed_cover(
    audio_path: &str,
    source_id: &str,
    track_id: &str,
    creds: &[crate::download::credential::PlatformCredential],
) -> Result<(), String> {
    let client = http::client().map_err(|e| e.message())?;
    let list = adapters::registry_with(creds);
    let adapter = list
        .iter()
        .find(|a| a.key() == source_id)
        .ok_or_else(|| format!("未知音源 {source_id}"))?;
    let chain = crate::download::types::normalize_chain(&[Quality::Lossless]);
    let remote = adapter
        .resolve_track(&client, track_id, &chain)
        .map_err(|e| e.message())?;
    if remote.cover_url.trim().is_empty() {
        return Err("这个来源没有封面图".into());
    }
    // CDN 普遍校验 Referer，直接裸请求会 403。
    // 优先级：流的 referer（同源）→ 平台首页兜底。
    let referer = remote
        .streams
        .first()
        .map(|s| s.referer.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| platform_referer(source_id));
    let cover = tagging::fetch_remote_cover(&remote.cover_url, &referer)?;
    tagging::write_cover_only(audio_path, &cover)
}

/// 各平台封面 CDN 认的 Referer。
///
/// 从规则读（与各 adapter 用同一个 `referer` 字段）—— 避免这里和
/// adapter 里的 referer 出现两份值不一致。空串表示该平台没配。
fn platform_referer(source_id: &str) -> String {
    crate::download::rules::with_rules(|r| {
        let v = crate::download::rules::string_field(r, source_id, "referer");
        if v.is_empty() {
            // 规则里没配这个平台（比如未知 id）→ 走内置兜底
            match source_id {
                "netease" => "https://music.163.com/".into(),
                "kugou" => "https://www.kugou.com/".into(),
                "qqmusic" => "https://y.qq.com/".into(),
                _ => String::new(),
            }
        } else {
            v
        }
    })
}

/// 一次性取歌词原文（写 `.lrc` 用）
fn fetch_lyric(
    source_id: &str,
    track_id: &str,
    creds: &[crate::download::credential::PlatformCredential],
) -> Result<String, String> {
    let client = http::client().map_err(|e| e.message())?;
    let list = adapters::registry_with(creds);
    let adapter = list
        .iter()
        .find(|a| a.key() == source_id)
        .ok_or_else(|| format!("未知音源 {source_id}"))?;
    let chain = crate::download::types::normalize_chain(&[Quality::Lossless]);
    let remote = adapter
        .resolve_track(&client, track_id, &chain)
        .map_err(|e| e.message())?;
    if remote.lyric_text.trim().is_empty() {
        return Err("这个来源没有歌词".into());
    }
    Ok(remote.lyric_text)
}

/// 应用一项
pub fn apply_one(
    audio_path: &str,
    req: &ApplyItem,
    creds: &[crate::download::credential::PlatformCredential],
) -> ApplyItemResult {
    let mut result = ApplyItemResult {
        id: req.id.clone(),
        ok: false,
        wrote_lyric: false,
        wrote_cover: false,
        lyric_path: String::new(),
        message: String::new(),
    };
    let mut msgs: Vec<String> = Vec::new();

    if req.want_lyric {
        match fetch_lyric(&req.source_id, &req.track_id, creds)
            .and_then(|t| write_lyric_sidecar(audio_path, &t))
        {
            Ok(path) => {
                result.wrote_lyric = true;
                result.lyric_path = path;
                msgs.push("歌词已写入".into());
            }
            Err(e) => msgs.push(format!("歌词失败：{e}")),
        }
    }
    if req.want_cover {
        match embed_cover(audio_path, &req.source_id, &req.track_id, creds) {
            Ok(()) => {
                result.wrote_cover = true;
                msgs.push("封面已内嵌".into());
            }
            Err(e) => msgs.push(format!("封面失败：{e}")),
        }
    }

    result.ok = result.wrote_lyric || result.wrote_cover;
    result.message = if msgs.is_empty() {
        "没有需要写入的内容".into()
    } else {
        msgs.join(" · ")
    };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overwriting_lyric_backs_up_the_original() {
        let dir = std::env::temp_dir().join("aurora_lyric_bak_test");
        let _ = std::fs::create_dir_all(&dir);
        let audio = dir.join("song.mp3");
        std::fs::write(&audio, b"x").unwrap();

        // 第一次写入：没有旧文件，不该产生 .bak
        let p1 = write_lyric_sidecar(&audio.to_string_lossy(), "[00:01.00]原始第一行").unwrap();
        let bak = dir.join("song.lrc.bak");
        assert!(!bak.exists(), "首次写入不该有备份");

        // 第二次写入（覆盖）：必须留下原内容的备份
        let p2 = write_lyric_sidecar(&audio.to_string_lossy(), "[00:01.00]补全的错误歌词").unwrap();
        assert_eq!(p1, p2);
        assert!(bak.is_file(), "覆盖前必须备份");
        let saved = std::fs::read_to_string(&bak).unwrap();
        assert!(saved.contains("原始第一行"), "备份里应是原内容，实际: {saved}");
        let now = std::fs::read_to_string(&p2).unwrap();
        assert!(now.contains("补全的错误歌词"));

        let _ = std::fs::remove_file(&p2);
        let _ = std::fs::remove_file(&bak);
        let _ = std::fs::remove_file(&audio);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn similarity_ignores_brackets_and_case() {
        assert!(similarity("夜行 (Live)", "夜行") > 0.9);
        assert!((similarity("Just A Song", "just a song") - 1.0).abs() < 1e-6);
        assert!(similarity("夜行", "冈仁波齐") < 0.3);
    }

    #[test]
    fn score_rejects_long_duration_gap() {
        let (s, delta) = score("夜行", "五年", 200_000, "夜行", "五年", 400);
        assert!(delta > MAX_DURATION_DELTA_MS);
        assert!(s < HIGH_CONFIDENCE);
    }

    #[test]
    fn score_prefers_exact_pair() {
        let (s, _) = score("夜行", "五年", 200_000, "夜行", "五年", 200);
        assert!(s >= HIGH_CONFIDENCE);
    }

    #[test]
    fn lyric_falls_back_to_timed_header() {
        let dir = std::env::temp_dir();
        let audio = dir.join("aurora_enrich_test.mp3");
        std::fs::write(&audio, b"x").unwrap();
        let out = write_lyric_sidecar(&audio.to_string_lossy(), "第一行\n第二行").unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.starts_with("[00:00.00]"));
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&audio);
    }
}
