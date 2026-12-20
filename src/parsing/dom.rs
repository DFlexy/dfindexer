// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Equivalentes das operações do BeautifulSoup usadas pelos scrapers.

use scraper::node::Node;
use scraper::{ElementRef, Html, Selector};

pub use scraper::Html as Document;

/// Seletor CSS (os seletores do projeto são fixos; um inválido é erro de programação).
pub fn selector(css: &str) -> Selector {
    Selector::parse(css).unwrap_or_else(|e| panic!("seletor CSS inválido '{css}': {e:?}"))
}

pub fn parse(html: &str) -> Html {
    Html::parse_document(html)
}

pub fn select<'a>(root: ElementRef<'a>, css: &str) -> Vec<ElementRef<'a>> {
    root.select(&selector(css)).collect()
}

pub fn select_one<'a>(root: ElementRef<'a>, css: &str) -> Option<ElementRef<'a>> {
    root.select(&selector(css)).next()
}

pub fn attr<'a>(el: ElementRef<'a>, name: &str) -> &'a str {
    el.value().attr(name).unwrap_or("")
}

/// `tag.get_text()`: todo o texto dos descendentes.
pub fn text(el: ElementRef) -> String {
    el.text().collect()
}

/// `tag.get_text(sep, strip=True)`: pedaços sem espaços nas pontas, vazios descartados.
pub fn text_stripped(el: ElementRef, sep: &str) -> String {
    el.text().map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(sep)
}

/// `tag.string`: o texto quando o elemento tem um único filho (seguindo filhos únicos).
pub fn string(el: ElementRef) -> Option<String> {
    let mut children = el.children();
    let only = children.next()?;
    if children.next().is_some() {
        return None;
    }
    match only.value() {
        Node::Text(t) => Some(t.to_string()),
        Node::Element(_) => ElementRef::wrap(only).and_then(string),
        _ => None,
    }
}

/// `str(tag)`: HTML do elemento.
pub fn outer_html(el: ElementRef) -> String {
    el.html()
}

/// `soup.get_text()`: texto do documento sem o conteúdo de `<script>`, `<style>` e `<template>`
/// (o BeautifulSoup não os inclui).
pub fn document_text(doc: &Html) -> String {
    let mut out = String::new();
    for node in doc.tree.nodes() {
        if let Node::Text(t) = node.value() {
            let hidden = node.ancestors().any(|a| {
                a.value()
                    .as_element()
                    .is_some_and(|e| matches!(e.name(), "script" | "style" | "template"))
            });
            if !hidden {
                out.push_str(t);
            }
        }
    }
    out
}

/// Elemento pai (se for um elemento).
pub fn parent(el: ElementRef) -> Option<ElementRef> {
    el.parent().and_then(ElementRef::wrap)
}
