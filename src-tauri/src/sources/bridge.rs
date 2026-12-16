//! 脚本执行桥：Rust 宿主的 `sources_http` / `sources_crypto` 命令，供沙箱 iframe 里的
//! `lx.request` 与 `lx.utils.*` 走 Rust 实现（避开 WebView CORS、统一 UA/超时）。
//!
//! 安全口径：
//! - `sources_http` 只放行 http/https；单次响应上限 8MB；超时钳制 60s。
//! - 只支持 GET/POST（洛雪脚本里的音乐接口都是这两种，够用）。
//! - 失败一律返回 Err 字符串（脚本侧 callback 收到 err），不 panic。

use std::io::Read;

use base64::Engine;
use serde_json::{json, Value};

const MAX_BODY: usize = 8 * 1024 * 1024;

/// 单次脚本 HTTP 请求（阻塞）。`opts` 结构同洛雪 `lx.request`：
/// `{ method, headers, body, form, timeout }`。
pub fn http_request(url: &str, opts: &Value) -> Result<Value, String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("只支持 http/https 链接".into());
    }
    let method = opts
        .get("method")
        .and_then(|v| v.as_str())
        .unwrap_or("get")
        .to_ascii_uppercase();
    let timeout_ms = opts
        .get("timeout")
        .and_then(|v| v.as_f64())
        .filter(|n| *n > 0.0)
        .map(|n| (n as u64).min(60_000))
        .unwrap_or(60_000);

    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_millis(timeout_ms))
        .connect_timeout(std::time::Duration::from_secs(10))
        .user_agent(crate::download::http::ua_pc())
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .map_err(|e| format!("请求初始化失败: {e}"))?;

    let mut rb = if method == "POST" { client.post(url) } else { client.get(url) };
    if let Some(headers) = opts.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in headers {
            if let Some(vs) = v.as_str() {
                rb = rb.header(k.as_str(), vs);
            }
        }
    }
    if let Some(form) = opts.get("form").and_then(|v| v.as_object()) {
        let pairs: Vec<(String, String)> = form
            .iter()
            .map(|(k, v)| {
                let vs = match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (k.clone(), vs)
            })
            .collect();
        rb = rb
            .form(&pairs)
            .header("Content-Type", "application/x-www-form-urlencoded");
    } else if let Some(body) = opts.get("body") {
        match body {
            Value::String(s) => rb = rb.body(s.clone()),
            other => rb = rb.body(other.to_string()).header("Content-Type", "application/json"),
        }
    } else if let Some(fd) = opts.get("formData").and_then(|v| v.as_object()) {
        // reqwest 未开 multipart feature：用 urlencoded 近似（洛雪脚本里常见的 formData
        // 多为简单的键值表单；文件上传场景极少，暂不支持）。
        let pairs: Vec<(String, String)> = fd
            .iter()
            .map(|(k, v)| {
                let vs = match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (k.clone(), vs)
            })
            .collect();
        rb = rb
            .form(&pairs)
            .header("Content-Type", "application/x-www-form-urlencoded");
    }

    let resp = rb.send().map_err(|e| format!("请求失败: {e}"))?;
    let status = resp.status().as_u16();
    let mut headers = serde_json::Map::new();
    for (k, v) in resp.headers() {
        if let Ok(s) = v.to_str() {
            headers.insert(k.as_str().to_string(), json!(s));
        }
    }
    let mut buf: Vec<u8> = Vec::new();
    resp.take((MAX_BODY + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取失败: {e}"))?;
    if buf.len() > MAX_BODY {
        return Err(format!("响应超过 {} 字节上限", MAX_BODY));
    }
    Ok(json!({
        "statusCode": status,
        "headers": headers,
        "bytes": buf.len(),
        "raw": String::from_utf8_lossy(&buf).to_string(),
    }))
}

/// `lx.utils` 的 Rust 实现。
/// - md5(str) -> hex
/// - aesEncrypt(data, mode, key, iv) -> base64；mode 仅 aes-128-cbc / aes-128-ecb（PKCS7）
/// - rsaEncrypt(data, keyPem) -> base64（RSA_NO_PADDING，左填充到模长）
/// - randomBytes(n) -> base64
/// - inflate(b64) -> utf8 字符串；deflate(utf8) -> base64
pub fn crypto_call(op: &str, args: &Value) -> Result<Value, String> {
    let s = |i: usize| args.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
    match op {
        "md5" => {
            use md5::{Digest, Md5};
            let mut h = Md5::new();
            h.update(s(0).as_bytes());
            Ok(json!(format!("{:x}", h.finalize())))
        }
        "aesEncrypt" => {
            use aes::cipher::generic_array::GenericArray;
            use aes::cipher::{BlockEncrypt, KeyInit};
            let data = s(0).into_bytes();
            let mode = s(1);
            let key = s(2).into_bytes();
            let iv = s(3).into_bytes();
            if key.len() != 16 {
                return Err(format!("AES key 长度非法（需要 16 字节，实际 {}）", key.len()));
            }
            let cipher = aes::Aes128::new_from_slice(&key).map_err(|e| format!("AES 初始化失败: {e}"))?;
            // PKCS7：补齐长度 = 16 - (len % 16)，正好是倍数时补满一整块
            let pad = 16 - (data.len() % 16);
            let mut buf = data.clone();
            buf.extend(std::iter::repeat(pad as u8).take(pad));
            match mode.as_str() {
                "aes-128-ecb" | "aes-128-ECB" => {
                    for chunk in buf.chunks_mut(16) {
                        let block = GenericArray::from_mut_slice(chunk);
                        cipher.encrypt_block(block);
                    }
                }
                "aes-128-cbc" | "aes-128-CBC" => {
                    if iv.len() != 16 {
                        return Err(format!("AES iv 长度非法（需要 16 字节，实际 {}）", iv.len()));
                    }
                    // 手写 CBC：prev = iv；每块先 XOR prev 再加密，prev = 密文块
                    let mut prev: [u8; 16] = [0u8; 16];
                    prev.copy_from_slice(&iv);
                    for chunk in buf.chunks_mut(16) {
                        for i in 0..16 {
                            chunk[i] ^= prev[i];
                        }
                        let block = GenericArray::from_mut_slice(chunk);
                        cipher.encrypt_block(block);
                        prev.copy_from_slice(chunk);
                    }
                }
                other => return Err(format!("不支持的 AES 模式: {other}")),
            }
            Ok(json!(base64::engine::general_purpose::STANDARD.encode(&buf)))
        }
        "rsaEncrypt" => {
            // RSA_NO_PADDING：c = m^e mod n，m 左填充到模长。公钥解析用自带的极简 PEM/SPKI 解析
            let data = s(0);
            let key_pem = s(1);
            rsa_encrypt_no_padding(data.as_bytes(), &key_pem)
        }
        "randomBytes" => {
            use ring::rand::SecureRandom;
            let n = args.get(0).and_then(|v| v.as_u64()).unwrap_or(16) as usize;
            let mut buf = vec![0u8; n.min(4096)];
            let rng = ring::rand::SystemRandom::new();
            rng.fill(&mut buf).map_err(|_| "随机数生成失败".to_string())?;
            Ok(json!(base64::engine::general_purpose::STANDARD.encode(&buf)))
        }
        "inflate" => {
            let raw = base64::engine::general_purpose::STANDARD
                .decode(s(0))
                .map_err(|_| "inflate: base64 解码失败".to_string())?;
            let mut out = String::new();
            flate2::read::ZlibDecoder::new(raw.as_slice())
                .read_to_string(&mut out)
                .map_err(|e| format!("inflate 失败: {e}"))?;
            Ok(json!(out))
        }
        "deflate" => {
            use std::io::Write;
            let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            enc.write_all(s(0).as_bytes())
                .map_err(|e| format!("deflate 失败: {e}"))?;
            let z = enc.finish().map_err(|e| format!("deflate 失败: {e}"))?;
            Ok(json!(base64::engine::general_purpose::STANDARD.encode(&z)))
        }
        other => Err(format!("未知工具: {other}")),
    }
}


// ---------------------------------------------------------------- RSA（无填充）

/// `lx.utils.crypto.rsaEncrypt(buffer, key)`：RSA_NO_PADDING，明文左填充到模长。
/// 只接受标准 `-----BEGIN PUBLIC KEY-----`（SPKI）或 `-----BEGIN RSA PUBLIC KEY-----`。
fn rsa_encrypt_no_padding(msg: &[u8], pem: &str) -> Result<Value, String> {
    use num_bigint::BigUint;
    let (n, e) = parse_rsa_public_key(pem)?;
    let size = ((n.bits() + 7) / 8) as usize;
    if msg.len() >= size {
        return Err("RSA 明文过长".into());
    }
    let m = BigUint::from_bytes_be(msg);
    let c = m.modpow(&e, &n).to_bytes_be();
    let mut out = vec![0u8; size - c.len()];
    out.extend_from_slice(&c);
    Ok(json!(base64::engine::general_purpose::STANDARD.encode(&out)))
}

fn b64_strip_pem(pem: &str) -> Result<Vec<u8>, String> {
    let body: String = pem
        .lines()
        .filter(|l| !l.starts_with("-----") && !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("");
    base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .map_err(|e| format!("PEM 解码失败: {e}"))
}

/// 取 DER 里的一个 TLV（返回 (tag, 内容, 读完位置)）
fn der_tlv(b: &[u8], pos: usize) -> Option<(u8, &[u8], usize)> {
    let tag = *b.get(pos)?;
    let first = *b.get(pos + 1)?;
    let (len, hdr) = if first < 0x80 {
        (first as usize, 2)
    } else {
        let n = (first & 0x7f) as usize;
        let mut l = 0usize;
        for i in 0..n {
            l = (l << 8) | *b.get(pos + 2 + i)? as usize;
        }
        (l, 2 + n)
    };
    let start = pos + hdr;
    let end = start + len;
    if end > b.len() {
        return None;
    }
    Some((tag, &b[start..end], end))
}

/// 极简 SPKI / PKCS#1 公钥解析：取 (n, e)。
fn parse_rsa_public_key(pem: &str) -> Result<(num_bigint::BigUint, num_bigint::BigUint), String> {
    use num_bigint::BigUint;
    let der = b64_strip_pem(pem)?;
    // SPKI: SEQ { SEQ{algo} BITSTRING{ SEQ{INT n, INT e} } }
    let (tag, seq, _) = der_tlv(&der, 0).ok_or_else(|| "公钥格式非法".to_string())?;
    if tag != 0x30 {
        return Err("公钥格式非法".into());
    }
    let (_, _algo, mut pos) = der_tlv(seq, 0).ok_or_else(|| "公钥格式非法".to_string())?;
    // 尝试 BITSTRING；若不是（PKCS#1 直接是两个 INT），回退到把 seq 当 RSAPublicKey
    if let Some((t, bits, _)) = der_tlv(seq, pos) {
        if t == 0x03 {
            // BITSTRING: 第一个字节是 unused bits
            let inner = &bits[1..];
            if let Some((t2, keyseq, _)) = der_tlv(inner, 0) {
                if t2 == 0x30 {
                    return ints_from_key_seq(keyseq).map_err(|e| e);
                }
            }
        }
    }
    // PKCS#1：seq 的第一个元素是 INT（不是 SEQ）——重新从 seq 起点读两个 INT
    let mut p = 0usize;
    let mut n = None;
    let mut e = None;
    while let Some((t, v, next)) = der_tlv(seq, p) {
        if t == 0x02 {
            if n.is_none() {
                n = Some(BigUint::from_bytes_be(v));
            } else {
                e = Some(BigUint::from_bytes_be(v));
                break;
            }
        }
        p = next;
    }
    Ok((n.ok_or_else(|| "公钥缺少模数".to_string())?, e.ok_or_else(|| "公钥缺少指数".to_string())?))
}

fn ints_from_key_seq(keyseq: &[u8]) -> Result<(num_bigint::BigUint, num_bigint::BigUint), String> {
    use num_bigint::BigUint;
    let (_, n, p1) = der_tlv(keyseq, 0).ok_or_else(|| "公钥缺少模数".to_string())?;
    let (_, e, _) = der_tlv(keyseq, p1).ok_or_else(|| "公钥缺少指数".to_string())?;
    Ok((BigUint::from_bytes_be(n), BigUint::from_bytes_be(e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_known() {
        assert_eq!(crypto_call("md5", &json!(["abc"])).unwrap(), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn aes_ecb_shape() {
        let out = crypto_call("aesEncrypt", &json!(["hello", "aes-128-ecb", "0123456789abcdef", ""])).unwrap();
        let s = out.as_str().unwrap();
        let raw = base64::engine::general_purpose::STANDARD.decode(s).unwrap();
        assert_eq!(raw.len() % 16, 0);
        assert!(raw.len() >= 16);
    }

    #[test]
    fn deflate_roundtrip() {
        let z = crypto_call("deflate", &json!(["中文 abc"])).unwrap();
        let back = crypto_call("inflate", &json!([z.as_str().unwrap()])).unwrap();
        assert_eq!(back, "中文 abc");
    }
}
