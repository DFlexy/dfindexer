// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Leitura parcial de arquivos .torrent e respostas de scrape (bencode), com as mesmas
//! regras das expressões regulares do Python (`magnet/parser.py`, `magnet/metadata.py`,
//! `tracker/service.py`).

use std::collections::HashMap;

fn find_from(data: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from > data.len() {
        return None;
    }
    data[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// Dígitos a partir de `start`: (texto, posição depois do último dígito).
fn digits_at(data: &[u8], start: usize) -> (&[u8], usize) {
    let end = data[start..].iter().position(|b| !b.is_ascii_digit()).map_or(data.len(), |p| p + start);
    (&data[start..end], end)
}

/// Primeira ocorrência de `prefix` + `\d+` + `terminator` (equivale a `re.search(rb'prefix(\d+)term')`).
/// Devolve (número em texto, posição logo depois do terminador).
pub fn search_number<'a>(data: &'a [u8], prefix: &[u8], terminator: u8) -> Option<(&'a str, usize)> {
    let mut from = 0;
    while let Some(pos) = find_from(data, prefix, from) {
        let start = pos + prefix.len();
        let (digits, end) = digits_at(data, start);
        if !digits.is_empty() && data.get(end) == Some(&terminator) {
            return std::str::from_utf8(digits).ok().map(|d| (d, end + 1));
        }
        from = pos + 1;
    }
    None
}

/// `parse_bencode_size`: primeiro `lengthi<N>e`; senão a soma dos inteiros plausíveis (1 MiB a 1 PiB).
pub fn parse_size(data: &[u8]) -> Option<i64> {
    if let Some((digits, _)) = search_number(data, b"lengthi", b'e') {
        return digits.parse::<i64>().ok();
    }
    // `6:lengthi(\d+)e` nunca casa se o padrão acima não casou.
    let mut total: i64 = 0;
    let mut found = false;
    let mut i = 0;
    while i < data.len() {
        if data[i] == b'i' {
            let (digits, end) = digits_at(data, i + 1);
            if (6..=15).contains(&digits.len()) && data.get(end) == Some(&b'e') {
                if let Some(n) = std::str::from_utf8(digits).ok().and_then(|d| d.parse::<i64>().ok()) {
                    if (1_048_576..=1_125_899_906_842_624).contains(&n) {
                        total += n;
                        found = true;
                    }
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    found.then_some(total)
}

/// Texto de `<prefix><len>:<bytes>` (string bencode logo depois da chave), decodificado como
/// UTF-8 ignorando bytes inválidos.
pub fn string_after(data: &[u8], prefix: &[u8]) -> Option<String> {
    let (digits, start) = search_number(data, prefix, b':')?;
    let len: usize = digits.parse().ok()?;
    let end = start.checked_add(len)?;
    (end <= data.len()).then(|| decode_utf8_ignore(&data[start..end]))
}

/// `bytes.decode('utf-8', errors='ignore')`.
pub fn decode_utf8_ignore(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
    }
    out
}

/// Valor decodificado de uma resposta de scrape (só dicionários, inteiros e strings).
#[derive(Debug, Clone)]
pub enum Value {
    Int(i64),
    Bytes(Vec<u8>),
    Dict(HashMap<Vec<u8>, Value>),
}

impl Value {
    pub fn as_dict(&self) -> Option<&HashMap<Vec<u8>, Value>> {
        match self {
            Value::Dict(d) => Some(d),
            _ => None,
        }
    }
}

fn decode_int(s: &[u8], i: usize) -> Option<(i64, usize)> {
    if s.get(i) != Some(&b'i') {
        return None;
    }
    let start = i + 1;
    let end = find_from(s, b"e", start)?;
    let text = std::str::from_utf8(&s[start..end]).ok()?;
    Some((py_int(text)?, end + 1))
}

/// `int(bytes)` do Python: aceita espaços nas pontas, sinal e `_` entre dígitos.
fn py_int(text: &str) -> Option<i64> {
    let t = text.trim();
    let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    t.replace('_', "").parse().ok()
}

fn decode_string(s: &[u8], i: usize) -> Option<(Vec<u8>, usize)> {
    if i >= s.len() {
        return None;
    }
    let colon = find_from(s, b":", i)?;
    let len: usize = usize::try_from(py_int(std::str::from_utf8(&s[i..colon]).ok()?)?).ok()?;
    let start = colon + 1;
    let end = start.checked_add(len)?;
    (end <= s.len()).then(|| (s[start..end].to_vec(), end))
}

fn decode_dict(s: &[u8], i: usize) -> Option<(HashMap<Vec<u8>, Value>, usize)> {
    if s.get(i) != Some(&b'd') {
        return None;
    }
    let mut i = i + 1;
    let mut out = HashMap::new();
    while i < s.len() && s[i] != b'e' {
        let (key, next) = decode_string(s, i)?;
        i = next;
        let (value, next) = match s.get(i) {
            Some(b'd') => decode_dict(s, i).map(|(d, n)| (Value::Dict(d), n))?,
            Some(b'i') => decode_int(s, i).map(|(v, n)| (Value::Int(v), n))?,
            _ => decode_string(s, i).map(|(v, n)| (Value::Bytes(v), n))?,
        };
        i = next;
        out.insert(key, value);
    }
    if i < s.len() {
        i += 1;
    }
    Some((out, i))
}

/// `_decode_bencode_scrape`: dicionário de topo, ou `None` se a resposta não for válida.
pub fn decode_scrape(data: &[u8]) -> Option<HashMap<Vec<u8>, Value>> {
    if !data.starts_with(b"d") {
        return None;
    }
    decode_dict(data, 0).map(|(d, _)| d)
}
