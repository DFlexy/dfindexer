// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Resolução de links protegidos, redirecionadores e payloads codificados até o magnet
//! (porte de `utils/parsing/links.py`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aes::cipher::{BlockDecrypt, KeyInit};
use md5::{Digest, Md5};
use reqwest::header::{HeaderMap, HeaderValue, LOCATION};
use reqwest::Method;
use scraper::Html;
use serde_json::Value;
use tokio::sync::Semaphore;

use crate::cache::store::RedisStore;
use crate::http::urls::{quote, url_hash, urljoin};
use crate::parsing::dom::{self, attr, select, select_one};
use crate::parsing::release_year::py_str;
use crate::re;
use crate::text::pyre::{find_all, found, html_unescape, search, unquote, unquote_plus, Regex};

const MIN_DELAY_BETWEEN_REQUESTS: Duration = Duration::from_millis(200);
const MAX_DOMAIN_ENTRIES: usize = 200;
const MAX_CONCURRENT_REQUESTS: usize = 5;
const MEMORY_MAX: usize = 5000;

const DEFAULT_HEADERS: [(&str, &str); 6] = [
    (
        "User-Agent",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
    ),
    ("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,*/*;q=0.8"),
    ("Accept-Language", "pt-BR,pt;q=0.9,en-US;q=0.8,en;q=0.7"),
    ("Accept-Encoding", "gzip, deflate"),
    ("Connection", "keep-alive"),
    ("Upgrade-Insecure-Requests", "1"),
];

const PROTECTED_PATTERNS: [&str; 10] =
    ["go.php", "get.php", "links.php", "videosad.net", "?go=", "&go=", "seuvideo.xyz", "protlink", "encurtador", "encurta"];

fn magnet_full() -> &'static Regex {
    re!(r#"magnet:\?[^"'\s<>]+"#)
}

fn magnet_quoted() -> &'static Regex {
    re!(r#"magnet:\?[^"'\s\)]+"#)
}

fn js_redirect_patterns() -> [&'static Regex; 5] {
    [
        re!(r#"(?i)location\.replace\(["']([^"']+)["']\)"#),
        re!(r#"(?i)location\.replace\(["']((?:[^"'\\]|\\.)+)["']\)"#),
        re!(r#"(?i)location\.href\s*=\s*["']([^"']+)["']"#),
        re!(r#"(?i)location\.href\s*=\s*["']((?:[^"'\\]|\\.)+)["']\)"#),
        re!(r#"(?i)window\.location\s*=\s*["']([^"']+)["']"#),
    ]
}

fn js_magnet_patterns() -> [&'static Regex; 7] {
    [
        re!(r#"(?is)window\.location\s*=\s*["'](magnet:[^"']+)["']"#),
        re!(r#"(?is)location\.href\s*=\s*["'](magnet:[^"']+)["']"#),
        re!(r#"(?is)window\.open\(["'](magnet:[^"']+)["']"#),
        re!(r#"(?is)redirect.*?["'](magnet:[^"']+)["']"#),
        re!(r#"(?is)location\s*=\s*["'](magnet:[^"']+)["']"#),
        re!(r#"(?is)["'](magnet:\?[^"']+)["']"#),
        re!(r#"(?is)decodeURIComponent\(["']([^"']+)["']\)"#),
    ]
}

fn js_raw_magnet_patterns() -> [&'static Regex; 3] {
    [
        re!(r#"(?is)window\.location\s*=\s*["'](magnet:\?[^"']+)["']"#),
        re!(r#"(?is)location\.href\s*=\s*["'](magnet:\?[^"']+)["']"#),
        re!(r#"(?is)["'](magnet:\?[^"']+)["']"#),
    ]
}

// ---------------------------------------------------------------------------------------------
// Equivalentes de urllib.parse / base64 / codecs com a mesma tolerância do Python
// ---------------------------------------------------------------------------------------------

/// Partes de `urllib.parse.urlparse`.
struct UrlParts<'a> {
    scheme: String,
    path: &'a str,
    query: &'a str,
}

fn urlparse(url: &str) -> UrlParts<'_> {
    let mut rest = url;
    let mut scheme = String::new();
    if let Some(i) = url.find(':') {
        let candidate = &url[..i];
        if i > 0
            && candidate.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && candidate.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            scheme = candidate.to_lowercase();
            rest = &url[i + 1..];
        }
    }
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        rest = &after[end..];
    }
    if let Some(i) = rest.find('#') {
        rest = &rest[..i];
    }
    let (mut path, query) = match rest.find('?') {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, ""),
    };
    // urlparse separa os ";params" do último segmento do caminho
    let from = path.rfind('/').unwrap_or(0);
    if let Some(i) = path[from..].find(';') {
        path = &path[..from + i];
    }
    UrlParts { scheme, path, query }
}

/// `urllib.parse.parse_qs`: pares sem `=` e valores vazios são descartados.
fn parse_qs(query: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for piece in query.split('&') {
        let Some((k, v)) = piece.split_once('=') else { continue };
        let value = unquote_plus(v);
        if value.is_empty() {
            continue;
        }
        let key = unquote_plus(k);
        match out.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, values)) => values.push(value),
            None => out.push((key, vec![value])),
        }
    }
    out
}

fn query_param(url: &str, name: &str) -> Option<String> {
    parse_qs(urlparse(url).query).into_iter().find(|(k, _)| k == name).and_then(|(_, v)| v.into_iter().next())
}

fn pad_b64(s: &str) -> String {
    let rem = s.chars().count() % 4;
    if rem == 0 {
        s.to_string()
    } else {
        format!("{s}{}", "=".repeat(4 - rem))
    }
}

fn b64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// `base64.b64decode(s)` (modo não estrito): caracteres fora do alfabeto são ignorados e a
/// leitura para no padding completo.
fn b64decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut quad_pos = 0u8;
    let mut left: u32 = 0;
    let mut pads = 0u8;
    for &c in s.as_bytes() {
        if c == b'=' {
            if quad_pos >= 2 {
                pads += 1;
                if quad_pos + pads >= 4 {
                    return Some(out);
                }
            }
            continue;
        }
        let Some(v) = b64_value(c) else { continue };
        match quad_pos {
            0 => {
                left = u32::from(v);
                quad_pos = 1;
            }
            1 => {
                out.push(((left << 2) | (u32::from(v) >> 4)) as u8);
                left = u32::from(v) & 0x0f;
                quad_pos = 2;
            }
            2 => {
                out.push(((left << 4) | (u32::from(v) >> 2)) as u8);
                left = u32::from(v) & 0x03;
                quad_pos = 3;
            }
            _ => {
                out.push(((left << 6) | u32::from(v)) as u8);
                quad_pos = 0;
            }
        }
    }
    (quad_pos == 0).then_some(out)
}

fn latin1(data: &[u8]) -> String {
    data.iter().map(|&b| b as char).collect()
}

fn rot13(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'a'..='z' => (((c as u8 - b'a') + 13) % 26 + b'a') as char,
            'A'..='Z' => (((c as u8 - b'A') + 13) % 26 + b'A') as char,
            _ => c,
        })
        .collect()
}

fn reversed(text: &str) -> String {
    text.chars().rev().collect()
}

fn url_safe_to_std(text: &str) -> String {
    text.replace('-', "+").replace('_', "/")
}

/// `max(items, key=len)`: o primeiro mais longo.
fn longest(items: impl IntoIterator<Item = String>) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for item in items {
        let len = item.chars().count();
        if best.as_ref().map_or(true, |(l, _)| len > *l) {
            best = Some((len, item));
        }
    }
    best.map(|(_, s)| s)
}

fn starts_with_ci(text: &str, prefixes: &[&str]) -> bool {
    let lower = text.to_lowercase();
    prefixes.iter().any(|p| lower.starts_with(p))
}

// ---------------------------------------------------------------------------------------------
// Decodificação offline
// ---------------------------------------------------------------------------------------------

fn try_b64_decode_magnet(value: &str) -> Option<String> {
    for candidate in [value.to_string(), url_safe_to_std(value)] {
        let Some(bytes) = b64decode(&pad_b64(&candidate)) else { continue };
        if let Ok(text) = String::from_utf8(bytes) {
            if text.starts_with("magnet:") {
                return Some(text);
            }
        }
    }
    None
}

fn unescape_js_string(s: &str) -> String {
    s.replace("\\/", "/").replace("\\\"", "\"").replace("\\'", "'").replace("\\\\", "\\")
}

pub fn is_go_php_link(href: &str) -> bool {
    if href.is_empty() {
        return false;
    }
    let path = urlparse(href.trim()).path.to_lowercase();
    path.ends_with("go.php") || path.contains("/go.php")
}

pub fn is_redirect_chain_link(href: &str) -> bool {
    let lower = href.to_lowercase();
    ["redirectad.net", "enviar.php", "receber.php", "recebi.php"].iter().any(|x| lower.contains(x))
}

fn is_direct_id_magnet_link(href: &str) -> bool {
    if href.is_empty() {
        return false;
    }
    let Some(id) = query_param(&html_unescape(href.trim()), "id") else { return false };
    let id = unquote(id.trim());
    !id.is_empty() && url_safe_to_std(&id).starts_with("bWFnbmV0Oj")
}

fn is_offline_decodable_link(href: &str) -> bool {
    if href.is_empty() || is_go_php_link(href) {
        return false;
    }
    let lower = href.to_lowercase();
    if lower.contains("get.php") && lower.contains("id=") {
        return true;
    }
    is_direct_id_magnet_link(href)
}

fn is_embedded_go_payload_link(href: &str) -> bool {
    if href.is_empty() {
        return false;
    }
    query_param(&html_unescape(href.trim()), "go").is_some_and(|g| g.contains(".p1."))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn decode_embedded_go_payload_link(href: &str) -> Option<String> {
    let go = query_param(&html_unescape(href.trim()), "go")?;
    let (_, payload) = go.split_once(".p1.")?;
    let payload = payload.trim();
    if payload.is_empty() {
        return None;
    }
    let mut data = None;
    for candidate in [payload.to_string(), url_safe_to_std(payload)] {
        let Some(raw) = b64decode(&pad_b64(&candidate)) else { continue };
        let Ok(text) = String::from_utf8(raw) else { continue };
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            data = Some(value);
            break;
        }
    }
    let data = data?;
    let obj = data.as_object()?;
    if let Some(Value::String(u)) = obj.get("u") {
        if u.trim().to_lowercase().starts_with("magnet:") {
            return Some(u.trim().to_string());
        }
    }
    let field = |key: &str| obj.get(key).filter(|v| truthy(v)).map(py_str).unwrap_or_default();
    let mut info_hash = field("m").trim().to_lowercase();
    if !found(re!(r"^[0-9a-f]{32,64}$"), &info_hash) {
        return None;
    }
    info_hash.truncate(40);
    let title = field("t").trim().to_string();
    let mut params = vec![format!("xt=urn:btih:{info_hash}")];
    if !title.is_empty() {
        params.push(format!("dn={}", quote(&title, "/")));
    }
    Some(format!("magnet:?{}", params.join("&")))
}

fn b64url_text(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    b64decode(&pad_b64(&url_safe_to_std(value))).map(|raw| latin1(&raw)).unwrap_or_default()
}

fn magnet_in_text(text: &str) -> Option<String> {
    if text.is_empty() || !text.to_lowercase().contains("magnet:") {
        return None;
    }
    let m = magnet_full().find(text).ok().flatten()?;
    Some(html_unescape(m.as_str()).replace("&amp;", "&"))
}

fn unshuffle_string(shuffled: &str) -> String {
    let chars: Vec<char> = shuffled.chars().collect();
    let length = chars.len();
    let mut original = String::with_capacity(shuffled.len());
    let mut used = vec![false; length];
    let mut index = 0;
    for _ in 0..length {
        while used[index] {
            index = (index + 1) % length;
        }
        used[index] = true;
        original.push(chars[index]);
        index = (index + 3) % length;
    }
    original
}

fn decode_hidden_payload(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let raw = html_unescape(&unquote(value)).trim().to_string();
    if raw.to_lowercase().starts_with("magnet:") {
        return Some(magnet_in_text(&raw).unwrap_or(raw));
    }
    if raw.chars().count() < 24 {
        return None;
    }
    let b64 = b64url_text(&raw);
    let unshuffled = unshuffle_string(&raw);
    let b64_unshuffled = if b64.is_empty() { String::new() } else { unshuffle_string(&b64) };
    let unshuffled_b64 = if unshuffled.is_empty() { String::new() } else { b64url_text(&unshuffled) };
    [b64, b64_unshuffled, unshuffled, unshuffled_b64].iter().find_map(|t| magnet_in_text(t))
}

fn link_payloads(href: &str) -> Vec<String> {
    let unescaped = html_unescape(href.trim());
    let parts = urlparse(&unescaped);
    if !matches!(parts.scheme.as_str(), "http" | "https" | "") {
        return Vec::new();
    }
    parse_qs(parts.query).into_iter().flat_map(|(_, v)| v).collect()
}

fn looks_like_opaque_token(value: &str) -> bool {
    let len = value.chars().count();
    if len < 40 {
        return false;
    }
    let compact = value.chars().filter(char::is_ascii_alphanumeric).count();
    compact >= 40 && compact as f64 / len as f64 >= 0.85
}

fn is_opaque_download_link(href: &str) -> bool {
    if href.is_empty() || href.starts_with("magnet:") {
        return false;
    }
    let scheme = urlparse(&html_unescape(href.trim())).scheme;
    if scheme != "http" && scheme != "https" {
        return false;
    }
    link_payloads(href).iter().any(|v| looks_like_opaque_token(v))
}

fn decode_any_payload<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Option<String> {
    for value in values {
        let value = value.as_ref();
        if value.is_empty() {
            continue;
        }
        let text = html_unescape(value).trim().to_string();
        if let Some(m) = decode_hidden_payload(&text).filter(|m| m.starts_with("magnet:")) {
            return Some(m);
        }
        if starts_with_ci(&text, &["http://", "https://"]) {
            for piece in link_payloads(&text) {
                if let Some(m) = decode_hidden_payload(&piece).filter(|m| m.starts_with("magnet:")) {
                    return Some(m);
                }
            }
        }
    }
    None
}

pub fn is_protected_link(href: &str) -> bool {
    if href.is_empty() {
        return false;
    }
    if is_embedded_go_payload_link(href) || is_offline_decodable_link(href) || is_opaque_download_link(href) {
        return true;
    }
    let lower = href.to_lowercase();
    PROTECTED_PATTERNS.iter().any(|p| lower.contains(p))
}

fn pkcs7_unpad(data: Vec<u8>) -> Vec<u8> {
    let Some(&pad) = data.last() else { return data };
    let pad_len = usize::from(pad);
    if !(1..=16).contains(&pad_len) || pad_len > data.len() || data[data.len() - pad_len..].iter().any(|&b| b != pad) {
        return data;
    }
    data[..data.len() - pad_len].to_vec()
}

fn bytes_to_magnet(data: &[u8]) -> Option<String> {
    if data.is_empty() {
        return None;
    }
    if let Ok(text) = std::str::from_utf8(data) {
        if text.starts_with("magnet:") {
            return Some(text.to_string());
        }
    }
    if data.starts_with(b"magnet:") {
        return Some(latin1(data));
    }
    let lossy: String = data.utf8_chunks().map(|c| c.valid()).collect();
    magnet_full().find(&lossy).ok().flatten().map(|m| m.as_str().to_string())
}

fn aes_decrypt_blocks(key: &[u8], data: &[u8], iv: Option<&[u8]>) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 {
        return None;
    }
    macro_rules! run {
        ($cipher:ty) => {{
            let cipher = <$cipher>::new_from_slice(key).ok()?;
            let mut out = Vec::with_capacity(data.len());
            let mut prev: Vec<u8> = iv.map(<[u8]>::to_vec).unwrap_or_default();
            for chunk in data.chunks(16) {
                let mut block = aes::Block::clone_from_slice(chunk);
                cipher.decrypt_block(&mut block);
                if iv.is_some() {
                    for (b, p) in block.iter_mut().zip(&prev) {
                        *b ^= p;
                    }
                    prev = chunk.to_vec();
                }
                out.extend_from_slice(&block);
            }
            Some(out)
        }};
    }
    match key.len() {
        16 => run!(aes::Aes128),
        24 => run!(aes::Aes192),
        32 => run!(aes::Aes256),
        _ => None,
    }
}

fn try_aes_decrypt_magnet(ciphertext: &[u8], key_source: &str) -> Option<String> {
    if ciphertext.is_empty() || key_source.is_empty() {
        return None;
    }
    let raw = key_source.as_bytes();
    let padded = |n: usize| {
        let mut k = raw.to_vec();
        k.resize(n.max(k.len()), 0);
        k.truncate(n);
        k
    };
    let keys = [padded(16), padded(32), Md5::digest(raw).to_vec()];
    for key in keys {
        if ciphertext.len() > 16 {
            let (iv, ct) = ciphertext.split_at(16);
            if let Some(m) = aes_decrypt_blocks(&key, ct, Some(iv)).map(pkcs7_unpad).and_then(|p| bytes_to_magnet(&p)) {
                return Some(m);
            }
        }
        if let Some(m) = aes_decrypt_blocks(&key, ciphertext, None).map(pkcs7_unpad).and_then(|p| bytes_to_magnet(&p)) {
            return Some(m);
        }
    }
    None
}

fn inflate_raw(data: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = flate2::Decompress::new(false);
    let mut out = Vec::with_capacity(data.len() * 4);
    loop {
        out.reserve(64 * 1024);
        let before_in = decoder.total_in();
        let status = decoder
            .decompress_vec(&data[decoder.total_in() as usize..], &mut out, flate2::FlushDecompress::Finish)
            .ok()?;
        match status {
            flate2::Status::StreamEnd => return Some(out),
            _ if decoder.total_in() as usize >= data.len() && decoder.total_in() == before_in => return None,
            _ if out.len() > 16 * 1024 * 1024 => return None,
            _ => {}
        }
    }
}

fn decode_id_param(id_param: &str, rastrear: Option<&str>) -> Option<String> {
    if id_param.is_empty() {
        return None;
    }
    let mut variants: Vec<String> = Vec::new();
    let unquoted = unquote(id_param);
    for value in [id_param.to_string(), unquoted.clone(), rot13(id_param), reversed(id_param), reversed(&unquoted)] {
        let value = value.trim().to_string();
        if !value.is_empty() && !variants.contains(&value) {
            variants.push(value);
        }
    }
    if let Some(m) = variants.iter().find_map(|v| try_b64_decode_magnet(v)) {
        return Some(m);
    }
    for value in &variants {
        for candidate in [value.clone(), url_safe_to_std(value)] {
            let Some(decoded) = b64decode(&pad_b64(&candidate)) else { continue };
            if let Some(m) = bytes_to_magnet(&decoded) {
                return Some(m);
            }
            if let Some(m) = inflate_raw(&decoded).and_then(|i| bytes_to_magnet(&i)) {
                return Some(m);
            }
            if let Some(key) = rastrear.filter(|r| !r.is_empty()) {
                if let Some(m) = try_aes_decrypt_magnet(&decoded, key) {
                    return Some(m);
                }
                let key = key.as_bytes();
                let xored: Vec<u8> = decoded.iter().enumerate().map(|(i, b)| b ^ key[i % key.len()]).collect();
                if let Some(m) = bytes_to_magnet(&xored) {
                    return Some(m);
                }
            }
        }
    }
    None
}

fn decode_redirect_chain_id(url: &str) -> Option<String> {
    let id = query_param(&html_unescape(url), "id")?;
    let id = unquote(id.trim());
    if id.is_empty() {
        return None;
    }
    try_b64_decode_magnet(&reversed(&id))
}

fn decode_ad_link(ad_link: &str) -> Option<String> {
    if ad_link.is_empty() {
        return None;
    }
    let unescaped = html_unescape(ad_link);
    let params = parse_qs(urlparse(&unescaped).query);
    let first = |name: &str| params.iter().find(|(k, _)| k == name).and_then(|(_, v)| v.first().cloned());
    let id = unquote(first("id")?.trim());
    if id.is_empty() {
        return None;
    }
    let rastrear = first("rastrear").map(|r| r.trim().to_string());
    decode_id_param(&id, rastrear.as_deref())
}

pub fn decode_data_u(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let mut variants = vec![value.to_string()];
    let uq = unquote(value);
    let he = html_unescape(value);
    let uq_he = unquote(&he);
    for v in [uq, he, uq_he] {
        if !variants.contains(&v) {
            variants.push(v);
        }
    }
    for raw in variants {
        let unshuffled = unshuffle_string(&raw);
        if unshuffled.is_empty() {
            continue;
        }
        if unshuffled.contains("magnet:") {
            return Some(magnet_full().find(&unshuffled).ok().flatten().map_or(unshuffled.clone(), |m| m.as_str().to_string()));
        }
        if starts_with_ci(&unshuffled, &["http://", "https://"]) {
            return Some(unshuffled);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// HTML das páginas intermediárias
// ---------------------------------------------------------------------------------------------

fn extract_magnet_from_html(doc: &Html, html: &str) -> Option<String> {
    let root = doc.root_element();
    for a in select(root, r#"a[href^="magnet:"], a[href*="magnet:"]"#) {
        let href = attr(a, "href");
        if href.starts_with("magnet:") {
            return Some(href.to_string());
        }
    }
    for meta in select(root, r#"meta[http-equiv="refresh"]"#) {
        let content = attr(meta, "content");
        if content.contains("magnet:") {
            if let Some(m) = magnet_quoted().find(content).ok().flatten() {
                let mut magnet = m.as_str().to_string();
                if let Some(ext) = re!(r#"magnet:\?[^"']+"#).find(&content[m.start()..]).ok().flatten() {
                    if ext.as_str().chars().count() > magnet.chars().count() {
                        magnet = ext.as_str().to_string();
                    }
                }
                return Some(magnet);
            }
        }
    }
    for script in select(root, "script") {
        let text = dom::string(script).unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        for pattern in js_magnet_patterns() {
            if let Some(caps) = search(pattern, &text) {
                let mut potential = caps.get(1).map_or("", |m| m.as_str()).to_string();
                if !potential.starts_with("magnet:") {
                    potential = unquote(&potential);
                }
                if potential.starts_with("magnet:") {
                    return Some(potential);
                }
            }
        }
        if text.contains("magnet:") {
            let matches = magnet_quoted().find_iter(&text).filter_map(Result::ok).map(|m| m.as_str().to_string());
            if let Some(m) = longest(matches) {
                return Some(m);
            }
        }
    }
    for pattern in js_raw_magnet_patterns() {
        let matches = find_all(pattern, html).map(|c| c.get(1).map_or("", |m| m.as_str()).to_string());
        if let Some(m) = longest(matches) {
            return Some(m);
        }
    }
    const DATA_ATTRS: [&str; 5] = ["data-download", "data-link", "data-magnet", "data-url", "data-u"];
    for el in select(root, "[data-download], [data-link], [data-magnet], [data-url], [data-u]") {
        for name in DATA_ATTRS {
            let value = attr(el, name);
            if value.is_empty() {
                continue;
            }
            if value.starts_with("magnet:") {
                return Some(value.to_string());
            }
            let decoded = if name == "data-u" { decode_data_u(value) } else { try_b64_decode_magnet(value) };
            if decoded.is_some() {
                return decoded;
            }
        }
    }
    magnet_full().find(html).ok().flatten().map(|m| m.as_str().to_string())
}

fn find_redirect_in_html(doc: &Html, html: &str, current_url: &str) -> Option<String> {
    let root = doc.root_element();
    for a in select(
        root,
        r#"a[id*="redirect"], a[id*="Redirect"], a[href*="receber.php"], a[href*="redirecionando"]"#,
    ) {
        let href = attr(a, "href");
        if !href.is_empty()
            && (href.contains("receber.php") || href.to_lowercase().contains("redirecionando") || href.contains("recebi.php"))
        {
            return Some(href.to_string());
        }
    }
    for meta in select(root, r#"meta[http-equiv="refresh"], meta[http-equiv="Refresh"]"#) {
        if let Some(caps) = search(re!(r"(?i)url\s*=\s*([^;]+)"), attr(meta, "content")) {
            return Some(caps.get(1).map_or("", |m| m.as_str()).trim().to_string());
        }
    }
    for script in select(root, "script") {
        let text = dom::string(script).unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        for pattern in js_redirect_patterns() {
            if let Some(caps) = search(pattern, &text) {
                return Some(unescape_js_string(caps.get(1).map_or("", |m| m.as_str())));
            }
        }
    }
    if let Some(caps) = search(re!(r#"(?i)location\.replace\(["']((?:[^"'\\]|\\.)+)["']\)"#), html) {
        return Some(unescape_js_string(caps.get(1).map_or("", |m| m.as_str())));
    }
    if let Some(caps) = search(re!(r#"(?i)href=["'](https?://[^"']*(?:receber|recebi|link)\.php[^"']*)["']"#), html) {
        return Some(caps.get(1).map_or("", |m| m.as_str()).to_string());
    }
    let is_systemads = is_go_php_link(current_url) || current_url.contains("get.php") || current_url.contains("seuvideo.xyz");
    if is_systemads {
        const TEXTS: [&str; 9] =
            ["continuar", "clique aqui", "aguarde", "ir para", "acessar", "download", "magnet", "get link", "obter"];
        for a in select(root, "a[href]") {
            let href = attr(a, "href").trim();
            if href.is_empty() || href.starts_with('#') || href.starts_with("javascript:") {
                continue;
            }
            let lower = href.to_lowercase();
            let text = dom::text(a).trim().to_lowercase();
            if ["get.php", "receber", "recebi", "link.php", "go.php", "seuvideo.xyz"].iter().any(|p| lower.contains(p))
                || TEXTS.iter().any(|t| text.contains(t))
            {
                return Some(href.to_string());
            }
        }
        if let Some(caps) = search(re!(r#"(?i)href=["'](https?://[^"']*get\.php[^"']*)["']"#), html) {
            return Some(caps.get(1).map_or("", |m| m.as_str()).to_string());
        }
    }
    None
}

fn payloads_from_gate_html(doc: &Html, html: &str, page_url: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !page_url.is_empty() {
        out.push(page_url.to_string());
    }
    if let Some(body) = select_one(doc.root_element(), "body") {
        let data_id = attr(body, "data-id");
        if !data_id.is_empty() {
            out.push(data_id.to_string());
        }
    }
    for input in select(doc.root_element(), "form input[name]") {
        let value = attr(input, "value");
        if looks_like_opaque_token(value) {
            out.push(value.to_string());
        }
    }
    out.extend(find_all(re!(r#"["']([A-Za-z0-9+/=_-]{40,})["']"#), html).take(12).map(|c| c.get(1).map_or("", |m| m.as_str()).to_string()));
    out
}

/// Formulário que a página enviaria sozinha: (método, ação, campos).
fn auto_submit_form(doc: &Html, current_url: &str) -> Option<(Method, String, Vec<(String, String)>)> {
    let form = select_one(doc.root_element(), "form[action]")?;
    let action = urljoin(current_url, &html_unescape(attr(form, "action")));
    let mut fields: Vec<(String, String)> = Vec::new();
    for input in select(form, "input[name]") {
        let name = attr(input, "name");
        if name.is_empty() {
            continue;
        }
        let value = attr(input, "value").to_string();
        match fields.iter_mut().find(|(k, _)| k == name) {
            Some(existing) => existing.1 = value,
            None => fields.push((name.to_string(), value)),
        }
    }
    if action.is_empty() || fields.is_empty() {
        return None;
    }
    let method = if attr(form, "method").eq_ignore_ascii_case("post") { Method::POST } else { Method::GET };
    Some((method, action, fields))
}

fn skip_redirect(link: &str) -> bool {
    found(re!(r"/[^/]+-[^/]+-[^/]+/"), link) || found(re!(r"/[^/?]+\.html?$"), link)
}

// ---------------------------------------------------------------------------------------------
// Resolução com requisições
// ---------------------------------------------------------------------------------------------

struct Fetched {
    status: u16,
    location: String,
    url: String,
    body: String,
}

/// Resolve links protegidos até o magnet. Compartilhado por todas as buscas.
pub struct LinkResolver {
    /// Cliente sem seguir redirecionamentos (`allow_redirects=False`).
    nofollow: reqwest::Client,
    /// Cliente que segue redirecionamentos (só para o t.co lento).
    follow: reqwest::Client,
    redis: RedisStore,
    ttl: u64,
    memory: Mutex<HashMap<String, String>>,
    last_request: Mutex<HashMap<String, Instant>>,
    semaphore: Semaphore,
}

type BoxFut<'a> = Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>>;

impl LinkResolver {
    pub fn new(nofollow: reqwest::Client, follow: reqwest::Client, redis: RedisStore, ttl: u64) -> Self {
        Self {
            nofollow,
            follow,
            redis,
            ttl,
            memory: Mutex::new(HashMap::new()),
            last_request: Mutex::new(HashMap::new()),
            semaphore: Semaphore::new(MAX_CONCURRENT_REQUESTS),
        }
    }

    fn key(url: &str) -> String {
        format!("link:protected:{}", url_hash(url))
    }

    async fn cache_result(&self, url: &str, magnet: &str) {
        if self.redis.is_configured() {
            self.redis.set_ex(&Self::key(url), self.ttl, magnet).await;
        } else if let Ok(mut memory) = self.memory.lock() {
            if memory.len() >= MEMORY_MAX {
                memory.clear();
            }
            memory.insert(url.to_string(), magnet.to_string());
        }
    }

    async fn cached(&self, url: &str) -> Option<String> {
        if self.redis.is_configured() {
            self.redis.get_string(&Self::key(url)).await
        } else {
            self.memory.lock().ok()?.get(url).cloned()
        }
    }

    async fn rate_limit(&self, domain: &str) {
        let delay = {
            let Ok(mut last) = self.last_request.lock() else { return };
            let now = Instant::now();
            let delay = last
                .get(domain)
                .map_or(Duration::ZERO, |t| MIN_DELAY_BETWEEN_REQUESTS.saturating_sub(now.saturating_duration_since(*t)));
            last.insert(domain.to_string(), now + delay);
            if last.len() > MAX_DOMAIN_ENTRIES {
                if let Some(oldest) = last.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone()) {
                    last.remove(&oldest);
                }
            }
            delay
        };
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }

    fn headers(referer: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in DEFAULT_HEADERS {
            if let Ok(v) = HeaderValue::from_str(value) {
                headers.insert(name, v);
            }
        }
        if let Ok(v) = HeaderValue::from_str(referer) {
            headers.insert("Referer", v);
        }
        headers
    }

    async fn request(
        &self,
        client: &reqwest::Client,
        method: Method,
        url: &str,
        form: Option<&[(String, String)]>,
        referer: &str,
        timeout: Duration,
    ) -> Result<Fetched, reqwest::Error> {
        let mut request = client.request(method.clone(), url).headers(Self::headers(referer)).timeout(timeout);
        // Como o Python: campos só vão no corpo de um POST (num GET são descartados)
        if let Some(fields) = form {
            request = request.form(fields);
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        let location = response.headers().get(LOCATION).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let final_url = response.url().to_string();
        let body = if status == 200 { response.text().await.unwrap_or_default() } else { String::new() };
        Ok(Fetched { status, location, url: final_url, body })
    }

    /// Porta de entrada: link da página → magnet (ou `None`).
    pub async fn resolve(&self, href: &str, base_url: &str) -> Option<String> {
        self.resolve_protected(href.to_string(), base_url.to_string()).await
    }

    fn resolve_protected(&self, protlink_url: String, base_url: String) -> BoxFut<'_> {
        Box::pin(async move {
            let mut url = protlink_url;
            if !url.is_empty() && !base_url.is_empty() && urlparse(url.trim()).scheme.is_empty() {
                url = urljoin(&base_url, &url);
            }
            if let Some(cached) = self.cached(&url).await {
                return Some(cached);
            }
            if is_embedded_go_payload_link(&url) {
                if let Some(m) = decode_embedded_go_payload_link(&url) {
                    self.cache_result(&url, &m).await;
                    return Some(m);
                }
                tracing::debug!("Falha ao decodificar go payload embutido: {}", head(&url, 100));
            }
            if is_go_php_link(&url) {
                return self.resolve_go_php(url, base_url).await;
            }
            if is_redirect_chain_link(&url) {
                let decoded = decode_redirect_chain_id(&url);
                if let Some(m) = &decoded {
                    self.cache_result(&url, m).await;
                }
                return decoded;
            }
            if is_offline_decodable_link(&url) {
                if let Some(m) = decode_ad_link(&url) {
                    self.cache_result(&url, &m).await;
                    return Some(m);
                }
                tracing::debug!("Falha ao decodificar get.php offline, tentando via HTTP: {}", head(&url, 100));
            }
            if is_opaque_download_link(&url) && !is_offline_decodable_link(&url) {
                let _permit = self.semaphore.acquire().await.ok()?;
                let decoded = self.resolve_download_gate(&url, &base_url).await;
                if let Some(m) = &decoded {
                    self.cache_result(&url, m).await;
                }
                return decoded;
            }
            self.follow_redirects(&url, &base_url).await
        })
    }

    async fn follow_redirects(&self, protlink_url: &str, base_url: &str) -> Option<String> {
        let mut redirect_count = 0;
        {
            let _permit = self.semaphore.acquire().await.ok()?;
            let mut current = protlink_url.to_string();
            while redirect_count < 10 {
                let domain = url::Url::parse(&current)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_else(|| "unknown".into());
                self.rate_limit(&domain).await;
                let is_tco = current.contains("t.co");
                let timeout = Duration::from_secs(if is_tco { 10 } else { 5 });
                let referer = if redirect_count == 0 { base_url.to_string() } else { current.clone() };

                let response = match self.request(&self.nofollow, Method::GET, &current, None, &referer, timeout).await {
                    Ok(r) => r,
                    Err(e) if e.is_timeout() && is_tco => {
                        match self.request(&self.follow, Method::GET, &current, None, &referer, Duration::from_secs(10)).await {
                            Ok(r) => {
                                current = r.url.clone();
                                r
                            }
                            Err(_) => break,
                        }
                    }
                    Err(_) => break,
                };

                if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                    if response.location.starts_with("magnet:") {
                        self.cache_result(protlink_url, &response.location).await;
                        return Some(response.location);
                    }
                    if response.location.is_empty() {
                        break;
                    }
                    current = urljoin(&current, &response.location);
                    redirect_count += 1;
                    continue;
                }
                if response.status != 200 {
                    tracing::warn!("Status code não esperado: {}", response.status);
                    break;
                }

                let (magnet, redirect) = {
                    let doc = dom::parse(&response.body);
                    let magnet = extract_magnet_from_html(&doc, &response.body);
                    let redirect = if magnet.is_none() { find_redirect_in_html(&doc, &response.body, &current) } else { None };
                    (magnet, redirect)
                };
                if let Some(m) = magnet {
                    self.cache_result(protlink_url, &m).await;
                    return Some(m);
                }
                let mut redirect = redirect;
                if let Some(link) = &redirect {
                    let lower = link.to_lowercase();
                    let protected = ["receber.php", "recebi.php", "link.php", "get.php", "?id=", "&id="]
                        .iter()
                        .any(|p| lower.contains(p));
                    if !protected && redirect_count < 5 && skip_redirect(link) {
                        redirect = None;
                    }
                }
                if let Some(link) = redirect {
                    current = urljoin(&current, &html_unescape(&link));
                    redirect_count += 1;
                    continue;
                }
                tracing::warn!("Magnet não encontrado na página após {redirect_count} redirects.");
                break;
            }
        }
        tracing::warn!("Falha ao resolver link protegido após {redirect_count} redirects: {}...", head(protlink_url, 80));
        None
    }

    async fn resolve_go_php(&self, go_url: String, base_url: String) -> Option<String> {
        if let Some(cached) = self.cached(&go_url).await {
            return Some(cached);
        }
        if let Some(m) = decode_ad_link(&go_url) {
            self.cache_result(&go_url, &m).await;
            return Some(m);
        }
        if is_redirect_chain_link(&go_url) {
            let decoded = decode_redirect_chain_id(&go_url);
            if let Some(m) = &decoded {
                self.cache_result(&go_url, m).await;
            }
            return decoded;
        }
        let referer = if base_url.is_empty() { go_url.clone() } else { base_url };
        let response = {
            let _permit = self.semaphore.acquire().await.ok()?;
            self.request(&self.nofollow, Method::GET, &go_url, None, &referer, Duration::from_secs(12)).await
        };
        let response = match response {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!("go.php resolve error: {}", if e.is_timeout() { "ReadTimeout" } else { "RequestException" });
                return None;
            }
        };
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            let location = html_unescape(response.location.trim());
            if location.starts_with("magnet:") {
                self.cache_result(&go_url, &location).await;
                return Some(location);
            }
            if location.is_empty() {
                return None;
            }
            let mut next = urljoin(&go_url, &location);
            if let Some(rest) = next.strip_prefix("http://") {
                next = format!("https://{rest}");
            }
            return self.resolve_protected(next, go_url).await;
        }
        if response.status != 200 {
            tracing::debug!("go.php status {} para {}", response.status, head(&go_url, 80));
            return None;
        }
        let redirect = search(re!(r#"(?i)(?:const|var|let)\s+redirect\s*=\s*["']([^"']+)["']"#), &response.body)
            .map(|c| html_unescape(c.get(1).map_or("", |m| m.as_str()).trim()));
        match redirect {
            Some(redirect_url) => {
                if let Some(m) = decode_redirect_chain_id(&redirect_url).or_else(|| decode_ad_link(&redirect_url)) {
                    self.cache_result(&go_url, &m).await;
                    return Some(m);
                }
                tracing::debug!(
                    "go.php redirect sem magnet decodificável: {} → {}",
                    head(&go_url, 60),
                    head(&redirect_url, 80)
                );
            }
            None => tracing::debug!("go.php sem const redirect embutido: {}", head(&go_url, 80)),
        }
        let magnet = extract_magnet_from_html(&dom::parse(&response.body), &response.body);
        if let Some(m) = &magnet {
            self.cache_result(&go_url, m).await;
        }
        magnet
    }

    async fn resolve_download_gate(&self, start_url: &str, base_url: &str) -> Option<String> {
        let mut method = Method::GET;
        let mut current = start_url.to_string();
        let mut payload: Option<Vec<(String, String)>> = None;
        let mut referer = if base_url.is_empty() { start_url.to_string() } else { base_url.to_string() };
        for _ in 0..8 {
            let mut pieces = vec![current.clone()];
            if let Some(fields) = &payload {
                pieces.extend(fields.iter().map(|(_, v)| v.clone()));
            }
            if let Some(m) = decode_any_payload(&pieces) {
                return Some(m);
            }
            let form = if method == Method::POST { payload.as_deref() } else { None };
            let response = self
                .request(&self.nofollow, method.clone(), &current, form, &referer, Duration::from_secs(10))
                .await
                .ok()?;
            if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                if response.location.starts_with("magnet:") {
                    return Some(html_unescape(&response.location));
                }
                if response.location.is_empty() {
                    return None;
                }
                referer = current.clone();
                current = urljoin(&current, &response.location);
                method = Method::GET;
                payload = None;
                continue;
            }
            if response.status != 200 {
                return None;
            }
            let page_url = if response.url.is_empty() { current.clone() } else { response.url.clone() };
            let (magnet, payloads, next_form, data_id) = {
                let doc = dom::parse(&response.body);
                let magnet = extract_magnet_from_html(&doc, &response.body);
                let payloads = payloads_from_gate_html(&doc, &response.body, &page_url);
                let next_form = auto_submit_form(&doc, &page_url);
                let data_id = select_one(doc.root_element(), "body").map(|b| html_unescape(attr(b, "data-id"))).unwrap_or_default();
                (magnet, payloads, next_form, data_id)
            };
            if magnet.is_some() {
                return magnet;
            }
            if let Some(m) = decode_any_payload(&payloads) {
                return Some(m);
            }
            referer = page_url;
            if let Some((m, action, fields)) = next_form {
                method = m;
                current = action;
                payload = Some(fields);
                continue;
            }
            if starts_with_ci(&data_id, &["http://", "https://"]) {
                method = Method::GET;
                current = data_id;
                payload = None;
                continue;
            }
            return None;
        }
        None
    }
}

fn head(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}
