//! 酷我音乐适配器（2026-12-16 新增）。
//!
//! ## 定位：**只开放搜索入口**，取链交给自定义音源脚本
//!
//! 用户诉求：「内置的网易/酷狗/QQ/咪咕/酷我，搜索 adapter 全放开——有些音源支持那些
//! 平台，我们的搜索 adapter 不能阻挡入口」。所以这里只实现 `search()`：
//! 让搜索结果列表里能出现酷我的歌，选中后由 `sources::try_resolve` 走脚本的 `kw` 源
//! 拿地址（脚本未声明 kw / 未启用音源时 `resolve` 会返回明确的错误，提示需要音源）。
//!
//! 搜索接口：`search.kuwo.cn/r.s`（返回的是**单引号 JSON**，不是标准 JSON，需要先归一化）。

use crate::download::adapters::{decode_unicode, platform_key_name};
use crate::download::adapters::{MusicSourceAdapter, ResolveInput, SearchOptions};
use crate::download::http::{self, NetError};
use crate::download::types::{
    AudioStream, PlatformCapability, Quality, RemoteSong, SearchResult,
};
use serde_json::Value;

const REFERER: &str = "https://www.kuwo.cn/";

fn search_url(query: &str, limit: usize) -> String {
    format!(
        "https://search.kuwo.cn/r.s?all={}&ft=music&itemset=web_2013&client=kt&pn=0&rn={}&rformat=json&encoding=utf8",
        http::urlencode(query),
        limit.clamp(1, 50)
    )
}

/// 酷我的响应是单引号包着键值的「伪 JSON」：把单引号换成双引号即可解析（值里没有转义单引号）。
fn parse_pseudo_json(text: &str) -> Result<Value, NetError> {
    let trimmed = text.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            return Ok(v);
        }
    }
    let normalized = trimmed.replace('\'', "\"");
    serde_json::from_str::<Value>(&normalized)
        .map_err(|e| NetError::Transient(format!("酷我搜索返回格式异常: {e}")))
}

fn html_unescape(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
}

#[derive(Default)]
pub struct KuwoAdapter;

impl KuwoAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl MusicSourceAdapter for KuwoAdapter {
    fn key(&self) -> &'static str {
        "kuwo"
    }

    fn capability(&self) -> PlatformCapability {
        PlatformCapability {
            key: "kuwo".into(),
            name: platform_key_name("kuwo"),
            // 搜索开放；音频地址要由自定义音源脚本提供（写入说明）
            audio: false,
            lyrics: false,
            needs_login: false,
            note: "搜索已开放 · 下载取链需启用支持酷我的自定义音源".into(),
        }
    }

    fn matches(&self, text: &str) -> bool {
        text.contains("kuwo.cn") || text.contains("kuwo") || text.contains("全豆")
    }

    fn resolve(
        &self,
        _client: &reqwest::blocking::Client,
        _input: ResolveInput<'_>,
        _chain: &[Quality],
    ) -> Result<RemoteSong, NetError> {
        // 内置取链未实现：只在「启用了声明 kw 的脚本」时由调用方走脚本分支
        Err(NetError::Local(
            "酷我平台未内置取链；请启用声明酷我(kw)的音源脚本后再下载".into(),
        ))
    }

    fn search(
        &self,
        cl: &reqwest::blocking::Client,
        query: &str,
        opts: &SearchOptions,
    ) -> Result<Vec<SearchResult>, NetError> {
        let limit = opts.limit.clamp(1, 50);
        let url = search_url(query, limit);
        let text = http::fetch_text(cl, &url, REFERER)?;
        let v = parse_pseudo_json(&text)?;
        let list = v
            .get("abslist")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        if list.is_empty() {
            return Ok(Vec::new());
        }

        let mut out = Vec::with_capacity(list.len());
        for s in &list {
            // 歌曲 id：`DC_TARGETID` / `RID` / `MUSICRID`（如 MUSIC_51685512）
            let rid = s
                .get("DC_TARGETID")
                .and_then(|x| x.as_str())
                .map(|x| x.to_string())
                .or_else(|| s.get("MUSICRID").and_then(|x| x.as_str()).map(|x| x.to_string()))
                .or_else(|| s.get("RID").and_then(|x| x.as_str()).map(|x| x.to_string()))
                .unwrap_or_default();
            let rid = rid.strip_prefix("MUSIC_").unwrap_or(&rid).to_string();
            if rid.is_empty() {
                continue;
            }
            let name = decode_unicode(
                &html_unescape(s.get("SONGNAME").and_then(|x| x.as_str()).unwrap_or("")),
            );
            if name.is_empty() {
                continue;
            }
            let mut r = SearchResult::new(self.key(), &platform_key_name(self.key()), &rid);
            r.title = name;
            r.artist = html_unescape(
                &decode_unicode(s.get("ARTIST").and_then(|x| x.as_str()).unwrap_or("")),
            );
            r.album = html_unescape(
                &decode_unicode(s.get("ALBUM").and_then(|x| x.as_str()).unwrap_or("")),
            );
            r.duration_secs = s
                .get("DURATION")
                .and_then(|x| x.as_str())
                .and_then(|x| x.parse::<u32>().ok())
                .unwrap_or(0);
            r.cover_url = s
                .get("PICPATH")
                .and_then(|x| x.as_str())
                .map(|p| {
                    if p.starts_with("http") {
                        p.to_string()
                    } else {
                        format!("https://img2.kuwo.cn/star/albumcover/{p}")
                    }
                })
                .unwrap_or_default();
            r.requested_quality = opts.preferred;
            r.qualities_probed = false; // 可用音质由自定义音源声明合并（search.rs），内置不探测
            out.push(r);
        }
        Ok(out)
    }

    fn refresh_streams(
        &self,
        _client: &reqwest::blocking::Client,
        _song: &RemoteSong,
        _chain: &[Quality],
    ) -> Result<Vec<AudioStream>, NetError> {
        Ok(Vec::new())
    }
}
