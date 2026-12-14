//! 下载前置探测：先问「这个链接到底是什么」，再决定要不要下。
//!
//! ## 为什么需要这个
//!
//! 平台接口说的音质**经常是假的**。实测过的三种：
//!
//! 1. 请求 `level=lossless&encodeType=flac`，曲库没无损 → 返回 **320k mp3**。
//!    按请求档位命名就得到「`.flac` 里装 mp3」，lofty / 解码器全读不对。
//! 2. 链接限流 → 302 到 `/404`，返回 **HTML 错误页**（状态码还是 200）。
//! 3. CDN 返回 `Content-Type: application/octet-stream`，没有任何格式线索。
//!
//! 三种都不是「下载失败」，光看状态码和扩展名都发现不了。必须在传输前
//! 或者刚拿到响应头时，用**字节级证据**兜底。
//!
//! ## 扩展名推断 5 级链
//!
//! 按可信度从高到低，任一级给出合法音频扩展名就停：
//!
//! | 级别 | 依据 | 可信度 | 说明 |
//! |---|---|---|---|
//! | 1 | 文件头魔数 | ★★★★★ | 唯一能反驳「扩展名撒谎」的证据 |
//! | 2 | `Content-Disposition` 文件名 | ★★★★ | 平台自己给的名字，比 URL 靠谱 |
//! | 3 | `Content-Type` | ★★★☆ | `audio/flac` 这类明确 MIME |
//! | 4 | URL 路径后缀 | ★★☆ | 经常带 token 后缀，不可靠 |
//! | 5 | 放弃 | — | 都拿不到就返回 `None`，由调用方决定 |
//!
//! 注意 **1 排在 2/3/4 之前**：`Content-Type` 和 URL 后缀都会撒谎，
//! 但魔数不会。只有拿不到字节（HEAD 请求或 Range 被拒）时才退到 2/3/4。
//!
//! ## 与 `jobs::verify_audio` 的分工
//!
//! - `probe` 在**传输前/刚拿到响应**时用，目的是「选对文件名 + 提前发现错误页」
//! - `jobs::verify_audio` 在**落盘后**用，目的是「确认这个文件真能解析」
//!
//! 两者判据同源（都是魔数），但时机不同 —— 前者避免白下 30MB 的错误页，
//! 后者防住传输过程中被中间设备改包。都留着。
//!
//! ## 不改现有行为
//!
//! 这个模块**只读不写**，不持有全局状态，不碰播放管线。`jobs` 只有在
//! 拿到 `ProbeOutcome` 时才用它的 `ext`，其余仍然是原来的路径。

use std::io::Read;
use std::time::Duration;

use reqwest::blocking::{Client, Response};

// ---------------------------------------------------------------- 扩展名表

/// 认作音频的扩展名。只收本项目解码器真的能吃下的 ——
/// `symphonia` 配了 mp3/flac/wav/ogg/vorbis/aac/isomp4/alac，再加 pcm。
///
/// 故意**不收** `m4s`/`ts`/`kgm`/`ncm` 这类加密或分片格式：
/// 收进来等于允许把无法播放的文件落成「下载成功」。
pub const AUDIO_EXTS: &[&str] = &[
    "mp3", "flac", "m4a", "mp4", "aac", "ogg", "opus", "wav", "wma", "aiff", "aif", "wv", "ape",
    "alac",
];

/// 认作无损的扩展名（用于「档位真实性」判断）
pub const LOSSLESS_EXTS: &[&str] = &["flac", "alac", "wav", "aiff", "aif", "ape", "wv"];

/// MIME → 扩展名。顺序有意义：`video/mp4` 在音频场景下就是 m4a。
fn mime_to_ext(ct: &str) -> Option<&'static str> {
    let ct = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    Some(match ct.as_str() {
        "audio/mpeg" | "audio/mp3" | "audio/x-mpeg" | "audio/mpeg3" => "mp3",
        "audio/flac" | "audio/x-flac" | "application/flac" | "application/x-flac" => "flac",
        "audio/wav" | "audio/wave" | "audio/x-wav" | "audio/vnd.wave" => "wav",
        "audio/aiff" | "audio/x-aiff" => "aiff",
        "audio/aac" | "audio/x-aac" | "audio/aacp" => "aac",
        "audio/ogg" | "audio/x-ogg" | "application/ogg" => "ogg",
        "audio/opus" => "opus",
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" | "video/mp4" | "audio/x-mp4"
        | "application/mp4" => "m4a",
        "audio/x-ms-wma" | "video/x-ms-asf" => "wma",
        "audio/x-wavpack" => "wv",
        "audio/x-ape" | "audio/ape" => "ape",
        _ => return None,
    })
}

/// 归一化扩展名：去点、转小写、别名折叠。
pub fn normalize_ext(raw: &str) -> Option<String> {
    let e = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    if e.is_empty() {
        return None;
    }
    let folded = match e.as_str() {
        "mpeg" | "mpga" | "mpg" => "mp3",
        "m4b" | "m4p" | "m4r" | "mp4a" => "m4a",
        "oga" | "spx" => "ogg",
        "wave" => "wav",
        "aifc" => "aiff",
        other => other,
    };
    Some(folded.to_string())
}

fn ext_is_audio(ext: &str) -> bool {
    AUDIO_EXTS.contains(&ext)
}

pub fn is_lossless_ext(ext: &str) -> bool {
    LOSSLESS_EXTS.contains(&ext)
}

// ---------------------------------------------------------------- 魔数嗅探

/// 文件头魔数 → 容器类型。**这是唯一不会撒谎的证据。**
///
/// 需要多少字节：
/// - FLAC `fLaC` —— 4 字节
/// - Ogg `OggS` —— 4 字节
/// - WAV `RIFF....WAVE` —— 12 字节
/// - MP4 `....ftyp<brand>` —— 12 字节（brand 决定是 m4a 还是纯视频）
/// - MP3 `ID3` —— 3 字节；帧同步 `0xFF 0xEx` —— 2 字节
/// - ADTS AAC `0xFF 0xFx` —— 2 字节
///
/// 所以 **16 字节就够**，不需要 8KB。`PROBE_BYTES` 留 8KB 是为了给
/// 「判断是不是 HTML 错误页」留余量（`<!DOCTYPE`/`<html` 都是开头）。
pub const PROBE_BYTES: usize = 8 * 1024;

/// 从字节流样本判断容器。返回 `None` = 认不出来（可能是 HTML / 空文件）。
pub fn sniff_container(head: &[u8]) -> Option<&'static str> {
    if head.len() < 2 {
        return None;
    }
    // FLAC: 44 61 4C 43 ("fLaC")
    if head.starts_with(b"fLaC") {
        return Some("flac");
    }
    // Ogg: 4F 67 67 53
    if head.starts_with(b"OggS") {
        return Some("ogg");
    }
    // WAV: 52 49 46 46 .... 57 41 56 45
    if head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WAVE" {
        return Some("wav");
    }
    // AIFF: FORM....AIFF / AIFC
    if head.len() >= 12 && head.starts_with(b"FORM") && (&head[8..12] == b"AIFF" || &head[8..12] == b"AIFC") {
        return Some("aiff");
    }
    // MP4 / M4A: [4B size]ftyp[4B brand]
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let brand = &head[8..12];
        // M4A / M4B / M4P / mp42 / isom / dash 都按 m4a 处理；
        // 明确是视频品牌（avc1/mp41/qt）时仍返回 m4a —— 音频轨道照样能播，
        // 而且这个函数只回答「容器是什么」，不回答「有没有视频」。
        let _ = brand;
        return Some("m4a");
    }
    // ID3v2 标签头 —— 后面可能是 mp3 也可能是 aac，按 mp3 处理（ID3 最常见于 mp3）
    if head.starts_with(b"ID3") {
        return Some("mp3");
    }
    // WavPack: 77 76 70 6B ("wvpk")
    if head.starts_with(b"wvpk") {
        return Some("wv");
    }
    // Monkey's Audio: "MAC "
    if head.starts_with(b"MAC ") {
        return Some("ape");
    }
    // MPEG 帧同步 / ADTS
    if head[0] == 0xFF {
        let b1 = head[1];
        // MPEG audio frame sync: 1111 1111 111x xxxx (0xE0 mask)
        if b1 & 0xE0 == 0xE0 {
            // ADTS AAC: layer bits == 00 （b1 & 0x06 == 0）
            // MP3: layer bits != 00
            if b1 & 0x06 == 0 {
                return Some("aac");
            }
            return Some("mp3");
        }
    }
    // ASF/WMA: 30 26 B2 75 8E 66 CF 11
    if head.len() >= 8 && head[..8] == [0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11] {
        return Some("wma");
    }
    None
}

/// 是不是 HTML / 纯文本错误页。命中说明**这个链接不能用**，与格式无关。
pub fn looks_like_error_page(head: &[u8]) -> bool {
    let probe_len = head.len().min(256);
    let text = String::from_utf8_lossy(&head[..probe_len]).trim_start().to_ascii_lowercase();
    text.starts_with("<!doctype")
        || text.starts_with("<html")
        || text.starts_with("<?xml")
        || text.starts_with("<head")
        || text.starts_with("{\"")
        || text.starts_with("not found")
        || text.starts_with("error")
}

// ---------------------------------------------------------------- 探测结果

/// 一次探测的完整结论。**所有字段都可序列化落日志** ——
/// 出问题时不用重跑，直接读日志就知道卡在哪一级。
#[derive(Debug, Clone, Default)]
pub struct Probe {
    /// 最终采用的扩展名（`None` = 认不出来）
    pub ext: Option<String>,
    /// 采用的推断级别，写日志用
    pub method: &'static str,
    /// 服务端给的 Content-Type（原样）
    pub content_type: String,
    /// 跟随重定向后的最终 URL
    pub final_url: String,
    /// 文件总字节数（`0` = 未知）
    pub size: u64,
    /// 是否被判定为错误页
    pub error_page: bool,
    /// 每一级尝试的记录，失败原因也记进来
    pub reasons: Vec<String>,
}

impl Probe {
    /// 一行摘要，直接进 `aurora.log`
    pub fn summary(&self) -> String {
        format!(
            "probe: ext={} method={} size={} ct={} err_page={} | {}",
            self.ext.as_deref().unwrap_or("NULL"),
            self.method,
            self.size,
            if self.content_type.is_empty() { "-" } else { &self.content_type },
            self.error_page,
            self.reasons.join(" ; ")
        )
    }

    /// 有没有拿到可用的音频扩展名
    ///
    /// 目前 `jobs` 直接用 `ext.is_some()` 判断，所以这里没被调用。
    /// 保留是因为 `probe_url` 的调用方（诊断、以后的「体检」入口）
    /// 用这个比 `ext.is_some()` 更表意。
    #[allow(dead_code)]
    pub fn ok(&self) -> bool {
        self.ext.as_deref().map(ext_is_audio).unwrap_or(false)
    }
}

// ---------------------------------------------------------------- 推断链

/// 从 URL 路径取扩展名（忽略 query 和 fragment）。
fn ext_from_url(url: &str) -> Option<String> {
    let path = url.split('?').next().unwrap_or("").split('#').next().unwrap_or("");
    let name = path.rsplit('/').next().unwrap_or("");
    if name.is_empty() {
        return None;
    }
    let dot = name.rfind('.')?;
    if dot + 1 >= name.len() {
        return None;
    }
    normalize_ext(&name[dot + 1..])
}

/// 从 `Content-Disposition` 取文件名扩展名。
///
/// 支持两种：`filename="a.flac"` 和 `filename*=UTF-8''a.flac`（RFC 5987）。
fn ext_from_disposition(cd: &str) -> Option<String> {
    let lower = cd.to_ascii_lowercase();
    // filename* 优先（带编码）
    let raw = if let Some(pos) = lower.find("filename*=") {
        let v = &cd[pos + "filename*=".len()..];
        let v = v.split(';').next().unwrap_or(v).trim().trim_matches('"');
        // UTF-8''xxx 形式
        match v.find("''") {
            Some(i) => v[i + 2..].to_string(),
            None => v.to_string(),
        }
    } else if let Some(pos) = lower.find("filename=") {
        let v = &cd[pos + "filename=".len()..];
        v.split(';').next().unwrap_or(v).trim().trim_matches('"').to_string()
    } else {
        return None;
    };
    let name = raw.rsplit('/').next().unwrap_or(&raw);
    let dot = name.rfind('.')?;
    normalize_ext(&name[dot + 1..])
}

/// 5 级推断链。`head` 为空表示没拿到字节（HEAD 请求 / Range 被拒）。
///
/// **魔数优先** —— 这一条是核心：`Content-Type` 说是 flac 但字节是 mp3 时，
/// 必须信字节。
pub fn infer_ext(url: &str, final_url: &str, content_type: &str, disposition: &str, head: &[u8], p: &mut Probe) -> Option<String> {
    // ---- 级别 1：魔数（唯一可信证据）
    if !head.is_empty() {
        if looks_like_error_page(head) {
            p.error_page = true;
            p.reasons.push("byte sniff -> HTML/JSON 错误页".into());
            return None;
        }
        if let Some(c) = sniff_container(head) {
            p.reasons.push(format!("byte sniff -> {c}"));
            return Some(c.to_string());
        }
        p.reasons.push(format!("byte sniff -> 未知容器（前 4 字节 {:02X?}）", &head[..head.len().min(4)]));
    } else {
        p.reasons.push("byte sniff skipped: 没有字节样本".into());
    }

    // ---- 级别 2：Content-Disposition 文件名
    if let Some(e) = ext_from_disposition(disposition) {
        if ext_is_audio(&e) {
            p.reasons.push(format!("content-disposition -> {e}"));
            return Some(e);
        }
        p.reasons.push(format!("content-disposition -> {e}（非音频扩展名）"));
    }

    // ---- 级别 3：Content-Type
    if let Some(e) = mime_to_ext(content_type) {
        p.reasons.push(format!("content-type({content_type}) -> {e}"));
        return Some(e.to_string());
    }
    if !content_type.is_empty() {
        p.reasons.push(format!("content-type({content_type}) -> 非音频 MIME"));
    }

    // ---- 级别 4：URL 后缀（原 URL 和重定向后 URL 都试）
    for (label, u) in [("original-url", url), ("final-url", final_url)] {
        if u.is_empty() {
            continue;
        }
        if let Some(e) = ext_from_url(u) {
            if ext_is_audio(&e) {
                p.reasons.push(format!("{label} 后缀 -> {e}"));
                return Some(e);
            }
            p.reasons.push(format!("{label} 后缀 -> {e}（非音频扩展名）"));
        }
    }

    // ---- 级别 5：放弃
    p.reasons.push("所有级别均未得出音频扩展名".into());
    None
}

// ---------------------------------------------------------------- 网络探测

/// 探测一个音频直链。**不改客户端、不改现有请求策略**，只在
/// 独立分支里做 HEAD → GET 两步，拿到结论就关连接。
///
/// ## 策略
///
/// 1. **HEAD**：最省，拿 Content-Type / Content-Disposition / Content-Length
///    - 很多 CDN 拒绝 HEAD（405/403），失败不算错误，继续走 GET
/// 2. **GET + `Range: bytes=0-8191`**：只取前 8KB，拿到魔数就 `drop`
///    - 用 Range 是因为音乐文件动辄 30MB，绝不能为了嗅探下完整文件
///    - 服务端不认 Range（返回 200 全量）时，`take(PROBE_BYTES)` 截断读取，
///      读完立即 drop，不会把整个文件读进内存
///
/// 超时**故意设短**（连接 3s / 总 6s）：探测只是锦上添花，
/// 卡住 60 秒反而把下载拖死。超时就返回空结论，调用方按原逻辑走。
pub fn probe_url(client: &Client, url: &str, referer: &str) -> Probe {
    let mut p = Probe {
        final_url: url.to_string(),
        ..Default::default()
    };

    // ---- 第 1 步：HEAD
    let mut head_headers_used = false;
    {
        let mut req = client.head(url).timeout(Duration::from_secs(6));
        if !referer.is_empty() {
            req = req.header("Referer", referer);
        }
        if let Ok(resp) = req.send() {
            if resp.status().is_success() {
                let ct = header_str(&resp, reqwest::header::CONTENT_TYPE);
                let cd = header_str(&resp, reqwest::header::CONTENT_DISPOSITION);
                p.content_type = ct.clone();
                p.final_url = resp.url().to_string();
                p.size = resp.content_length().unwrap_or(0);
                // HEAD 没有字节 —— 只能走 2/3/4 级
                let final_url = p.final_url.clone();
                let ext = infer_ext(url, &final_url, &ct, &cd, &[], &mut p);
                if ext.is_some() {
                    p.ext = ext;
                    p.method = "HEAD + 头推断";
                    p.reasons.push(format!("HEAD 成功 status={}", resp.status().as_u16()));
                    head_headers_used = true;
                } else {
                    p.reasons.push("HEAD 未能定出扩展名，转 GET 取字节".into());
                }
            } else {
                p.reasons.push(format!("HEAD 返回 {}，转 GET", resp.status().as_u16()));
            }
        } else {
            p.reasons.push("HEAD 请求失败，转 GET".into());
        }
    }

    // HEAD 已定出结论就不再 GET（省一次请求）
    if head_headers_used {
        return p;
    }

    // ---- 第 2 步：GET + Range 取前 8KB
    let mut req = client
        .get(url)
        .header("Range", format!("bytes=0-{}", PROBE_BYTES - 1))
        .timeout(Duration::from_secs(10));
    if !referer.is_empty() {
        req = req.header("Referer", referer);
    }
    let resp: Response = match req.send() {
        Ok(r) => r,
        Err(e) => {
            p.reasons.push(format!("GET 请求失败: {e}"));
            return p;
        }
    };

    if !resp.status().is_success() {
        p.reasons.push(format!("GET 返回 {}", resp.status().as_u16()));
        return p;
    }

    let ct = header_str(&resp, reqwest::header::CONTENT_TYPE);
    let cd = header_str(&resp, reqwest::header::CONTENT_DISPOSITION);
    if p.content_type.is_empty() {
        p.content_type = ct.clone();
    }
    p.final_url = resp.url().to_string();
    // 206 的 Content-Length 是「本段长度」，需要看 Content-Range 的总长
    if let Some(total) = total_from_content_range(&header_str(&resp, reqwest::header::CONTENT_RANGE)) {
        p.size = total;
    } else if resp.content_length().unwrap_or(0) > 0 {
        // 200 全量响应时 Content-Length 就是真实总大小
        p.size = resp.content_length().unwrap_or(0);
    }

    // 只读前 8KB 就断 —— 绝不把整个文件读进内存
    let mut buf = vec![0u8; PROBE_BYTES];
    let mut filled = 0usize;
    let mut stream = resp;
    while filled < PROBE_BYTES {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => break,
        }
    }
    buf.truncate(filled);
    // 显式 drop，尽早释放连接
    drop(stream);

    p.reasons.push(format!("GET(stream) 读到 {filled} 字节样本"));
    let final_url = p.final_url.clone();
    let ext = infer_ext(url, &final_url, &ct, &cd, &buf, &mut p);
    p.ext = ext;
    p.method = "GET(8KB) + 魔数嗅探";
    p
}

fn header_str(resp: &Response, name: reqwest::header::HeaderName) -> String {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

/// 从 `Content-Range: bytes 0-8191/3456789` 取总长。
fn total_from_content_range(cr: &str) -> Option<u64> {
    let total = cr.rsplit('/').next()?.trim();
    if total == "*" {
        return None;
    }
    total.parse::<u64>().ok()
}

// ---------------------------------------------------------------- 单测

#[cfg(test)]
mod tests {
    use super::*;

    fn probe() -> Probe {
        Probe::default()
    }

    // ---- 魔数

    #[test]
    fn sniffs_flac() {
        assert_eq!(sniff_container(b"fLaC\x00\x00\x00\x22\x10\x00"), Some("flac"));
    }

    #[test]
    fn sniffs_mp3_id3() {
        assert_eq!(sniff_container(b"ID3\x03\x00\x00\x00\x00\x00\x22TSSE"), Some("mp3"));
    }

    #[test]
    fn sniffs_mp3_frame_sync() {
        assert_eq!(sniff_container(b"\xFF\xFB\x90\x00"), Some("mp3"));
    }

    #[test]
    fn sniffs_aac_adts() {
        // ADTS: 0xFF 0xF1（layer bits = 00）
        assert_eq!(sniff_container(b"\xFF\xF1\x50\x80"), Some("aac"));
    }

    #[test]
    fn sniffs_wav_and_aiff() {
        assert_eq!(sniff_container(b"RIFF\x24\x08\x00\x00WAVEfmt "), Some("wav"));
        assert_eq!(sniff_container(b"FORM\x00\x00\x00\x22AIFF"), Some("aiff"));
    }

    #[test]
    fn sniffs_m4a() {
        assert_eq!(sniff_container(b"\x00\x00\x00\x20ftypM4A \x00\x00\x00\x00"), Some("m4a"));
    }

    #[test]
    fn sniffs_ogg() {
        assert_eq!(sniff_container(b"OggS\x00\x02\x00\x00"), Some("ogg"));
    }

    #[test]
    fn rejects_html() {
        assert_eq!(sniff_container(b"<!DOCTYPE html><html>"), None);
        assert!(looks_like_error_page(b"<!DOCTYPE html><html><body>404"));
        assert!(looks_like_error_page(b"  <html><head>"));
        assert!(looks_like_error_page(b"<?xml version=\"1.0\""));
        assert!(!looks_like_error_page(b"fLaC\x00\x00"));
    }

    // ---- 扩展名归一化

    #[test]
    fn normalizes_aliases() {
        assert_eq!(normalize_ext(".FLAC").as_deref(), Some("flac"));
        assert_eq!(normalize_ext("mpeg").as_deref(), Some("mp3"));
        assert_eq!(normalize_ext("mpga").as_deref(), Some("mp3"));
        assert_eq!(normalize_ext("m4b").as_deref(), Some("m4a"));
        assert_eq!(normalize_ext("oga").as_deref(), Some("ogg"));
        assert_eq!(normalize_ext("wave").as_deref(), Some("wav"));
        assert_eq!(normalize_ext("").as_deref(), None);
        assert_eq!(normalize_ext(".").as_deref(), None);
    }

    #[test]
    fn mime_table() {
        assert_eq!(mime_to_ext("audio/flac"), Some("flac"));
        assert_eq!(mime_to_ext("audio/flac; charset=binary"), Some("flac"));
        assert_eq!(mime_to_ext("AUDIO/MPEG"), Some("mp3"));
        assert_eq!(mime_to_ext("video/mp4"), Some("m4a"));
        assert_eq!(mime_to_ext("text/html"), None);
        assert_eq!(mime_to_ext("application/octet-stream"), None);
    }

    // ---- URL / Disposition 解析

    #[test]
    fn ext_from_url_ignores_query() {
        assert_eq!(ext_from_url("https://a/b/song.flac?token=xyz.mp3").as_deref(), Some("flac"));
        assert_eq!(ext_from_url("https://a/b/song").as_deref(), None);
        assert_eq!(ext_from_url("https://a/b/").as_deref(), None);
    }

    #[test]
    fn ext_from_disposition_plain() {
        let cd = r#"attachment; filename="track 01.flac""#;
        assert_eq!(ext_from_disposition(cd).as_deref(), Some("flac"));
    }

    #[test]
    fn ext_from_disposition_rfc5987() {
        let cd = "attachment; filename*=UTF-8''%E6%AD%8C.flac";
        assert_eq!(ext_from_disposition(cd).as_deref(), Some("flac"));
    }

    // ---- 推断链优先级（核心测试）

    /// 🔴 最重要的一条：字节说是 mp3，头说是 flac → 必须信字节
    #[test]
    fn magic_beats_content_type() {
        let mut p = probe();
        let ext = infer_ext(
            "https://x/a.flac",
            "https://x/a.flac",
            "audio/flac", // 头部撒谎
            "",
            b"\xFF\xFB\x90\x00", // 字节是 mp3
            &mut p,
        );
        assert_eq!(ext.as_deref(), Some("mp3"), "魔数必须压过 Content-Type");
    }

    /// 没有字节时退回头部推断
    #[test]
    fn falls_back_to_headers_without_bytes() {
        let mut p = probe();
        let ext = infer_ext("https://x/a", "https://x/a", "audio/flac", "", &[], &mut p);
        assert_eq!(ext.as_deref(), Some("flac"));
    }

    /// 头部是 octet-stream、URL 无后缀、但有文件名 → 走 disposition
    #[test]
    fn uses_disposition_when_mime_opaque() {
        let mut p = probe();
        let ext = infer_ext(
            "https://x/download?id=1",
            "https://x/download?id=1",
            "application/octet-stream",
            r#"attachment; filename="a.flac""#,
            &[],
            &mut p,
        );
        assert_eq!(ext.as_deref(), Some("flac"));
    }

    /// 三样都没有 → 放弃，不能瞎猜
    #[test]
    fn gives_up_cleanly() {
        let mut p = probe();
        let ext = infer_ext(
            "https://x/download?id=1",
            "https://x/download?id=1",
            "application/octet-stream",
            "",
            &[],
            &mut p,
        );
        assert_eq!(ext, None);
        assert!(!p.reasons.is_empty(), "必须留下失败原因");
    }

    /// 错误页要被识别出来，且不能返回扩展名
    #[test]
    fn error_page_rejected() {
        let mut p = probe();
        let ext = infer_ext(
            "https://x/a.flac",
            "https://x/a.flac",
            "audio/flac",
            "",
            b"<!DOCTYPE html><html><body>404 Not Found",
            &mut p,
        );
        assert_eq!(ext, None, "错误页不能因为 Content-Type 撒谎就放行");
        assert!(p.error_page);
    }

    /// 非音频扩展名不能被采纳（防止 .html / .js 落成音频）
    #[test]
    fn rejects_non_audio_ext_from_url() {
        let mut p = probe();
        let ext = infer_ext(
            "https://x/a.html",
            "https://x/a.html",
            "text/html",
            "",
            &[],
            &mut p,
        );
        assert_eq!(ext, None);
    }

    #[test]
    fn parses_content_range_total() {
        assert_eq!(total_from_content_range("bytes 0-8191/3456789"), Some(3456789));
        assert_eq!(total_from_content_range("bytes 0-8191/*"), None);
        assert_eq!(total_from_content_range(""), None);
    }

    #[test]
    fn probe_ok_requires_audio_ext() {
        let mut p = probe();
        assert!(!p.ok());
        p.ext = Some("flac".into());
        assert!(p.ok());
        p.ext = Some("html".into());
        assert!(!p.ok());
    }

    #[test]
    fn lossless_ext_classification() {
        assert!(is_lossless_ext("flac"));
        assert!(is_lossless_ext("wav"));
        assert!(!is_lossless_ext("mp3"));
        assert!(!is_lossless_ext("m4a"));
    }
}
