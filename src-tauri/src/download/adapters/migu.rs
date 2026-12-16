//! 咪咕音乐适配器（2026-12-16 新增）。
//!
//! ## 定位：**只开放搜索入口**，取链交给自定义音源脚本
//!
//! 搜索接口：`app.c.nf.migu.cn/MIGUM2.0/v1.0/content/search_all.do`
//! （实测 200 + JSON；`songResultData.result[]` 每项有 id/copyrightId/contentId/name/
//! singers/albums/imgItems/lyricUrl/rateFormats）。
//!
//! 取链：`resolve` 返回明确错误——咪咕的音频地址由自定义音源脚本（`mg` 源）提供。

use crate::download::adapters::platform_key_name;
use crate::download::adapters::{MusicSourceAdapter, ResolveInput, SearchOptions};
use crate::download::http::{self, NetError};
use crate::download::types::{
    AudioStream, PlatformCapability, Quality, RemoteSong, SearchResult,
};
use serde_json::Value;

const REFERER: &str = "https://music.migu.cn/";
const UA_MOBILE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 14_0 like Mac OS X) AppleWebKit/605.1.15";

fn search_url(query: &str) -> String {
    format!(
        "https://app.c.nf.migu.cn/MIGUM2.0/v1.0/content/search_all.do?text={}&pageNo=1&pageSize=20&searchSwitch=%7B%22song%22%3A1%7D",
        http::urlencode(query)
    )
}

#[derive(Default)]
pub struct MiguAdapter;

impl MiguAdapter {
    pub fn new() -> Self {
        Self
    }

    /// 取歌手名（singers[].name 用 " / " 连接）
    fn singers(song: &Value) -> String {
        song.get("singers")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|s| s.get("name").and_then(|x| x.as_str()))
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .unwrap_or_default()
    }

    fn album(song: &Value) -> String {
        song.get("albums")
            .and_then(|x| x.as_array())
            .and_then(|arr| arr.first())
            .and_then(|a| a.get("name"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    }

    fn cover(song: &Value) -> String {
        song.get("imgItems")
            .and_then(|x| x.as_array())
            .and_then(|arr| {
                arr.iter()
                    .find(|i| i.get("imgSizeType").and_then(|x| x.as_str()) == Some("03"))
                    .or_else(|| arr.first())
            })
            .and_then(|i| i.get("img"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    }

    /// 从 rateFormats/newRateFormats 推算名义音质（咪咕 search 不带时长）
    fn qualities(song: &Value) -> Vec<Quality> {
        let mut out: Vec<Quality> = Vec::new();
        for key in ["newRateFormats", "rateFormats"] {
            if let Some(arr) = song.get(key).and_then(|x| x.as_array()) {
                for f in arr {
                    let ft = f
                        .get("formatType")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_ascii_uppercase();
                    let q = match ft.as_str() {
                        "SQ" | "HR" | "ZQ" => Quality::Lossless,
                        "HQ" => Quality::High,
                        "PQ" => Quality::Standard,
                        _ => continue,
                    };
                    if !out.contains(&q) {
                        out.push(q);
                    }
                }
            }
        }
        out
    }
}

impl MusicSourceAdapter for MiguAdapter {
    fn key(&self) -> &'static str {
        "migu"
    }

    fn capability(&self) -> PlatformCapability {
        PlatformCapability {
            key: "migu".into(),
            name: platform_key_name("migu"),
            audio: false,
            lyrics: false,
            needs_login: false,
            note: "搜索已开放 · 下载取链需启用支持咪咕的自定义音源".into(),
        }
    }

    fn matches(&self, text: &str) -> bool {
        text.contains("migu.cn") || text.contains("咪咕")
    }

    fn resolve(
        &self,
        _client: &reqwest::blocking::Client,
        _input: ResolveInput<'_>,
        _chain: &[Quality],
    ) -> Result<RemoteSong, NetError> {
        Err(NetError::Local(
            "咪咕平台未内置取链；请启用声明咪咕(mg)的音源脚本后再下载".into(),
        ))
    }

    fn search(
        &self,
        cl: &reqwest::blocking::Client,
        query: &str,
        opts: &SearchOptions,
    ) -> Result<Vec<SearchResult>, NetError> {
        let url = search_url(query);
        let v = http::fetch_json_with_ua(cl, &url, REFERER, UA_MOBILE)?;
        let list = v
            .get("songResultData")
            .and_then(|d| d.get("result"))
            .and_then(|r| r.as_array())
            .cloned()
            .unwrap_or_default();
        if list.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for s in &list {
            // 脚本 mg 源常用的 musicInfo 字段：copyrightId / contentId / id 都带
            let id = s
                .get("copyrightId")
                .and_then(|x| x.as_str())
                .filter(|x| !x.is_empty())
                .or_else(|| s.get("id").and_then(|x| x.as_str()))
                .or_else(|| s.get("contentId").and_then(|x| x.as_str()))
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            let name = s.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
            if name.is_empty() {
                continue;
            }
            let mut r = SearchResult::new(self.key(), &platform_key_name(self.key()), &id);
            r.title = name;
            r.artist = Self::singers(s);
            r.album = Self::album(s);
            r.cover_url = Self::cover(s);
            // 咪咕 search 没时长：从 rateFormats 的 size 推不出精准时长，留 0（-- : --）
            r.duration_secs = 0;
            r.requested_quality = opts.preferred;
            // 按接口 rateFormats 给出「名义可用档位」，后续由自定义音源声明合并覆盖
            r.available_qualities = Self::qualities(s);
            r.qualities_probed = false;
            r.apply_chain(&opts.chain);
            out.push(r);
            if out.len() >= opts.limit.clamp(1, 50) {
                break;
            }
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
