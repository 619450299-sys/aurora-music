//! 自定义 `media://` 协议：把本地音频流给 WebView，支持 HTTP Range 与 CORS。
//!
//! 为什么不用 asset 协议：
//! - Web Audio 的 `AnalyserNode` 需要「同源或带 CORS 头」的媒体，否则频谱会静音；
//! - 这里自己发 `Access-Control-Allow-Origin: *` + `Accept-Ranges`，
//!   前端 `<audio crossOrigin="anonymous">` 就能做真实频谱分析，且拖动进度条时
//!   Chromium 会走 206 分段请求，不需要一次性把整个文件读进内存。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use tauri::http::{header, Request, Response, StatusCode};

/// 单次响应最大字节数：超大文件分段传输，避免内存峰值
const MAX_CHUNK: u64 = 24 * 1024 * 1024;

pub fn base_url() -> &'static str {
    if cfg!(target_os = "windows") {
        "http://media.localhost/"
    } else {
        "media://localhost/"
    }
}

pub fn media_url(path: &str) -> String {
    let encoded = utf8_percent_encode(path, NON_ALPHANUMERIC).to_string();
    format!("{}?p={}", base_url(), encoded)
}

fn mime_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/ogg",
        "m4a" | "m4r" | "aac" | "mp4" => "audio/mp4",
        "lrc" | "srt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn allowed(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    matches!(
        ext.as_str(),
        "mp3" | "wav" | "flac" | "ogg" | "oga" | "opus" | "m4a" | "m4r" | "aac" | "mp4"
            | "lrc" | "srt" | "jpg" | "jpeg" | "png" | "webp"
    )
}

fn err_response(code: StatusCode, msg: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(code)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(msg.as_bytes().to_vec())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

fn query_path(request: &Request<Vec<u8>>) -> Option<PathBuf> {
    let query = request.uri().query()?;
    let raw = query.split('&').find_map(|kv| kv.strip_prefix("p="))?;
    let decoded = percent_decode_str(raw).decode_utf8().ok()?.to_string();
    Some(PathBuf::from(decoded))
}

fn parse_range(value: &str, total: u64) -> Option<(u64, u64)> {
    // 只支持单段 `bytes=start-end`（Chromium 音频播放的实际请求形态）
    let spec = value.strip_prefix("bytes=")?;
    let (a, b) = spec.split_once('-')?;
    if a.trim().is_empty() {
        // 后缀区间 `bytes=-N`：最后 N 字节（注意 end 必须是 total-1）
        let n: u64 = b.trim().parse().ok()?;
        if n == 0 || total == 0 {
            return None;
        }
        let n = n.min(total);
        return Some((total - n, total - 1));
    }
    let start: u64 = a.trim().parse().ok()?;
    let end: u64 = if b.trim().is_empty() {
        total.saturating_sub(1)
    } else {
        b.trim().parse::<u64>().ok()?.min(total.saturating_sub(1))
    };
    if start > end || start >= total {
        return None;
    }
    Some((start, end))
}

pub fn handle(request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() == "OPTIONS" {
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
            .header(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                "range, content-type, accept",
            )
            .header(
                header::ACCESS_CONTROL_EXPOSE_HEADERS,
                "Content-Range, Content-Length, Accept-Ranges",
            )
            .body(Vec::new())
            .unwrap_or_else(|_| Response::new(Vec::new()));
    }

    let path = match query_path(request) {
        Some(p) => p,
        None => return err_response(StatusCode::BAD_REQUEST, "missing path"),
    };
    if !allowed(&path) {
        crate::logger::log(&format!("拒绝非法类型: {}", path.display()));
        return err_response(StatusCode::FORBIDDEN, "unsupported file type");
    }
    let meta = match std::fs::metadata(&path) {
        Ok(m) if m.is_file() => m,
        _ => {
            crate::logger::log(&format!("文件不存在: {}", path.display()));
            return err_response(StatusCode::NOT_FOUND, "file not found");
        }
    };
    let total = meta.len();
    if total == 0 {
        return err_response(StatusCode::NOT_FOUND, "empty file");
    }

    let range_header = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let (start, mut end, mut partial) = match range_header.as_deref() {
        Some(v) => match parse_range(v, total) {
            Some((s, e)) => (s, e, true),
            None => return err_response(StatusCode::RANGE_NOT_SATISFIABLE, "bad range"),
        },
        None => (0, total - 1, false),
    };
    // 无 Range 头但文件过大时，也要转成 206 分段，否则 Content-Length 会与实际 body 不符
    if end - start + 1 > MAX_CHUNK {
        end = start + MAX_CHUNK - 1;
        partial = true;
    }
    let len = end - start + 1;
    if start == 0 {
        crate::logger::log(&format!(
            "音频流打开: {} ({} 字节, 本次 {})",
            path.display(),
            total,
            len
        ));
    }

    let mut buf = vec![0u8; len as usize];
    let read_ok = File::open(&path)
        .and_then(|mut f| {
            f.seek(SeekFrom::Start(start))?;
            f.read_exact(&mut buf)?;
            Ok(())
        })
        .is_ok();
    if !read_ok {
        return err_response(StatusCode::INTERNAL_SERVER_ERROR, "read failed");
    }

    let mut builder = Response::builder()
        .status(if partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, mime_for(&path))
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, len.to_string())
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "range, content-type, accept")
        .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
        .header(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "Content-Range, Content-Length, Accept-Ranges",
        )
        // Web Audio（AnalyserNode）要求媒体是「同源或 CORS 明确放行」的，
        // 且 Tauri 自定义协议在 Windows 上走 http，加上抑制 CORP 限制更稳
        .header("Cross-Origin-Resource-Policy", "cross-origin")
        .header("Timing-Allow-Origin", "*")
        .header(header::CACHE_CONTROL, "no-store");

    if partial {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {}-{}/{}", start, end, total),
        );
    }

    builder
        .body(buf)
        .unwrap_or_else(|_| err_response(StatusCode::INTERNAL_SERVER_ERROR, "build failed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(name: &str, bytes: usize) -> PathBuf {
        let path = std::env::temp_dir().join(name);
        let mut f = File::create(&path).unwrap();
        f.write_all(&vec![7u8; bytes]).unwrap();
        path
    }

    fn request_for(path: &Path, range: Option<&str>) -> Request<Vec<u8>> {
        let uri = media_url(&path.to_string_lossy());
        let mut builder = Request::builder().method("GET").uri(uri);
        if let Some(r) = range {
            builder = builder.header(header::RANGE, r);
        }
        builder.body(Vec::new()).unwrap()
    }

    #[test]
    fn parses_range_forms() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=500-", 1000), Some((500, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=0-99999", 1000), Some((0, 999)));
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("garbage", 1000), None);
    }

    #[test]
    fn serves_partial_content_with_cors() {
        let path = temp_file("aurora_media_test_a.mp3", 4096);
        let resp = handle(&request_for(&path, Some("bytes=0-1023")));
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resp.body().len(), 1024);
        assert_eq!(
            resp.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 0-1023/4096"
        );
        assert_eq!(
            resp.headers().get(header::ACCEPT_RANGES).unwrap(),
            "bytes"
        );
        assert_eq!(
            resp.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(),
            "*"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn serves_full_body_without_range() {
        let path = temp_file("aurora_media_test_b.mp3", 2048);
        let resp = handle(&request_for(&path, None));
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.body().len(), 2048);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_unknown_extension_and_missing_file() {
        let path = temp_file("aurora_media_test_c.txt", 10);
        assert_eq!(handle(&request_for(&path, None)).status(), StatusCode::FORBIDDEN);
        let _ = std::fs::remove_file(&path);
        let missing = std::env::temp_dir().join("aurora_media_missing.mp3");
        assert_eq!(handle(&request_for(&missing, None)).status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn clamps_oversized_chunk_to_partial() {
        let path = temp_file("aurora_media_test_d.mp3", (MAX_CHUNK + 1024) as usize);
        let resp = handle(&request_for(&path, Some("bytes=0-")));
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resp.body().len() as u64, MAX_CHUNK);
        let _ = std::fs::remove_file(path);
    }
}
