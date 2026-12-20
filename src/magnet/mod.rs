// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Parser de magnet links (mesmas regras de tolerância do parser Python).

use anyhow::{bail, Result};

use crate::re;
use crate::text::pyre::{search, sub, unquote, unquote_plus};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Magnet {
    /// Info hash em hex minúsculo (40 caracteres).
    pub info_hash: String,
    pub display_name: String,
    pub trackers: Vec<String>,
    /// Demais parâmetros (primeiro valor de cada chave, na ordem em que aparecem).
    pub params: Vec<(String, String)>,
}

/// `urllib.parse.parse_qs` (sem valores vazios), agrupando por chave na ordem de aparição.
fn parse_qs(query: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        let key = unquote_plus(key);
        let value = unquote_plus(value);
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some((_, values)) => values.push(value),
            None => out.push((key, vec![value])),
        }
    }
    out
}

/// Esquema e query como `urlparse` (a query termina no primeiro '#').
fn split_uri(uri: &str) -> (String, &str) {
    let scheme = match uri.find(':') {
        Some(idx)
            if idx > 0
                && uri[..idx].starts_with(|c: char| c.is_ascii_alphabetic())
                && uri[..idx].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) =>
        {
            uri[..idx].to_lowercase()
        }
        _ => String::new(),
    };
    let without_fragment = uri.split('#').next().unwrap_or("");
    let query = without_fragment.split_once('?').map_or("", |(_, q)| q);
    (scheme, query)
}

pub fn parse(uri: &str) -> Result<Magnet> {
    // urlsplit: tira controles/espaços do início e remove \t \r \n de qualquer posição
    let uri: String =
        uri.trim_start_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let (scheme, query) = split_uri(&uri);
    if scheme != "magnet" {
        bail!("Esquema inválido: {scheme}");
    }
    let params = parse_qs(query);

    let encoded = if let Some(caps) = search(re!(r"(?i)xt=urn:btih:([^&]+)"), query) {
        let raw = &caps[1];
        if raw.contains('%') {
            let cleaned = sub(re!(r"%([0-9A-Fa-f]{2})"), raw, "${1}");
            if [32, 40].contains(&cleaned.chars().count()) {
                cleaned
            } else {
                let decoded = unquote(raw);
                if [32, 40].contains(&decoded.chars().count()) {
                    decoded
                } else if [32, 40].contains(&raw.chars().count()) {
                    raw.to_string()
                } else {
                    cleaned
                }
            }
        } else {
            raw.to_string()
        }
    } else {
        let Some((_, values)) = params.iter().find(|(k, _)| k == "xt") else {
            bail!("Parâmetro xt não encontrado");
        };
        let Some(rest) = values[0].strip_prefix("urn:btih:") else {
            bail!("Formato de xt inválido");
        };
        unquote(rest)
    };

    let info_hash = hex(&decode_info_hash(&encoded)?);
    let display_name = params.iter().find(|(k, _)| k == "dn").map(|(_, v)| unquote(&v[0])).unwrap_or_default();
    let trackers = params
        .iter()
        .find(|(k, _)| k == "tr")
        .map(|(_, v)| v.iter().map(|t| unquote(t)).collect())
        .unwrap_or_default();
    let extra = params
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "xt" | "dn" | "tr"))
        .map(|(k, v)| (k.clone(), unquote(&v[0])))
        .collect();

    Ok(Magnet { info_hash, display_name, trackers, params: extra })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// `base64.b32decode` (sem padding, só para 32 caracteres).
fn base32_decode(text: &str) -> Option<Vec<u8>> {
    if text.len() % 8 != 0 {
        return None;
    }
    let mut bits: u64 = 0;
    let mut count = 0;
    let mut out = Vec::with_capacity(text.len() * 5 / 8);
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        bits = (bits << 5) | u64::from(value);
        count += 5;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(out)
}

fn decode_info_hash(encoded: &str) -> Result<Vec<u8>> {
    let clean: String = encoded.chars().filter(|c| c.is_alphanumeric() || "+-=".contains(*c)).collect();
    let hex_chars: String = clean.chars().filter(char::is_ascii_hexdigit).collect();

    if hex_chars.len() >= 40 {
        if let Some(bytes) = from_hex(&hex_chars[..40]) {
            return Ok(bytes);
        }
    }
    let clean_len = clean.chars().count();
    if clean_len == 40 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
        if let Some(bytes) = from_hex(&clean) {
            return Ok(bytes);
        }
    }
    if clean_len == 32 {
        if let Some(bytes) = base32_decode(&clean.to_uppercase()) {
            return Ok(bytes);
        }
    }
    let encoded_len = encoded.chars().count();
    if encoded_len == 40 {
        let hex_only: String = encoded.chars().filter(char::is_ascii_hexdigit).collect();
        if hex_only.len() >= 40 {
            if let Some(bytes) = from_hex(&hex_only[..40]) {
                return Ok(bytes);
            }
        }
    }
    if encoded_len == 32 {
        if let Some(bytes) = base32_decode(&encoded.to_uppercase()) {
            return Ok(bytes);
        }
    }
    bail!("Tamanho de info_hash inválido: {clean_len} (original: {encoded_len})")
}

/// Trackers do magnet já limpos (entidades HTML e percent-encoding).
pub fn process_trackers(trackers: &[String]) -> Vec<String> {
    trackers
        .iter()
        .map(|t| unquote(&t.replace("&#038;", "&").replace("&amp;", "&")).trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

pub fn extract_trackers_from_magnet(magnet_link: &str) -> Vec<String> {
    parse(magnet_link).map(|m| process_trackers(&m.trackers)).unwrap_or_default()
}
