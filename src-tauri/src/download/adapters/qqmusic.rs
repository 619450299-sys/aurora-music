//! QQ 音乐适配器。
//!
//! QQ 音乐的音频直链要求登录态（vkey + Cookie），公开接口只给元数据与歌词。
//! 所以这里的策略是**诚实地降级**：
//! - 有 Cookie（用户在设置里填了）→ 走 `fcg_get_vkey` 拿直链
//! - 没有 → `downloadable=false`，但元数据 + 歌词照样能导入
//!
//! 这不是"没做完"，是平台的硬限制；把能力如实声明给前端，UI 才能
//! 正确显示「仅歌词（需要登录）」。

use crate::download::adapters::{decode_unicode, platform_key_name};
use crate::download::rules;
use crate::download::adapters::{MusicSourceAdapter, ResolveInput, SearchOptions};
use crate::download::http::{self, NetError};
use crate::download::types::{
    AudioStream, PlatformCapability, Quality, RemoteSong, SearchResult,
};
use base64::Engine;
use regex::Regex;

fn referer() -> String {
    rules::with_rules(|r| rules::string_field(r, "qqmusic", "referer"))
}

pub struct QqMusicAdapter {
    /// 登录 Cookie（uin + qm_keyst）。空 = 未登录，此时只能拿歌词。
    cookie: std::sync::Mutex<String>,
}

impl Default for QqMusicAdapter {
    fn default() -> Self {
        Self {
            cookie: std::sync::Mutex::new(String::new()),
        }
    }
}

impl QqMusicAdapter {
    fn cookie(&self) -> String {
        self.cookie
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn songmid_of(text: &str) -> Option<String> {
        // 裸 songmid（搜索结果直接给的就是这个，形如 0027oMO61wWi55）
        let bare = text.trim();
        if !bare.is_empty()
            && bare.len() >= 10
            && bare.chars().all(|c| c.is_ascii_alphanumeric())
            && !bare.contains("http")
        {
            return Some(bare.to_string());
        }
        Regex::new(r"songDetail/([A-Za-z0-9]+)")
            .ok()
            .and_then(|re| re.captures(text))
            .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
            .or_else(|| {
                // 部分分享链接直接 ?songmid=
                Regex::new(r"[?&]songmid=([A-Za-z0-9]+)")
                    .ok()
                    .and_then(|re| re.captures(text))
                    .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
            })
    }

    fn detail(&self, cl: &reqwest::blocking::Client, mid: &str) -> Option<serde_json::Value> {
        let url = rules::with_rules(|r| {
            rules::fill(&rules::endpoint(r, "qqmusic", "detail"), &[("mid", mid)])
        });
        let v = http::fetch_json(cl, &url, &referer()).ok()?;
        let d = v.get("data")?;
        if d.is_array() {
            d.get(0).cloned()
        } else {
            Some(d.clone())
        }
    }

    fn lyric(&self, cl: &reqwest::blocking::Client, mid: &str) -> String {
        let url = rules::with_rules(|r| {
            rules::fill(&rules::endpoint(r, "qqmusic", "lyric"), &[("mid", mid)])
        });
        let Ok(v) = http::fetch_json(cl, &url, &format!("https://y.qq.com/n/ryqq/songDetail/{mid}")) else {
            return String::new();
        };
        v.get("lyric")
            .and_then(|x| x.as_str())
            .and_then(|b64| base64::engine::general_purpose::STANDARD.decode(b64).ok())
            .map(|b| decode_unicode(&String::from_utf8_lossy(&b)))
            .unwrap_or_default()
    }

    /// 需要 Cookie 才能拿到 vkey
    fn vkey_stream(&self, cl: &reqwest::blocking::Client, mid: &str) -> Option<AudioStream> {
        let cookie = self.cookie();
        if cookie.is_empty() {
            return None;
        }
        let (guid, platform, vkey_url) = rules::with_rules(|r| {
            let c = r.get("platforms").and_then(|p| p.get("qqmusic")).and_then(|v| v.get("constants"));
            let get = |k: &str, default: &str| {
                c.and_then(|m| m.get(k)).and_then(|v| v.as_str()).unwrap_or(default).to_string()
            };
            (get("guid", "0"), get("platform", "20"), rules::endpoint(r, "qqmusic", "vkey"))
        });
        let body = serde_json::json!({
            "req": { "module": "CDN.SrfCdnDispatch.CDNCenterSrv", "method": "GetCdnDispatch",
                     "param": { "guid": &guid, "calltype": "0", "userip": "0" } },
            "req_0": { "module": "vkey.GetVkeyServer", "method": "CgiGetVkey",
                "param": { "guid": &guid, "songmid": [mid], "songtype": [0], "uin": "0", "loginflag": 1, "platform": &platform } },
            "comm": { "uin": "0", "format": "json", "ct": 24, "cv": 0 }
        });
        let resp = cl
            .post(vkey_url)
            .header("Referer", referer())
            .header("Cookie", &cookie)
            .json(&body)
            .send()
            .ok()?;
        let v: serde_json::Value = resp.json().ok()?;
        let data = v.get("req_0")?.get("data")?;
        let purl = data.get("midurlinfo")?.get(0)?.get("purl")?.as_str()?;
        if purl.is_empty() {
            return None;
        }
        // sip 缺失时的兜底前缀。走规则配置，域名换了改 JSON 即可。
        let sip_fallback = rules::with_rules(|r| rules::template(r, "qqmusic", "streamBaseFallback"));
        let sip = data
            .get("sip")
            .and_then(|s| s.get(0))
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(sip_fallback);
        Some(AudioStream {
            url: format!("{sip}{purl}"),
            quality: Quality::High,
            ext: "m4a".into(),
            referer: referer(),
            ua: String::new(),
        })
    }
}

impl MusicSourceAdapter for QqMusicAdapter {
    fn key(&self) -> &'static str {
        "qqmusic"
    }

    fn set_credential(&self, cred: Option<&crate::download::credential::PlatformCredential>) {
        let cookie = cred.and_then(|c| c.cookie_header()).unwrap_or_default();
        if !cookie.is_empty() {
            crate::logger::log("[qqmusic] 已注入登录凭据");
        }
        *self.cookie.lock().unwrap_or_else(|e| e.into_inner()) = cookie;
    }

    fn capability(&self) -> PlatformCapability {
        PlatformCapability {
            key: self.key().into(),
            name: platform_key_name(self.key()),
            audio: !self.cookie().is_empty(),
            lyrics: true,
            needs_login: true,
            note: if self.cookie().is_empty() {
                "仅歌词（音频需登录）".into()
            } else {
                "已登录 · 音频可用".into()
            },
        }
    }

    fn matches(&self, text: &str) -> bool {
        text.contains("qq.com") || text.contains("y.qq.com")
    }

    fn resolve(
        &self,
        cl: &reqwest::blocking::Client,
        input: ResolveInput<'_>,
        chain: &[Quality],
    ) -> Result<RemoteSong, NetError> {
        let mid = match &input {
            ResolveInput::Refresh { song, .. } => song.song_id.clone(),
            ResolveInput::Raw(t) => {
                if t.contains("fcgi-bin/u") || t.contains("__=") {
                    let final_url = http::follow(cl, t, &referer());
                    Self::songmid_of(&final_url)
                        .ok_or_else(|| NetError::Expired("QQ 音乐短链解析失败，请改用歌曲详情页".into()))?
                } else {
                    Self::songmid_of(t)
                        .ok_or_else(|| NetError::Expired("无法从 QQ 音乐链接中提取 songmid".into()))?
                }
            }
        };

        let mut remote = match input {
            ResolveInput::Refresh { song, .. } => song.clone(),
            _ => RemoteSong {
                platform: self.key().into(),
                platform_name: platform_key_name(self.key()),
                song_id: mid.clone(),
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
            },
        };

        if let Some(d) = self.detail(cl, &mid) {
            if remote.name.is_empty() {
                remote.name = d
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
            }
            if remote.artist.is_empty() {
                remote.artist = d
                    .get("singer")
                    .and_then(|s| s.get(0))
                    .and_then(|s| s.get("name"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
            }
            if remote.album.is_empty() {
                remote.album = d
                    .get("album")
                    .and_then(|a| a.get("name"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
            }
            if remote.duration == 0 {
                remote.duration = d.get("interval").and_then(|x| x.as_u64()).unwrap_or(0) * 1000;
            }
        }
        if remote.name.is_empty() {
            remote.name = format!("QQ歌曲_{mid}");
        }

        if let Some(stream) = self.vkey_stream(cl, &mid) {
            remote.available_quality = Some(stream.quality);
            remote.streams = vec![stream];
            remote.downloadable = true;
            remote.note.clear();
        } else {
            remote.downloadable = false;
            remote.streams.clear();
            remote.available_quality = None;
            remote.note = "QQ 音乐音频需要登录 Cookie，当前仅能导入元数据与歌词".into();
        }

        if remote.lyric_text.is_empty() {
            remote.lyric_text = self.lyric(cl, &mid);
        }
        Ok(remote)
    }

    fn search(
        &self,
        cl: &reqwest::blocking::Client,
        query: &str,
        opts: &SearchOptions,
    ) -> Result<Vec<SearchResult>, NetError> {
        // 两步走（接口限制，不是我拆着玩）：
        // 1. smartbox 搜索：只返回 mid / 歌名 / 歌手，**没有专辑与时长**
        // 2. fcg_play_single_song 支持 `songmid=a,b,c` 批量补详情，一次 HTTP 拿全
        //
        // 直接打 `client_search_cp` 想一步到位 —— 实测返回 500（缺鉴权参数）。
        let url = rules::with_rules(|r| {
            let tpl = rules::endpoint(r, "qqmusic", "search");
            rules::fill(&tpl, &[("query", &http::urlencode(query))])
        });
        let v = http::fetch_json(cl, &url, &referer())?;
        let hits = v
            .get("data")
            .and_then(|d| d.get("song"))
            .and_then(|s| s.get("itemlist"))
            .and_then(|l| l.as_array())
            .cloned()
            .unwrap_or_default();
        if hits.is_empty() {
            return Ok(Vec::new());
        }

        let mids: Vec<String> = hits
            .iter()
            .filter_map(|h| h.get("mid").and_then(|x| x.as_str()).map(|s| s.to_string()))
            .take(opts.limit.clamp(1, 50))
            .collect();
        if mids.is_empty() {
            return Ok(Vec::new());
        }

        // 批量详情
        let detail_url = rules::with_rules(|r| {
            rules::fill(
                &rules::endpoint(r, "qqmusic", "detail"),
                &[("mid", &mids.join(","))],
            )
        });
        let detail = http::fetch_json(cl, &detail_url, &referer()).ok();
        let empty = Vec::new();
        let arr = detail
            .as_ref()
            .and_then(|d| d.get("data"))
            .and_then(|d| d.as_array())
            .unwrap_or(&empty);

        let mut out = Vec::new();
        for (i, mid) in mids.iter().enumerate() {
            let d = arr.iter().find(|x| {
                x.get("mid").and_then(|v| v.as_str()) == Some(mid.as_str())
            });
            // 详情没返回时退回 smartbox 的基础字段
            let fallback = hits.get(i);
            let mut r = SearchResult::new(self.key(), &platform_key_name(self.key()), mid);
            if let Some(d) = d {
                r.title = d.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                r.artist = d
                    .get("singer")
                    .and_then(|s| s.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|s| s.get("name").and_then(|x| x.as_str()))
                            .collect::<Vec<_>>()
                            .join(" / ")
                    })
                    .unwrap_or_default();
                r.album = d
                    .get("album")
                    .and_then(|a| a.get("name"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                // QQ 的 interval 是**秒**
                r.duration_secs = d.get("interval").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                // 封面 URL 由规则模板拼装 —— CDN 换域名时改 JSON 即可
                r.cover_url = d
                    .get("album")
                    .and_then(|a| a.get("mid"))
                    .and_then(|m| m.as_str())
                    .map(|amid| {
                        let tpl = rules::with_rules(|r| {
                            rules::template(r, "qqmusic", "coverByAlbumMid")
                        });
                        rules::fill(&tpl, &[("amid", amid)])
                    })
                    .unwrap_or_default();
            } else if let Some(h) = fallback {
                r.title = h.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                r.artist = h.get("singer").and_then(|x| x.as_str()).unwrap_or("").to_string();
            }
            if r.title.is_empty() {
                continue;
            }
            r.requested_quality = opts.preferred;

            // 音质：全部实测，不靠登录状态猜。
            // 没 Cookie 时 vkey 接口必然返回空（请求本身就没意义），如实标不可下载；
            // 有 Cookie 逐条实测：purl 非空 = 真能下，空 = 付费/下架。
            // probe_top=0（全量）时探全部，否则只探前 N 条。
            let do_probe = opts.probe_top == 0 || i < opts.probe_top;
            if do_probe {
                r.available_qualities = match self.vkey_stream(cl, mid) {
                    Some(st) => vec![st.quality],
                    None => Vec::new(), // 实测拿不到 = 不可下载，标 probed
                };
                // 探测过的（含"实测拿不到"）都算 probed —— 这是实测结论不是推断
                r.qualities_probed = true;
            }
            r.apply_chain(&opts.chain);
            out.push(r);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn songmid_forms() {
        assert_eq!(
            QqMusicAdapter::songmid_of("https://y.qq.com/n/ryqq/songDetail/003OUlho2R8sUx")
                .as_deref(),
            Some("003OUlho2R8sUx")
        );
        assert_eq!(
            QqMusicAdapter::songmid_of("https://y.qq.com/x?songmid=ABCdef").as_deref(),
            Some("ABCdef")
        );
    }

    #[test]
    fn capability_follows_cookie() {
        let bare = QqMusicAdapter::default();
        assert!(!bare.capability().audio);
        let logged = QqMusicAdapter::default();
        *logged.cookie.lock().unwrap() = "uin=1; qm_keyst=x".into();
        assert!(logged.capability().audio);
    }
}

#[cfg(test)]
mod track_id_tests {
    use super::*;

    #[test]
    fn accepts_bare_mid_from_search() {
        // 搜索结果里的 trackId 是裸 mid
        assert_eq!(
            QqMusicAdapter::songmid_of("0027oMO61wWi55").as_deref(),
            Some("0027oMO61wWi55")
        );
        // 链接形态照旧
        assert_eq!(
            QqMusicAdapter::songmid_of("https://y.qq.com/n/ryqq/songDetail/003OUlho2R8sUx")
                .as_deref(),
            Some("003OUlho2R8sUx")
        );
    }
}
