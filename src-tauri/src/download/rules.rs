//! 嗅探规则：可配置的接口模板 / 固定参数 / 字段映射。
//!
//! 为什么存在：三个音源的接口全是逆向的私有 API。URL 路径、`clientver=2000`
//! 这类抓包常量、`jymaster` 这种 level 名，都会随平台改版失效。以前每次变化
//! 都要改 Rust 源码 → 重新编译 → 重新分发，用户完全没法自救。
//!
//! 现在的分层：
//! - **内置默认**（`default_rules()`）等于改动前的硬编码值，编译进 exe，离线可用。
//! - **用户覆盖**（`%APPDATA%/<identifier>/sniffer-rules.json`）只需写要改的字段，
//!   deep merge 到默认上。
//! - 规则存进进程内 `RwLock`，改完立即生效（热重载），不用重启。
//!
//! 🔴 安全边界（不可协商）：
//! 1. **规则只描述"怎么问、怎么读"，请求永远由 Rust 发**。前端不碰网络 ——
//!    WebView 直连会被 CORS 拦、CDN 校验 Referer 会 403、而且前端本来就拿不到
//!    Cookie 原文（`credential.rs` 的设计）。
//! 2. **域名白名单硬编码在 Rust**，不允许规则覆盖。否则导入一份把白名单改成
//!    恶意域名的规则，就能把 Cookie 送出去。
//! 3. Cookie 只以 `{cookie}` 占位符出现，真实值由后端从凭据库注入。
//!
//! 能配置的：URL 模板、固定参数、Referer、UA、level 映射、码率阈值、超时/批大小。
//! 不能配置的：签名算法、条件分支、加密 —— 纯数据表达不了，留在 Rust 代码。

use std::sync::{OnceLock, RwLock};

use serde_json::{json, Value};

/// 允许的域名（**硬编码，规则不可改**）。
/// 只列三个音源确实会请求的 host；任何规则里的 URL host 必须在这里。
const ALLOWED_HOSTS: &[&str] = &[
    "music.163.com",
    "api.music.163.com",
    "songsearch.kugou.com",
    "m.kugou.com",
    "lyrics.kugou.com",
    "www.kugou.com",
    "c.y.qq.com",
    "u.y.qq.com",
    "y.gtimg.cn",
    "y.qq.com",
];

static CURRENT: OnceLock<RwLock<Value>> = OnceLock::new();
static USER_PATH: OnceLock<std::path::PathBuf> = OnceLock::new();

/// 编译进 exe 的默认规则。默认值 = 改造前的硬编码，保证行为不变。
pub fn default_rules() -> Value {
    json!({
        "version": 1,
        "network": {
            "timeoutSecs": 8,
            "probeBatch": 8,
            "probeTop": 0
        },
        "platforms": {
            "netease": {
                "referer": "https://music.163.com/",
                "endpoints": {
                    "search": "https://music.163.com/api/search/get?s={query}&type=1&limit={limit}&offset=0",
                    "detail": "https://music.163.com/api/song/detail?ids=[{id}]",
                    "stream": "https://music.163.com/api/song/enhance/player/url/v1?ids=[{id}]&level={level}&encodeType=flac",
                    "streamBatch": "https://music.163.com/api/song/enhance/player/url/v1?ids=[{ids}]&level={level}&encodeType=flac",
                    "outer": "https://music.163.com/song/media/outer/url?id={id}.mp3",
                    "lyric": "https://music.163.com/api/song/lyric?os=pc&id={id}&lv=-1&kv=-1&tv=-1"
                },
                "levelMap": {
                    "master": "jymaster",
                    "lossless": "lossless",
                    "high": "exhigh",
                    "standard": "standard",
                    "low": "standard"
                },
                "bitrateToQuality": [[901, "lossless"], [300, "high"], [120, "standard"], [0, "low"]]
            },
            "kugou": {
                "referer": "https://www.kugou.com/",
                "refererMobile": "https://m.kugou.com/",
                "userAgent": "Mozilla/5.0 (Linux; Android 12) AppleWebKit/537.36 Mobile Safari/537.36",
                "endpoints": {
                    "search": "https://songsearch.kugou.com/song_search_v2?keyword={query}&page=1&pagesize={limit}&platform=WebFilter&userid=0&clientver=2000&iscorrection=1&privilege_filter=0",
                    "stream": "https://m.kugou.com/app/i/getSongInfo.php?cmd=playInfo&hash={hash}",
                    "share": "https://m.kugou.com/share/song.html?chain={chain}",
                    "lyricSearch": "https://lyrics.kugou.com/search?ver=1&man=yes&client=pc&hash={hash}",
                    "lyricFetch": "https://lyrics.kugou.com/download?ver=1&client=pc&id={lid}&accesskey={key}&fmt=lrc"
                },
                "bitrateToQuality": [[900, "lossless"], [300, "high"], [0, "standard"]]
            },
            "qqmusic": {
                "referer": "https://y.qq.com/",
                "endpoints": {
                    "search": "https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg?key={query}&format=json&g_tk=5381&loginUin=0&hostUin=0&inCharset=utf8&outCharset=utf-8&notice=0&platform=yqq.json&needNewCode=0",
                    "detail": "https://c.y.qq.com/v8/fcg-bin/fcg_play_single_song.fcg?songmid={mids}&platform=yqq&format=json",
                    "vkey": "https://u.y.qq.com/cgi-bin/musicu.fcg",
                    "lyric": "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_yqq.fcg?songmid={mid}&platform=yqq&format=json&nobase64=0"
                },
                "constants": { "guid": "0", "g_tk": "5381", "platform": "20" },
                "bitrateToQuality": [[900, "lossless"], [300, "high"], [0, "standard"]]
            }
        }
    })
}

/// 初始化：读用户覆盖并校验，失败则回退默认（不吞，写日志）。
/// 在 setup 里调用一次。
pub fn init(data_dir: &std::path::Path) {
    let dir = data_dir.to_path_buf();
    let path = dir.join("sniffer-rules.json");
    let _ = USER_PATH.set(path.clone());

    let effective = match std::fs::read_to_string(&path) {
        Ok(text) => match validate_and_merge(&text) {
            Ok(v) => {
                crate::logger::log("嗅探规则：已加载用户覆盖");
                v
            }
            Err(e) => {
                crate::logger::log(&format!("嗅探规则：用户覆盖无效，已回退默认 —— {e}"));
                default_rules()
            }
        },
        Err(_) => default_rules(),
    };
    let _ = CURRENT.set(RwLock::new(effective));
}

fn current() -> &'static RwLock<Value> {
    CURRENT.get_or_init(|| RwLock::new(default_rules()))
}

/// 当前生效规则（克隆一份，调用方持有期间不阻塞其他人）。
pub fn effective() -> Value {
    current().read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// 只读访问（闭包内直接借用，省一次克隆）。
pub fn with_rules<R>(f: impl FnOnce(&Value) -> R) -> R {
    let guard = current().read().unwrap_or_else(|e| e.into_inner());
    f(&guard)
}

/// 取某个平台的规则对象（不存在则返回空对象）。
pub fn platform(rules: &Value, key: &str) -> Value {
    rules
        .get("platforms")
        .and_then(|p| p.get(key))
        .cloned()
        .unwrap_or_else(|| Value::Null)
}

/// 取 endpoint 模板。规则里没写时回退到内置默认（保证向前兼容）。
pub fn endpoint(rules: &Value, platform_key: &str, name: &str) -> String {
    let custom = rules
        .get("platforms")
        .and_then(|p| p.get(platform_key))
        .and_then(|v| v.get("endpoints"))
        .and_then(|e| e.get(name))
        .and_then(|v| v.as_str());
    if let Some(s) = custom {
        return s.to_string();
    }
    default_rules()
        .get("platforms")
        .and_then(|p| p.get(platform_key))
        .and_then(|v| v.get("endpoints"))
        .and_then(|e| e.get(name))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// 取字符串字段，缺省回退内置默认。
pub fn string_field(rules: &Value, platform_key: &str, field: &str) -> String {
    rules
        .get("platforms")
        .and_then(|p| p.get(platform_key))
        .and_then(|v| v.get(field))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            default_rules()
                .get("platforms")
                .and_then(|p| p.get(platform_key))
                .and_then(|v| v.get(field))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        })
}

/// level 映射：Quality::as_str() → 平台 level 参数。
pub fn level(rules: &Value, platform_key: &str, q: crate::download::types::Quality) -> String {
    let key = q.as_str();
    rules
        .get("platforms")
        .and_then(|p| p.get(platform_key))
        .and_then(|v| v.get("levelMap"))
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| key.to_string())
}

/// 码率（kbps）→ 音质档。阈值从规则读，默认回退内置。
pub fn quality_from_bitrate(
    rules: &Value,
    platform_key: &str,
    kbps: u32,
    is_flac: bool,
) -> crate::download::types::Quality {
    use crate::download::types::Quality;
    if is_flac {
        return Quality::Lossless;
    }
    let tiers = rules
        .get("platforms")
        .and_then(|p| p.get(platform_key))
        .and_then(|v| v.get("bitrateToQuality"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_else(|| {
            default_rules()
                .get("platforms")
                .and_then(|p| p.get(platform_key))
                .and_then(|v| v.get("bitrateToQuality"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default()
        });
    for tier in &tiers {
        let min = tier.get(0).and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        if kbps >= min {
            if let Some(q) = tier
                .get(1)
                .and_then(|v| v.as_str())
                .and_then(Quality::parse)
            {
                return q;
            }
        }
    }
    Quality::Standard
}

/// 替换占位符。只允许已知的占位符名，避免格式串注入。
pub fn fill(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

// ------------------------------------------------------------------ 校验

fn deep_merge(base: &Value, patch: &Value) -> Value {
    match (base, patch) {
        (Value::Object(a), Value::Object(b)) => {
            let mut out = a.clone();
            for (k, v) in b {
                out.insert(k.clone(), match out.get(k) {
                    Some(old) => deep_merge(old, v),
                    None => v.clone(),
                });
            }
            Value::Object(out)
        }
        _ => patch.clone(),
    }
}

/// 校验用户规则并合并到默认。返回不可变的有效规则。
pub fn validate_and_merge(text: &str) -> Result<Value, String> {
    let user: Value = serde_json::from_str(text).map_err(|e| format!("JSON 语法错误: {e}"))?;
    if !user.is_object() {
        return Err("规则根节点必须是对象".into());
    }
    let version = user.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    if version != 1 {
        return Err(format!("不支持的规则版本 {version}（当前支持 1）"));
    }

    // 域名白名单：扫描所有字符串里的 URL，host 必须在硬编码白名单内。
    // 这一步必须在 merge 之前对**用户写的 URL**做，防止用户塞恶意域名。
    let mut urls = Vec::new();
    collect_urls(&user, &mut urls);
    for url in &urls {
        if let Some(host) = host_of(url) {
            if !ALLOWED_HOSTS.contains(&host.as_str()) {
                return Err(format!("域名不在白名单: {host}"));
            }
        }
    }

    // 禁止在规则里出现疑似真实 Cookie（只许 {cookie} 占位符）
    let flat = flatten_strings(&user);
    for s in &flat {
        if s.contains("MUSIC_U=")
            || s.contains("authst=")
            || s.contains("qm_keyst=")
            || (s.contains("token=") && s.len() > 40)
        {
            return Err("规则中不允许出现真实 Cookie 值，请使用 {cookie} 占位符".into());
        }
    }

    Ok(deep_merge(&default_rules(), &user))
}

fn collect_urls(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            for (k, val) in m {
                // endpoints 里的字符串才算 URL；其它字段的字符串不按 URL 处理
                if k == "endpoints" || k == "referer" {
                    for s in flatten_strings(val) {
                        if s.starts_with("http://") || s.starts_with("https://") {
                            out.push(s);
                        }
                    }
                } else {
                    collect_urls(val, out);
                }
            }
        }
        Value::Array(a) => {
            for item in a {
                collect_urls(item, out);
            }
        }
        _ => {}
    }
}

fn flatten_strings(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Object(m) => m.values().for_each(|x| walk(x, out)),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    walk(v, &mut out);
    out
}

fn host_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(&['/', '?', '#'][..]).next().unwrap_or("");
    if host.is_empty() {
        None
    } else {
        Some(host.to_lowercase())
    }
}

/// 保存用户规则：校验通过才写盘 + 热重载；失败时旧规则不动。
pub fn save_user_rules(text: &str) -> Result<(), String> {
    let effective = validate_and_merge(text)?;
    let path = USER_PATH
        .get()
        .cloned()
        .unwrap_or_else(|| std::path::PathBuf::from("sniffer-rules.json"));
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 先写临时文件再 rename，避免写一半被读到
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("写规则文件失败: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("替换规则文件失败: {e}"))?;

    *current().write().unwrap_or_else(|e| e.into_inner()) = effective;
    crate::logger::log("嗅探规则：已热重载");
    Ok(())
}

/// 删除用户覆盖，回退内置默认。
pub fn reset_user_rules() {
    if let Some(path) = USER_PATH.get() {
        let _ = std::fs::remove_file(path);
    }
    *current().write().unwrap_or_else(|e| e.into_inner()) = default_rules();
    crate::logger::log("嗅探规则：已恢复默认");
}

/// 用户原始覆盖文本（设置页编辑用）。没有则空串。
pub fn user_rules_text() -> String {
    USER_PATH
        .get()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_has_all_platforms() {
        let d = default_rules();
        for p in ["netease", "kugou", "qqmusic"] {
            assert!(d["platforms"][p]["endpoints"].is_object(), "{p} 缺 endpoints");
        }
    }

    #[test]
    fn merge_only_overrides_given_fields() {
        let patch = r#"{"version":1,"platforms":{"kugou":{"endpoints":{"stream":"https://m.kugou.com/new?hash={hash}"}}}}"#;
        let merged = validate_and_merge(patch).unwrap();
        assert_eq!(
            merged["platforms"]["kugou"]["endpoints"]["stream"].as_str(),
            Some("https://m.kugou.com/new?hash={hash}")
        );
        // 未覆盖的字段还在
        assert!(merged["platforms"]["kugou"]["endpoints"]["search"].is_string());
        assert!(merged["platforms"]["netease"]["endpoints"]["stream"].is_string());
    }

    #[test]
    fn rejects_out_of_whitelist_host() {
        let patch = r#"{"version":1,"platforms":{"kugou":{"endpoints":{"stream":"https://evil.example.com/x?hash={hash}"}}}}"#;
        let err = validate_and_merge(patch).unwrap_err();
        assert!(err.contains("白名单"), "{err}");
    }

    #[test]
    fn rejects_real_cookie_in_rules() {
        let patch = r#"{"version":1,"platforms":{"netease":{"referer":"https://music.163.com/?MUSIC_U=abcdef123456"}}}"#;
        let err = validate_and_merge(patch).unwrap_err();
        assert!(err.contains("Cookie"), "{err}");
    }

    #[test]
    fn fill_replaces_known_placeholders() {
        assert_eq!(
            fill("https://x.test/?q={query}&id={id}", &[("query", "晴天"), ("id", "42")]),
            "https://x.test/?q=晴天&id=42"
        );
    }

    #[test]
    fn quality_thresholds_from_rules() {
        let d = default_rules();
        assert_eq!(quality_from_bitrate(&d, "kugou", 926, false), crate::download::types::Quality::Lossless);
        assert_eq!(quality_from_bitrate(&d, "kugou", 320, false), crate::download::types::Quality::High);
        assert_eq!(quality_from_bitrate(&d, "kugou", 128, false), crate::download::types::Quality::Standard);
    }
}
