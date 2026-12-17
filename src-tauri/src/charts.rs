//! 当前热歌榜（只读发现入口）。
//!
//! 🔴 与下载 / 在线播放解耦：这里只抓榜单的**歌名 + 歌手**，
//! 点击后把歌名填进搜索框并触发既有 `music_search`。不解析音频地址，
//! 不 import `audio`，不碰下载队列，也不加入歌曲列表。
//!
//! 三条硬约束：
//! 1. 单平台失败不能拖垮其余平台 —— 每源独立线程 + 超时，失败进 `state`。
//! 2. 缓存优先：默认 30 分钟内直接读缓存；手动刷新才强制联网。
//! 3. 接口地址走嗅探规则（`hotChart` 端点），平台改版可以热更，不必重编译。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::download::{http, rules};
use crate::logger::log;

const LIMIT: usize = 8;
const CACHE_TTL_MS: u64 = 30 * 60 * 1000;
const SOURCE_TIMEOUT: Duration = Duration::from_secs(6);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(8);
const NETEASE_HOT_CHART_ID: &str = "3778678";
const QQ_HOT_TOP_ID: u64 = 26;

/// 并发刷新串行锁。榜单不是高频操作，没必要让两个刷新互相打架。
static FETCH_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChartState {
    Ok,
    Error,
    Timeout,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartSong {
    pub rank: u32,
    pub title: String,
    pub artist: String,
    /// 填进搜索框的关键词。只用歌名 —— 平台搜索对「歌名 + 歌手」的支持不一致。
    pub query: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartPlatform {
    pub source_id: String,
    pub source_name: String,
    pub chart_name: String,
    pub state: ChartState,
    pub message: String,
    pub songs: Vec<ChartSong>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartResponse {
    pub platforms: Vec<ChartPlatform>,
    /// Unix epoch 毫秒，前端格式化成「更新于 HH:mm」
    pub fetched_at_ms: u64,
    /// 有平台更新失败、正在展示上次缓存
    pub stale: bool,
}

struct Outcome {
    source_id: &'static str,
    source_name: &'static str,
    elapsed_ms: u64,
    result: Result<(String, Vec<ChartSong>), String>,
}

/// 前端入口。缓存新鲜就秒回；失败永远返回结构化结果，不向上抛异常。
pub fn load_or_refresh(dir: &Path, force: bool) -> Result<ChartResponse, String> {
    let cache = read_cache(dir);
    if !force {
        if let Some(hit) = cache.as_ref().filter(|c| is_fresh(c.fetched_at_ms)) {
            return Ok(hit.clone());
        }
    }

    let _guard = FETCH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 等锁期间可能已被另一个刷新填好缓存，再查一次。
    if !force {
        if let Some(hit) = read_cache(dir).filter(|c| is_fresh(c.fetched_at_ms)) {
            return Ok(hit.clone());
        }
    }

    let mut fresh = fetch_all();
    let any_ok = fresh.platforms.iter().any(|p| p.state == ChartState::Ok);
    let mut used_cache = false;

    for p in fresh.platforms.iter_mut() {
        if p.state == ChartState::Ok || p.songs.len() >= LIMIT {
            continue;
        }
        if let Some(old) = cache
            .as_ref()
            .and_then(|c| c.platforms.iter().find(|x| x.source_id == p.source_id))
        {
            if !old.songs.is_empty() {
                p.songs = old.songs.clone();
                if p.chart_name.is_empty() {
                    p.chart_name = old.chart_name.clone();
                }
                p.message = format!("{}，展示缓存", p.message);
                used_cache = true;
            }
        }
    }

    fresh.stale = used_cache || fresh.platforms.iter().any(|p| p.state != ChartState::Ok);
    fresh.fetched_at_ms = if any_ok {
        now_ms()
    } else {
        cache.as_ref().map(|c| c.fetched_at_ms).unwrap_or_else(now_ms)
    };

    if any_ok {
        write_cache(dir, &fresh);
    } else {
        log("[charts] 三个平台都未返回热歌榜，界面将展示缓存或空态");
    }
    Ok(fresh)
}

fn is_fresh(fetched_at_ms: u64) -> bool {
    let now = now_ms();
    now >= fetched_at_ms && now.saturating_sub(fetched_at_ms) < CACHE_TTL_MS
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn cache_path(dir: &Path) -> PathBuf {
    dir.join("hot-charts-cache.json")
}

fn read_cache(dir: &Path) -> Option<ChartResponse> {
    let text = fs::read_to_string(cache_path(dir)).ok()?;
    match serde_json::from_str::<ChartResponse>(&text) {
        Ok(v) if !v.platforms.is_empty() => Some(v),
        Ok(_) => None,
        Err(e) => {
            log(&format!("[charts] 缓存解析失败，忽略: {e}"));
            None
        }
    }
}

fn write_cache(dir: &Path, resp: &ChartResponse) {
    let path = cache_path(dir);
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let tmp = path.with_extension("json.tmp");
    let body = match serde_json::to_string(resp) {
        Ok(v) => v,
        Err(e) => {
            log(&format!("[charts] 缓存序列化失败: {e}"));
            return;
        }
    };
    match fs::write(&tmp, body).and_then(|_| fs::rename(&tmp, &path)) {
        Ok(_) => {}
        Err(e) => {
            log(&format!("[charts] 缓存写入失败: {e}"));
            let _ = fs::remove_file(&tmp);
        }
    }
}

fn fetch_all() -> ChartResponse {
    const SOURCES: [(&str, &str); 3] = [
        ("netease", "网易云音乐"),
        ("kugou", "酷狗音乐"),
        ("qqmusic", "QQ 音乐"),
    ];

    let client = match http::client() {
        Ok(c) => c,
        Err(e) => {
            return ChartResponse {
                platforms: SOURCES
                    .iter()
                    .map(|(id, name)| ChartPlatform {
                        source_id: (*id).to_string(),
                        source_name: (*name).to_string(),
                        chart_name: String::new(),
                        state: ChartState::Error,
                        message: e.message(),
                        songs: Vec::new(),
                        elapsed_ms: 0,
                    })
                    .collect(),
                fetched_at_ms: now_ms(),
                stale: true,
            }
        }
    };

    let started = Instant::now();
    let (tx, rx) = mpsc::channel::<Outcome>();
    let fallback_tx = tx.clone();

    for (id, name) in SOURCES {
        let tx = tx.clone();
        let client = client.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("aurora-chart-{id}"))
            .spawn(move || {
                let t0 = Instant::now();
                let result = match id {
                    "netease" => fetch_netease(&client),
                    "kugou" => fetch_kugou(&client),
                    "qqmusic" => fetch_qq(&client),
                    _ => Err("未知榜单平台".into()),
                };
                if let Err(e) = &result {
                    log(&format!("[charts] {id} 热歌榜失败: {e}"));
                }
                let _ = tx.send(Outcome {
                    source_id: id,
                    source_name: name,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    result,
                });
            });
        if let Err(e) = spawned {
            let _ = fallback_tx.send(Outcome {
                source_id: id,
                source_name: name,
                elapsed_ms: 0,
                result: Err(format!("无法创建抓取线程: {e}")),
            });
        }
    }
    drop(tx);

    let mut platforms: Vec<ChartPlatform> = Vec::with_capacity(SOURCES.len());
    let mut done = 0usize;
    while done < SOURCES.len() {
        let left = TOTAL_TIMEOUT.saturating_sub(started.elapsed());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(left.min(SOURCE_TIMEOUT)) {
            Ok(o) => {
                done += 1;
                match o.result {
                    Ok((chart_name, songs)) => {
                        let count = songs.len();
                        platforms.push(ChartPlatform {
                            source_id: o.source_id.to_string(),
                            source_name: o.source_name.to_string(),
                            chart_name,
                            state: if count == 0 {
                                ChartState::Error
                            } else {
                                ChartState::Ok
                            },
                            message: if count == 0 {
                                "榜单没有返回歌曲".into()
                            } else {
                                format!("{count} 首")
                            },
                            songs,
                            elapsed_ms: o.elapsed_ms,
                        });
                    }
                    Err(msg) => platforms.push(ChartPlatform {
                        source_id: o.source_id.to_string(),
                        source_name: o.source_name.to_string(),
                        chart_name: String::new(),
                        state: ChartState::Error,
                        message: msg,
                        songs: Vec::new(),
                        elapsed_ms: o.elapsed_ms,
                    }),
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    for (id, name) in SOURCES {
        if platforms.iter().any(|p| p.source_id == id) {
            continue;
        }
        platforms.push(ChartPlatform {
            source_id: id.to_string(),
            source_name: name.to_string(),
            chart_name: String::new(),
            state: ChartState::Timeout,
            message: format!("超过 {} 秒未响应", SOURCE_TIMEOUT.as_secs()),
            songs: Vec::new(),
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    }

    // 固定顺序，与前端标签一致。
    platforms.sort_by_key(|p| {
        SOURCES
            .iter()
            .position(|(id, _)| *id == p.source_id)
            .unwrap_or(SOURCES.len())
    });

    ChartResponse {
        platforms,
        fetched_at_ms: now_ms(),
        stale: false,
    }
}

fn fetch_netease(client: &reqwest::blocking::Client) -> Result<(String, Vec<ChartSong>), String> {
    let (url, referer) = rules::with_rules(|r| {
        (
            rules::fill(
                &rules::endpoint(r, "netease", "hotChart"),
                &[("id", NETEASE_HOT_CHART_ID)],
            ),
            rules::string_field(r, "netease", "referer"),
        )
    });
    let v = http::fetch_json(client, &url, &referer).map_err(|e| e.message())?;
    parse_netease(&v)
}

fn parse_netease(v: &Value) -> Result<(String, Vec<ChartSong>), String> {
    if v.get("code").and_then(|x| x.as_i64()).unwrap_or(-1) != 200 {
        return Err("网易云榜单接口返回异常".into());
    }
    let result = v.get("result").ok_or_else(|| "榜单返回结构异常".to_string())?;
    let tracks = result
        .get("tracks")
        .and_then(|x| x.as_array())
        .ok_or_else(|| "榜单没有 tracks 字段".to_string())?;
    let chart_name = result
        .get("name")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("热歌榜")
        .to_string();

    let mut songs = Vec::new();
    for (i, t) in tracks.iter().enumerate().take(LIMIT) {
        let title = t
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if title.is_empty() {
            continue;
        }
        let artist = t
            .get("artists")
            .and_then(|x| x.get(0))
            .and_then(|x| x.get("name"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        songs.push(ChartSong {
            rank: (i + 1) as u32,
            query: title.clone(),
            title,
            artist,
        });
    }
    Ok((chart_name, songs))
}

fn fetch_kugou(client: &reqwest::blocking::Client) -> Result<(String, Vec<ChartSong>), String> {
    let (url, referer) = rules::with_rules(|r| {
        (
            rules::endpoint(r, "kugou", "hotChart"),
            rules::string_field(r, "kugou", "referer"),
        )
    });
    let text = http::fetch_text(client, &url, &referer).map_err(|e| e.message())?;
    parse_kugou(&text)
}

fn parse_kugou(text: &str) -> Result<(String, Vec<ChartSong>), String> {
    const MARKER: &str = "global.features = ";
    let start = text
        .find(MARKER)
        .map(|i| i + MARKER.len())
        .ok_or_else(|| "酷狗榜单页面结构异常（没有 features）".to_string())?;
    let rest = &text[start..];
    let end = rest
        .find("];")
        .ok_or_else(|| "酷狗榜单 features 未闭合".to_string())?;
    let arr: Vec<Value> = serde_json::from_str(&rest[..=end])
        .map_err(|e| format!("酷狗榜单 JSON 解析失败: {e}"))?;

    let mut songs = Vec::new();
    for (i, item) in arr.iter().enumerate().take(LIMIT) {
        let full = item
            .get("FileName")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim();
        // FileName 形如「金志文 - 小熊 (依然依然)」，括号里是版本后缀。
        let raw_title = full.split_once(" - ").map(|(_, b)| b).unwrap_or(full);
        let title = if raw_title.ends_with(')') {
            raw_title
                .rsplit_once(" (")
                .map(|(a, _)| a)
                .unwrap_or(raw_title)
        } else {
            raw_title
        }
        .trim()
        .to_string();
        if title.is_empty() {
            continue;
        }
        let artist = item
            .get("author_name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        songs.push(ChartSong {
            rank: (i + 1) as u32,
            query: title.clone(),
            title,
            artist,
        });
    }
    Ok(("TOP500 热歌榜".to_string(), songs))
}

fn fetch_qq(client: &reqwest::blocking::Client) -> Result<(String, Vec<ChartSong>), String> {
    let (endpoint, referer) = rules::with_rules(|r| {
        (
            rules::endpoint(r, "qqmusic", "hotChart"),
            rules::string_field(r, "qqmusic", "referer"),
        )
    });
    let payload = serde_json::json!({
        "comm": {
            "cv": 4747474,
            "ct": 24,
            "format": "json",
            "inCharset": "utf-8",
            "outCharset": "utf-8",
            "notice": 0,
            "platform": "yqq.json",
            "needNewCode": 1,
            "uin": 0,
            "guid": 0
        },
        "req_1": {
            "module": "musicToplist.ToplistInfoServer",
            "method": "GetDetail",
            "param": {
                "topId": QQ_HOT_TOP_ID,
                "offset": 0,
                "num": LIMIT
            }
        }
    });
    let url = rules::fill(&endpoint, &[("data", &http::urlencode(&payload.to_string()))]);
    let v = http::fetch_json(client, &url, &referer).map_err(|e| e.message())?;
    parse_qq(&v)
}

fn parse_qq(v: &Value) -> Result<(String, Vec<ChartSong>), String> {
    let req = v
        .get("req_1")
        .ok_or_else(|| "QQ 榜单返回结构异常".to_string())?;
    if req.get("code").and_then(|x| x.as_i64()).unwrap_or(-1) != 0 {
        return Err("QQ 榜单接口返回异常".into());
    }
    let data = req.get("data").ok_or_else(|| "QQ 榜单缺 data".to_string())?;
    let list = data
        .get("songInfoList")
        .and_then(|x| x.as_array())
        .or_else(|| {
            data.get("data")
                .and_then(|x| x.get("song"))
                .and_then(|x| x.as_array())
        })
        .ok_or_else(|| "QQ 榜单没有歌曲列表".to_string())?;
    let chart_name = data
        .get("data")
        .and_then(|x| x.get("title"))
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("热歌榜")
        .to_string();

    let mut songs = Vec::new();
    for (i, s) in list.iter().enumerate().take(LIMIT) {
        let title = s
            .get("title")
            .and_then(|x| x.as_str())
            .or_else(|| s.get("name").and_then(|x| x.as_str()))
            .unwrap_or("")
            .trim()
            .to_string();
        if title.is_empty() {
            continue;
        }
        // musicu 的 songInfoList 给的是 singer[]，老结构里才是 singerName。
        let artist = s
            .get("singer")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| {
                        a.get("name")
                            .and_then(|x| x.as_str())
                            .or_else(|| a.get("title").and_then(|x| x.as_str()))
                    })
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .filter(|x| !x.is_empty())
            .or_else(|| {
                s.get("singerName")
                    .and_then(|x| x.as_str())
                    .map(|x| x.to_string())
            })
            .unwrap_or_default()
            .trim()
            .to_string();
        let rank = s
            .get("rank")
            .and_then(|x| x.as_u64())
            .unwrap_or((i + 1) as u64) as u32;
        songs.push(ChartSong {
            rank,
            query: title.clone(),
            title,
            artist,
        });
    }
    Ok((chart_name, songs))
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// 实时榜单冒烟（手动 `cargo test charts::live_tests -- --ignored --nocapture`）。
    /// 不进 CI：依赖平台接口可用性。
    #[test]
    #[ignore]
    fn live_charts_probe() {
        let client = http::client().unwrap();
        for (name, result) in [
            ("netease", fetch_netease(&client)),
            ("kugou", fetch_kugou(&client)),
            ("qqmusic", fetch_qq(&client)),
        ] {
            match result {
                Ok((chart, songs)) => {
                    println!("{name} · {chart} · {} 首", songs.len());
                    for s in songs.iter().take(3) {
                        println!("  {}. {} - {}", s.rank, s.title, s.artist);
                    }
                }
                Err(e) => println!("{name} 失败: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_netease_chart() {
        let v = serde_json::json!({
            "code": 200,
            "result": {
                "name": "热歌榜",
                "tracks": [
                    {"name": "晴天", "artists": [{"name": "周杰伦"}]},
                    {"name": "成全", "artists": [{"name": "江辰"}]}
                ]
            }
        });
        let (name, songs) = parse_netease(&v).unwrap();
        assert_eq!(name, "热歌榜");
        assert_eq!(songs.len(), 2);
        assert_eq!(songs[0].query, "晴天");
        assert_eq!(songs[1].artist, "江辰");
    }

    #[test]
    fn parses_kugou_embedded_json() {
        let page = r#"<script>var global = {}; global.features = [{"FileName":"金志文 - 小熊 (\u4f9d\u7136\u4f9d\u7136)","author_name":"金志文"},{"FileName":"周杰伦 - \u767d\u65e5\u68a6\u9192","author_name":"周杰伦"}];</script>"#;
        let (name, songs) = parse_kugou(page).unwrap();
        assert_eq!(name, "TOP500 热歌榜");
        assert_eq!(songs.len(), 2);
        assert_eq!(songs[0].title, "小熊");
        assert_eq!(songs[0].artist, "金志文");
        assert_eq!(songs[1].title, "白日梦醒");
    }

    #[test]
    fn parses_qq_chart() {
        let v = serde_json::json!({
            "req_1": {
                "code": 0,
                "data": {
                    "data": {"title": "热歌榜"},
                    "songInfoList": [
                        {"rank": 1, "title": "一眼万年", "singer": [{"name": "林俊杰"}]},
                        {"rank": 2, "title": "小熊", "singerName": "金志文"}
                    ]
                }
            }
        });
        let (name, songs) = parse_qq(&v).unwrap();
        assert_eq!(name, "热歌榜");
        assert_eq!(songs.len(), 2);
        assert_eq!(songs[0].rank, 1);
        assert_eq!(songs[0].query, "一眼万年");
    }
}
