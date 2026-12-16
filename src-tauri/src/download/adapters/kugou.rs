//! 酷狗音乐适配器。
//!
//! 酷狗的分享链接是 `m.kugou.com/share/song.html?chain=XXX`（或带 `hash=`），
//! 分享页里内嵌了歌曲 JSON（hash / songName / author_name / url / timelength）。
//!
//! 注意两个经验事实：
//! - 分享页的 `url` 字段是**有时效的 CDN 直链**，过期后 403 —— 下载中途
//!   403 要回到这里重新解析，而不是死等。
//! - 分享页会按 UA 返回不同结构，必须用移动端 UA。
//! - chain 无效时返回的是错误页（不是 404 状态码），所以「解析不到字段」
//!   要当成过期/无效处理，不能当成成功。

use crate::download::adapters::{decode_unicode, platform_key_name};
use crate::download::adapters::{MusicSourceAdapter, ResolveInput, SearchOptions};
use crate::download::http::{self, NetError, UA_MOBILE};
use crate::download::rules;
use crate::download::types::{
    AudioStream, PlatformCapability, Quality, RemoteSong, SearchResult,
};
use base64::Engine;
use regex::Regex;
use serde_json::Value;

fn referer() -> String {
    rules::with_rules(|r| rules::string_field(r, "kugou", "referer"))
}
fn referer_mobile() -> String {
    rules::with_rules(|r| rules::string_field(r, "kugou", "refererMobile"))
}
fn mobile_ua() -> String {
    let custom = rules::with_rules(|r| rules::string_field(r, "kugou", "userAgent"));
    if custom.is_empty() {
        UA_MOBILE.to_string()
    } else {
        custom
    }
}

pub struct KugouAdapter {
    /// 登录 Cookie（`token=...; userid=...`）。空 = 未登录。
    cookie: std::sync::Mutex<Option<String>>,
}

impl KugouAdapter {
    pub fn new() -> Self {
        Self {
            cookie: std::sync::Mutex::new(None),
        }
    }

    fn cookie(&self) -> Option<String> {
        self.cookie
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Default for KugouAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// 分享页里抽出来的原始字段
struct ShareInfo {
    hash: String,
    name: String,
    artist: String,
    duration_ms: u64,
    audio_url: String,
    album_id: String,
}

/// `playInfo` 接口返回的曲目信息（按 hash 查询时用）
struct SongInfo {
    hash: String,
    name: String,
    artist: String,
    album: String,
    album_id: String,
    duration_secs: u32,
    cover_url: String,
    bitrate: u32,
    ext: String,
    audio_url: String,
    err_text: String,
}

impl SongInfo {
    fn quality(&self) -> Quality {
        if self.audio_url.is_empty() {
            return Quality::Low;
        }
        if self.ext.eq_ignore_ascii_case("flac") || self.bitrate > 500 {
            Quality::Lossless
        } else if self.bitrate >= 300 {
            Quality::High
        } else if self.bitrate >= 96 {
            Quality::Standard
        } else {
            Quality::Low
        }
    }
}

impl KugouAdapter {
    fn grab(html: &str, pat: &str) -> Option<String> {
        Regex::new(pat)
            .ok()
            .and_then(|re| re.captures(html))
            .and_then(|c| c.get(1).map(|m| decode_unicode(m.as_str())))
    }

    fn share_page(&self, cl: &reqwest::blocking::Client, chain: &str) -> Result<ShareInfo, NetError> {
        let html = {
            let page_url = rules::with_rules(|r| {
                rules::fill(&rules::endpoint(r, "kugou", "share"), &[("chain", chain)])
            });
            let resp = cl
                .get(page_url)
                .header("User-Agent", mobile_ua())
                .header("Referer", referer())
                .send()
                .map_err(|e| NetError::Transient(format!("访问酷狗分享页失败: {e}")))?;
            resp.text()
                .map_err(|e| NetError::Transient(format!("读取分享页失败: {e}")))?
        };

        let hash = Self::grab(&html, r#""hash"\s*:\s*"([A-Za-z0-9]+)""#)
            .ok_or_else(|| NetError::Expired("酷狗分享链接已失效或该曲目不可分享".into()))?;
        let name = Self::grab(&html, r#""songName"\s*:\s*"([^"]*)""#).unwrap_or_default();
        let artist = Self::grab(&html, r#""author_name"\s*:\s*"([^"]*)""#)
            .or_else(|| Self::grab(&html, r#""singerName"\s*:\s*"([^"]*)""#))
            .unwrap_or_default();
        let duration_ms = Self::grab(&html, r#""timelength"\s*:\s*(\d+)"#)
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let audio_url = Self::grab(&html, r#""url"\s*:\s*"([^"]+)""#)
            .filter(|u| u.starts_with("http"))
            .unwrap_or_default();
        let album_id = Self::grab(&html, r#""album_id"\s*:\s*"?(\d+)"?"#).unwrap_or_default();

        Ok(ShareInfo {
            hash,
            name,
            artist,
            duration_ms,
            audio_url,
            album_id,
        })
    }

    /// 分享页给的直链通常是 320k mp3 或 flac，按 URL/文件名里的线索判档
    fn quality_of(url: &str) -> Quality {
        let u = url.to_ascii_lowercase();
        if u.contains(".flac") || u.contains("lossless") {
            Quality::Lossless
        } else if u.contains("_320") || u.contains("320k") || u.contains("hires") {
            Quality::High
        } else if u.contains("_128") || u.contains("128k") {
            Quality::Standard
        } else {
            // 默认按高品质处理：酷狗分享页多数是 320k
            Quality::High
        }
    }

    /// 从**实测直链**反推可下档位（唯一可信来源）。
    ///
    /// 🔴 绝不再用搜索接口的 `Bitrate`/`SQFileHash`/`Privilege` + "登没登录" 去猜。
    /// 那些字段只说明"这首歌存在哪些音质版本"，不说明"这个账号能拿到哪个"。
    /// 实测过一次的真实教训：登录了但账号没 VIP，`SQBitrate=926` 照样显示"无损"，
    /// 点下载却拿到空 url + `error=需要付费`。
    ///
    /// 判据只有一条：`playInfo` 返回的 `url` 非空 = 真能下，按 `bitRate` 如实标档；
    /// `url` 空 = 拿不到（付费/下架/无版权），返回空列表 → 前端显示"不可下载"。
    /// 登录状态天然包含在内：Cookie 有效时 playInfo 就会返回 VIP 直链。
    fn qualities_from_probe(audio_url: &str, bitrate: u32) -> Vec<Quality> {
        if audio_url.trim().is_empty() {
            return Vec::new();
        }
        // bitRate 单位 kbps（酷狗实测：128 / 320 / 926 / 1642）
        vec![rules::with_rules(|r| {
            rules::quality_from_bitrate(r, "kugou", bitrate, false)
        })]
    }

    /// 按 **FileHash** 取曲目 + 播放地址。
    ///
    /// 搜索结果给的 `track_id` 是 filehash，不是分享页的 chain —— 走
    /// `share/song.html?chain=` 完全拿不到，所以必须有这条独立通路。
    ///
    /// 实测（2026-12）：`playInfo` 接口
    /// - 有版权：返回 `url / bitRate / extName / fileSize`
    /// - 需要付费：`url` 为空 + `error = "需要付费"`
    fn by_hash(&self, cl: &reqwest::blocking::Client, hash: &str) -> Result<SongInfo, NetError> {
        let url = rules::with_rules(|r| {
            rules::fill(&rules::endpoint(r, "kugou", "stream"), &[("hash", hash)])
        });
        let mut req = cl
            .get(&url)
            .header("User-Agent", mobile_ua())
            .header("Referer", referer_mobile());
        // 登录后 playInfo 才会返回 VIP 曲目的直链
        if let Some(c) = self.cookie() {
            req = req.header("Cookie", c);
        }
        let v = req
            .send()
            .map_err(|e| NetError::Transient(format!("查询酷狗曲目失败: {e}")))?
            .json::<Value>()
            .map_err(|e| NetError::Transient(format!("解析酷狗曲目失败: {e}")))?;

        let audio_url = v.get("url").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let err_text = v.get("error").and_then(|x| x.as_str()).unwrap_or("").to_string();
        Ok(SongInfo {
            hash: v
                .get("hash")
                .and_then(|x| x.as_str())
                .unwrap_or(hash)
                .to_string(),
            name: decode_unicode(v.get("songName").and_then(|x| x.as_str()).unwrap_or("")),
            artist: decode_unicode(
                v.get("choricSinger")
                    .or_else(|| v.get("author_name"))
                    .and_then(|x| x.as_str())
                    .unwrap_or(""),
            ),
            album: decode_unicode(v.get("album_name").and_then(|x| x.as_str()).unwrap_or("")),
            album_id: v
                .get("albumid")
                .and_then(|x| x.as_u64())
                .map(|n| n.to_string())
                .or_else(|| v.get("albumid").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .unwrap_or_default(),
            duration_secs: v.get("timeLength").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
            cover_url: v
                .get("imgUrl")
                .and_then(|x| x.as_str())
                .map(|s| s.replace("{size}", "480"))
                .unwrap_or_default(),
            bitrate: v.get("bitRate").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
            ext: v.get("extName").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            audio_url,
            err_text,
        })
    }

    /// 歌词：search → download（base64）
    fn lyric(&self, cl: &reqwest::blocking::Client, hash: &str) -> String {
        let search_url = rules::with_rules(|r| {
            rules::fill(&rules::endpoint(r, "kugou", "lyricSearch"), &[("hash", hash)])
        });
        let cand = http::fetch_json(cl, &search_url, &referer())
        .ok()
        .and_then(|v| v.get("candidates").and_then(|c| c.get(0)).cloned());
        let Some(cand) = cand else {
            return String::new();
        };
        let lid = cand.get("id").and_then(|x| x.as_str()).unwrap_or("");
        let key = cand.get("accesskey").and_then(|x| x.as_str()).unwrap_or("");
        if lid.is_empty() || key.is_empty() {
            return String::new();
        }
        let fetch_url = rules::with_rules(|r| {
            rules::fill(
                &rules::endpoint(r, "kugou", "lyricFetch"),
                &[("lid", lid), ("key", key)],
            )
        });
        let Ok(v) = http::fetch_json(cl, &fetch_url, &referer()) else {
            return String::new();
        };
        let Some(b64) = v.get("content").and_then(|x| x.as_str()) else {
            return String::new();
        };
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map(|b| String::from_utf8_lossy(&b).to_string())
            .unwrap_or_default()
    }
}

impl MusicSourceAdapter for KugouAdapter {
    fn key(&self) -> &'static str {
        "kugou"
    }

    fn set_credential(&self, cred: Option<&crate::download::credential::PlatformCredential>) {
        let cookie = cred.and_then(|c| c.cookie_header());
        if cookie.is_some() {
            crate::logger::log("[kugou] 已注入登录凭据");
        }
        *self.cookie.lock().unwrap_or_else(|e| e.into_inner()) = cookie;
    }

    fn capability(&self) -> PlatformCapability {
        PlatformCapability {
            key: self.key().into(),
            name: platform_key_name(self.key()),
            audio: true,
            lyrics: true,
            needs_login: false,
            note: if self.cookie().is_some() {
                "已登录 · 可下载付费曲目".into()
            } else {
                "未登录 · 付费曲目需登录".into()
            },
        }
    }

    fn matches(&self, text: &str) -> bool {
        text.contains("kugou.com") || text.contains("kglink") || text.contains("t1.kugou")
    }

    fn resolve(
        &self,
        cl: &reqwest::blocking::Client,
        input: ResolveInput<'_>,
        chain: &[Quality],
    ) -> Result<RemoteSong, NetError> {
        // 刷新：song_id 存的是 hash（或 chain），直接用
        let (chain_key, base) = match input {
            ResolveInput::Refresh { song, .. } => (song.song_id.clone(), Some(song.clone())),
            ResolveInput::Raw(_) => (String::new(), None),
        };

        let resolve_chain = |text: &str| -> Result<String, NetError> {
            let url = text.to_string();
            Regex::new(r"chain=([A-Za-z0-9]+)")
                .ok()
                .and_then(|re| re.captures(&url))
                .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
                .or_else(|| {
                    Regex::new(r"hash=([A-Za-z0-9]+)")
                        .ok()
                        .and_then(|re| re.captures(&url))
                        .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
                })
                .ok_or_else(|| NetError::Expired("无法从酷狗链接中提取 chain/hash".into()))
        };

        let chain_id = match &input {
            ResolveInput::Raw(t) => resolve_chain(t)?,
            ResolveInput::Refresh { .. } => chain_key,
        };
        let info = self.share_page(cl, &chain_id)?;

        let mut remote = base.unwrap_or(RemoteSong {
            platform: self.key().into(),
            platform_name: platform_key_name(self.key()),
            song_id: info.hash.clone(),
            name: String::new(),
            artist: String::new(),
            album: String::new(),
            duration: 0,
            streams: Vec::new(),
            lyric_text: String::new(),
            cover_url: String::new(),
            downloadable: false,
            note: String::new(),
            requested_quality: chain.first().copied(),
            available_quality: None,
            source_ref: String::new(),
        });
        remote.song_id = info.hash.clone();
        if !info.name.is_empty() {
            remote.name = info.name.clone();
        }
        if !info.artist.is_empty() {
            remote.artist = info.artist.clone();
        }
        remote.duration = info.duration_ms;
        remote.album = info.album_id.clone();
        if remote.name.is_empty() {
            remote.name = format!("酷狗歌曲_{}", &info.hash[..info.hash.len().min(8)]);
        }
        if remote.artist.is_empty() {
            remote.artist = "未知歌手".into();
        }

        if info.audio_url.is_empty() {
            remote.downloadable = false;
            remote.note = "分享页里没有音频地址，该曲目可能需要付费或已下架".into();
            remote.streams.clear();
        } else {
            let has_lossless_request = chain.first().map(|q| q.is_lossless()).unwrap_or(false);
            let q = Self::quality_of(&info.audio_url);
            if has_lossless_request && !q.is_lossless() {
                remote.note = format!("无损不可用，实际为{}", q.label());
            }
            remote.streams = vec![AudioStream {
                url: info.audio_url.clone(),
                quality: q,
                ext: if q.is_lossless() { "flac".into() } else { "mp3".into() },
                referer: referer(),
                ua: String::new(),
            }];
            remote.downloadable = true;
            remote.available_quality = Some(q);
        }

        if remote.lyric_text.is_empty() {
            remote.lyric_text = self.lyric(cl, &info.hash);
        }
        Ok(remote)
    }

    /// 搜索结果 → 曲目。
    ///
    /// 搜索结果给的是 **filehash**（32 位十六进制），不是 `chain=` 分享链接。
    /// 默认实现会把它当文本丢给 `resolve`，而 `resolve` 只认 `chain=`/`hash=`
    /// 形态 —— 于是报「无法从酷狗链接中提取 chain/hash」。
    /// 所以这里必须按 hash 走 `playInfo` 接口，**不能只传文本**。
    fn resolve_track(
        &self,
        cl: &reqwest::blocking::Client,
        track_id: &str,
        chain: &[Quality],
    ) -> Result<RemoteSong, NetError> {
        let trimmed = track_id.trim();
        // 如果调用方传的是完整分享链接，退回默认解析（两种入口都支持）
        if trimmed.contains("kugou.com") || trimmed.contains("chain=") {
            return self.resolve(cl, ResolveInput::Raw(trimmed), chain);
        }
        let hash = trimmed.to_ascii_uppercase();
        if hash.is_empty() || !hash.chars().all(|c| c.is_ascii_hexdigit()) || hash.len() < 16 {
            return Err(NetError::Expired(format!("酷狗曲目标识无效: {track_id}")));
        }

        let info = self.by_hash(cl, &hash)?;
        let mut remote = RemoteSong {
            platform: self.key().into(),
            platform_name: platform_key_name(self.key()),
            song_id: info.hash.clone(),
            name: if info.name.is_empty() {
                format!("酷狗歌曲_{}", &hash[..8])
            } else {
                info.name.clone()
            },
            artist: if info.artist.is_empty() {
                "未知歌手".into()
            } else {
                info.artist.clone()
            },
            album: info.album.clone(),
            duration: info.duration_secs as u64 * 1000,
            streams: Vec::new(),
            lyric_text: String::new(),
            cover_url: info.cover_url.clone(),
            downloadable: false,
            note: String::new(),
            requested_quality: chain.first().copied(),
            available_quality: None,
            source_ref: info.album_id.clone(),
        };

        if info.audio_url.is_empty() {
            // 付费/下架：如实说明，前端会显示「仅试听」
            remote.note = if info.err_text.is_empty() {
                "该曲目在酷狗需要付费或已下架，拿不到音频地址".into()
            } else {
                format!("酷狗：{}", info.err_text)
            };
            // 歌词仍然可以导
            remote.lyric_text = self.lyric(cl, &info.hash);
            return Ok(remote);
        }

        let q = info.quality();
        remote.streams = vec![AudioStream {
            url: info.audio_url,
            quality: q,
            ext: if q.is_lossless() { "flac".into() } else { "mp3".into() },
            referer: referer(),
            ua: String::new(),
        }];
        remote.available_quality = Some(q);
        remote.downloadable = true;
        remote.lyric_text = self.lyric(cl, &info.hash);
        Ok(remote)
    }

    fn refresh_streams(
        &self,
        cl: &reqwest::blocking::Client,
        song: &RemoteSong,
        _chain: &[Quality],
    ) -> Result<Vec<AudioStream>, NetError> {
        // song_id 可能是 chain（分享页来的）也可能是 filehash（搜索来的），
        // 两种情况都要能刷新
        if song.song_id.chars().all(|c| c.is_ascii_hexdigit()) && song.song_id.len() >= 16 {
            let info = self.by_hash(cl, &song.song_id)?;
            if info.audio_url.is_empty() {
                return Err(NetError::Expired(
                    if info.err_text.is_empty() { "酷狗该曲目暂不可下载".to_string() } else { info.err_text },
                ));
            }
            let q = info.quality();
            return Ok(vec![AudioStream {
                url: info.audio_url,
                quality: q,
                ext: if q.is_lossless() { "flac".into() } else { "mp3".into() },
                referer: referer(),
                ua: String::new(),
            }]);
        }
        let info = self.share_page(cl, &song.song_id)?;
        if info.audio_url.is_empty() {
            return Err(NetError::Expired("酷狗分享页已不可用".into()));
        }
        let q = Self::quality_of(&info.audio_url);
        Ok(vec![AudioStream {
            url: info.audio_url,
            quality: q,
            ext: if q.is_lossless() { "flac".into() } else { "mp3".into() },
            referer: referer(),
            ua: String::new(),
        }])
    }

    fn search(
        &self,
        cl: &reqwest::blocking::Client,
        query: &str,
        opts: &SearchOptions,
    ) -> Result<Vec<SearchResult>, NetError> {
        let url = rules::with_rules(|r| {
            let tpl = rules::endpoint(r, "kugou", "search");
            let tpl = tpl.replace("{limit}", &opts.limit.clamp(1, 50).to_string());
            rules::fill(&tpl, &[("query", &http::urlencode(query))])
        });
        let v = http::fetch_json(cl, &url, &referer())?;
        let lists = v
            .get("data")
            .and_then(|d| d.get("lists"))
            .and_then(|l| l.as_array())
            .cloned()
            .unwrap_or_default();

        let mut out = Vec::new();
        for s in lists.iter() {
            let Some(hash) = s.get("FileHash").and_then(|x| x.as_str()) else {
                continue;
            };
            let mut r = SearchResult::new(self.key(), &platform_key_name(self.key()), hash);
            r.title = decode_unicode(s.get("SongName").and_then(|x| x.as_str()).unwrap_or(""));
            r.artist = decode_unicode(
                s.get("SingerName").and_then(|x| x.as_str()).unwrap_or(""),
            );
            r.album = decode_unicode(s.get("AlbumName").and_then(|x| x.as_str()).unwrap_or(""));
            // 酷狗搜索接口给 Duration 是**秒**
            r.duration_secs = s.get("Duration").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
            r.cover_url = s
                .get("Image")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            r.requested_quality = opts.preferred;
            if !r.title.is_empty() {
                out.push(r);
            }
        }

        // 🔴 全量实测：对每条结果打一次 playInfo，按真实返回的 url 判能否下载。
        // 不再看 Privilege / SQBitrate / "登没登录" —— 那些只是曲目的音质声明，
        // 与账号能否拿到直链是两回事（登录但非 VIP 照样拿不到，之前整屏误报）。
        // 并发探测：12 条串行会顶到单源 5s 超时；scope 线程借用 &self / client。
        let probe_n = if opts.probe_top == 0 {
            out.len()
        } else {
            out.len().min(opts.probe_top)
        };
        // 探测用短超时客户端：默认 client 是 60s，某个 hash 挂住会让 scope
        // 一直等它（搜索线程 5s 就回收了，线程却泄漏）。2s 足够 playInfo 返回。
        let probe_client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(2))
            .connect_timeout(std::time::Duration::from_secs(2))
            .user_agent(mobile_ua())
            .build()
            .ok();
        let probed: Vec<Option<Vec<Quality>>> = {
            let mut slots: Vec<Option<Vec<Quality>>> = vec![None; out.len()];
            std::thread::scope(|scope| {
                // 每批最多 8 个并发：30 条一起打容易被酷狗判 429/限流，
                // 那反而会让本来能下的歌标成"未探测"。
                const BATCH: usize = 8;
                for batch_start in (0..probe_n).step_by(BATCH) {
                    let mut handles = Vec::with_capacity(BATCH.min(probe_n - batch_start));
                    for (j, r) in out
                        .iter()
                        .take(probe_n)
                        .skip(batch_start)
                        .take(BATCH)
                        .enumerate()
                    {
                        let _ = j;
                        let hash = r.track_id.clone();
                        let cl = probe_client.as_ref().unwrap_or(cl);
                        let adapter = self;
                        handles.push(scope.spawn(move || -> Option<Vec<Quality>> {
                            match adapter.by_hash(cl, &hash) {
                                Ok(info) => {
                                    // url 空也是**实测结论**（付费/下架），不是"没探到"
                                    Some(Self::qualities_from_probe(&info.audio_url, info.bitrate))
                                }
                                // 只有接口本身失败才是"没探到"：别把网络抖动误判成
                                // "不可下载"（那会让本来能下的歌被用户跳过）
                                Err(e) => {
                                    crate::logger::log(&format!(
                                        "[kugou] 探测 {hash} 失败: {}",
                                        e.message()
                                    ));
                                    None
                                }
                            }
                        }));
                    }
                    for (j, h) in handles.into_iter().enumerate() {
                        let i = batch_start + j;
                        // join 成功且探测成功 → Some(档位列表)；否则保持 None
                        if let Ok(Some(qs)) = h.join() {
                            slots[i] = Some(qs);
                        }
                    }
                }
            });
            slots
        };

        for (i, r) in out.iter_mut().enumerate() {
            if let Some(qs) = &probed[i] {
                // 探测成功的（含"url 空→不可下载"）都算 probed：
                // 这是实测结论，不是推断。接口彻底失败才是 None → 不标 probed。
                r.available_qualities = qs.clone();
                r.qualities_probed = true;
            }
            r.apply_chain(&opts.chain);
        }
        Ok(out)
    }
}

/// 静态工具：从链接里抽 chain/hash（不联网，便于单测）
#[allow(dead_code)]
pub fn chain_of(text: &str) -> Option<String> {
    Regex::new(r"chain=([A-Za-z0-9]+)")
        .ok()
        .and_then(|re| re.captures(text))
        .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
        .or_else(|| {
            Regex::new(r"hash=([A-Za-z0-9]+)")
                .ok()
                .and_then(|re| re.captures(text))
                .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
        })
}

#[allow(dead_code)]
fn _unused(v: &Value) -> &Value {
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：只认实测直链，不看 Privilege/hash/登录状态。
    ///
    /// 旧 bug：搜索接口说 `SQBitrate=926` + 已登录 → 标"无损"，
    /// 但账号没 VIP，playInfo 返回空 url → 点下载报"需要付费"。
    /// 现在唯一判据是 url 是否非空。
    #[test]
    fn availability_comes_only_from_probe() {
        // url 空 = 拿不到（付费/下架），不管码率字段写得多漂亮
        assert!(KugouAdapter::qualities_from_probe("", 926).is_empty());
        assert!(KugouAdapter::qualities_from_probe("   ", 320).is_empty());

        // url 非空 = 真能下，按实测码率如实标档
        let url = "https://cdn.kugou.com/audio.mp3";
        assert_eq!(KugouAdapter::qualities_from_probe(url, 1642), vec![Quality::Lossless]);
        assert_eq!(KugouAdapter::qualities_from_probe(url, 926), vec![Quality::Lossless]);
        assert_eq!(KugouAdapter::qualities_from_probe(url, 320), vec![Quality::High]);
        assert_eq!(KugouAdapter::qualities_from_probe(url, 128), vec![Quality::Standard]);
        assert_eq!(KugouAdapter::qualities_from_probe(url, 0), vec![Quality::Standard]);
    }

    #[test]
    fn extracts_chain() {
        assert_eq!(
            chain_of("https://m.kugou.com/share/song.html?chain=YE1z9nX8").as_deref(),
            Some("YE1z9nX8")
        );
        assert_eq!(
            chain_of("https://www.kugou.com/song/#hash=ABC123").as_deref(),
            Some("ABC123")
        );
    }

    /// 回归：搜索结果的 track_id 是 32 位 filehash，
    /// 必须被识别成「按 hash 查询」，而不是被当成分享链接去抠 chain=
    #[test]
    fn detects_hash_vs_chain() {
        let is_hash = |t: &str| t.chars().all(|c| c.is_ascii_hexdigit()) && t.len() >= 16;
        assert!(is_hash("B3A52A7A958BF0AED0EBFBA2E9A818B7"));
        assert!(is_hash("0a69169202de95aaf24a9944ccf0730d"));
        // 分享链接不是 hash
        assert!(!is_hash("https://m.kugou.com/share/song.html?chain=YE1z9nX8"));
        assert!(!is_hash("YE1z9nX8"));
    }

    #[test]
    fn quality_guess() {
        assert_eq!(
            KugouAdapter::quality_of("http://x/y/abc_320.mp3"),
            Quality::High
        );
        assert_eq!(
            KugouAdapter::quality_of("http://x/y/abc.flac"),
            Quality::Lossless
        );
        assert_eq!(
            KugouAdapter::quality_of("http://x/y/abc_128.mp3"),
            Quality::Standard
        );
    }
}
