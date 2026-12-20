// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Equivalentes de `urllib.parse` (quote, urlencode, urljoin) e hash de URL para chaves do Redis.

use md5::{Digest, Md5};

fn is_always_safe(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'~')
}

/// `urllib.parse.quote(text, safe)`.
pub fn quote(text: &str, safe: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for &b in text.as_bytes() {
        if is_always_safe(b) || (b.is_ascii() && safe.as_bytes().contains(&b)) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `urllib.parse.quote_plus(text)` (safe='').
pub fn quote_plus(text: &str) -> String {
    quote(text, " ").replace(' ', "+")
}

/// `urllib.parse.urlencode(params)`.
pub fn urlencode(params: &[(String, String)]) -> String {
    params.iter().map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v))).collect::<Vec<_>>().join("&")
}

/// `urllib.parse.urljoin(base, href)`. Sem base válida devolve o href.
pub fn urljoin(base: &str, href: &str) -> String {
    if href.is_empty() {
        return base.to_string();
    }
    match url::Url::parse(base).and_then(|b| b.join(href)) {
        Ok(joined) => joined.to_string(),
        Err(_) => href.to_string(),
    }
}

/// MD5 em hex da URL (mesmo formato das chaves `html:*` do Python).
pub fn url_hash(url: &str) -> String {
    Md5::digest(url.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Último segmento do caminho (`url.rstrip('/').split('/')[-1]`).
pub fn last_segment(url: &str) -> &str {
    url.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}
