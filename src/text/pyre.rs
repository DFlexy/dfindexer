// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Utilitários que reproduzem a semântica do Python usada pelo indexador:
//! `re` (lookarounds e backreferences via fancy-regex), `str.strip`, `capitalize`,
//! `zfill`, `isdigit`, `html.unescape` e `urllib.parse.unquote`.
//!
//! Padrões são compilados uma única vez com a macro [`re!`](crate::re).

use std::borrow::Cow;

pub use fancy_regex::{Captures, Regex};

/// Compila o padrão uma única vez (static) e devolve `&'static Regex`.
#[macro_export]
macro_rules! re {
    ($pattern:expr) => {{
        static RE: ::std::sync::LazyLock<::fancy_regex::Regex> =
            ::std::sync::LazyLock::new(|| ::fancy_regex::Regex::new($pattern).expect("regex inválida"));
        &*RE
    }};
}

/// Compila um padrão montado em tempo de execução (equivalente a `re.compile`).
pub fn compile(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

/// `re.escape`.
pub fn escape(text: &str) -> Cow<'_, str> {
    fancy_regex::escape(text)
}

/// `re.search(...)` devolvendo os grupos.
pub fn search<'t>(re: &Regex, text: &'t str) -> Option<Captures<'t>> {
    re.captures(text).ok().flatten()
}

/// `bool(re.search(...))`.
pub fn found(re: &Regex, text: &str) -> bool {
    re.is_match(text).unwrap_or(false)
}

/// Grupo `n` de uma captura (ou "" quando não participou), como `m.group(n) or ''`.
pub fn group<'t>(caps: &Captures<'t>, n: usize) -> &'t str {
    caps.get(n).map_or("", |m| m.as_str())
}

/// Todas as capturas, como `re.finditer`.
pub fn find_all<'r, 't>(re: &'r Regex, text: &'t str) -> impl Iterator<Item = Captures<'t>> + 'r
where
    't: 'r,
{
    re.captures_iter(text).map_while(Result::ok)
}

/// `re.sub` com função de substituição.
pub fn sub_with(re: &Regex, text: &str, mut replace: impl FnMut(&Captures, &mut String)) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in find_all(re, text) {
        let whole = caps.get(0).expect("grupo 0 sempre existe");
        out.push_str(&text[last..whole.start()]);
        replace(&caps, &mut out);
        last = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

/// `re.sub` com template. Use `${1}` (e não `\1`) para grupos.
pub fn sub(re: &Regex, text: &str, template: &str) -> String {
    sub_with(re, text, |caps, out| caps.expand(template, out))
}

/// `str.strip(chars)`.
pub fn strip_chars<'a>(text: &'a str, chars: &str) -> &'a str {
    text.trim_matches(|c| chars.contains(c))
}

/// `str.capitalize()`: primeira letra maiúscula e o resto minúsculo.
pub fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars.as_str().to_lowercase().chars()).collect(),
        None => String::new(),
    }
}

/// `'.'.join(w.capitalize() for w in text.split('.'))`.
pub fn capitalize_dotted(text: &str) -> String {
    text.split('.').map(capitalize).collect::<Vec<_>>().join(".")
}

/// `str.zfill(width)` para números sem sinal.
pub fn zfill(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        text.to_string()
    } else {
        format!("{}{}", "0".repeat(width - len), text)
    }
}

/// `str.isdigit()`.
pub fn is_digit(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric()))
}

/// `int(text)` para dígitos decimais; satura em vez de estourar.
pub fn py_int(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(text.bytes().fold(0i64, |acc, b| acc.saturating_mul(10).saturating_add(i64::from(b - b'0'))))
}

/// Número de caracteres (como `len()` do Python).
pub fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// `html.unescape`.
pub fn html_unescape(text: &str) -> String {
    if text.contains('&') {
        htmlize::unescape(text).into_owned()
    } else {
        text.to_string()
    }
}

/// `urllib.parse.unquote` (UTF-8, bytes inválidos viram U+FFFD).
pub fn unquote(text: &str) -> String {
    if text.contains('%') {
        percent_encoding::percent_decode_str(text).decode_utf8_lossy().into_owned()
    } else {
        text.to_string()
    }
}

/// `urllib.parse.unquote_plus`.
pub fn unquote_plus(text: &str) -> String {
    unquote(&text.replace('+', " "))
}