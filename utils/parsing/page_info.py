# Copyright (c) 2025 DFlexy · https://github.com/DFlexy

"""Campos da página: valores rotulados, IMDb, datas e ano de lançamento."""

import html
import json
import logging
import re
from datetime import datetime
from typing import Callable, Dict, List, Optional
from bs4 import BeautifulSoup
from bs4.element import Tag



_RE_LABELED_FIELD_VARIANTS = (
    r'(?i)(?:<b>|<strong>)\s*{label}\s*(?:</b>|</strong>)\s*:\s*([^<\n\r]+)',
    r'(?i)(?:<b>|<strong>)\s*{label}\s*:\s*(?:</b>|</strong>)\s*([^<\n\r]+)',
    r'(?i){label}\s*:\s*([^<\n\r]+)',
)


def extract_labeled_value(html_content: str, labels: List[str]) -> str:
    for label in labels:
        for variant in _RE_LABELED_FIELD_VARIANTS:
            pattern = variant.replace('{label}', re.escape(label))
            match = re.search(pattern, html_content)
            if match:
                value = match.group(1).strip()
                value = re.sub(r'<[^>]+>', '', value)
                return html.unescape(value).strip()
    return ''


def extract_labeled_value_from_text(
    text: str, labels: List[str], stop_words: List[str]
) -> str:
    for label in labels:
        for variant in (f'{label}:', f'{label} :'):
            if variant not in text:
                continue
            title_part = text.split(variant, 1)[1].strip()
            for stop_word in stop_words:
                if stop_word in title_part:
                    title_part = title_part[:title_part.index(stop_word)]
                    break
            lines = title_part.split('\n')
            if lines:
                return lines[0].strip()
    return ''

_RE_IMDB_PT = re.compile(r'imdb\.com/pt/title/(tt\d+)')
_RE_IMDB = re.compile(r'imdb\.com/title/(tt\d+)')


def _match_imdb_href(href: str) -> Optional[str]:
    if not href:
        return None
    m = _RE_IMDB_PT.search(href)
    if m:
        return m.group(1)
    m = _RE_IMDB.search(href)
    if m:
        return m.group(1)
    return None


def extract_imdb_from_soup(
    article: Tag,
    *,
    content_div: Optional[Tag] = None,
    label_tag: str = 'strong',
    label_regex: str = r'IMDb',
) -> str:
    imdb = ''

    if article is None:
        return imdb

    try:
        label_re = re.compile(label_regex, re.I)
    except re.error:
        label_re = re.compile(r'IMDb', re.I)

    for label_name in (label_tag, 'strong', 'b'):
        label_elem = article.find(label_name, string=label_re)
        if label_elem:
            parent = label_elem.parent
            if parent:
                for a in parent.select('a[href*="imdb.com"]'):
                    imdb = _match_imdb_href(a.get('href', ''))
                    if imdb:
                        return imdb

    scan_root = content_div or article
    for a in scan_root.select('a[href*="imdb.com"]'):
        imdb = _match_imdb_href(a.get('href', ''))
        if imdb:
            return imdb

    for a in article.select('a[href*="imdb.com"]'):
        imdb = _match_imdb_href(a.get('href', ''))
        if imdb:
            return imdb

    return imdb

logger = logging.getLogger(__name__)

def parse_date_from_string(date_str: str) -> Optional[datetime]:
    patterns = [
        (r'\d{4}-\d{2}-\d{2}', '%Y-%m-%d'),
        (r'\d{2}-\d{2}-\d{4}', '%d-%m-%Y'),
        (r'\d{2}/\d{2}/\d{4}', '%d/%m/%Y'),
        (r'\d{1,2},? [A-Za-z]+', '%d, %B'),
        (r'[A-Za-z]+ \d{1,2},? \d{4}', '%B %d, %Y'),
    ]

    for pattern, fmt in patterns:
        match = re.search(pattern, date_str)
        if match:
            try:
                return datetime.strptime(match.group(0), fmt)
            except ValueError:
                continue

    year_pattern = r'\b(19|20)\d{2}\b'
    year_match = re.search(year_pattern, date_str)
    if year_match:
        year = int(year_match.group(0))
        current_year = datetime.now().year
        if year != current_year:
            return datetime(year, 12, 31)

    return None

def _extract_release_year_starck(doc: BeautifulSoup) -> Optional[int]:
    lancamentos_div = doc.find('div', string=re.compile(r'Lançamentos?\s+\d{4}', re.I))
    if lancamentos_div:
        year_match = re.search(r'(19|20)\d{2}', lancamentos_div.get_text())
        if year_match:
            year = int(year_match.group(0))
            current_year = datetime.now().year
            if year != current_year:
                return year
    return None

def _extract_release_year_tfilme(doc: BeautifulSoup) -> Optional[int]:
    for b_tag in doc.find_all('b'):
        b_text = b_tag.get_text(strip=True).lower()
        if 'lançamento' in b_text or 'lancamento' in b_text:
            parent = b_tag.parent
            if parent:
                parent_html = str(parent)
                year_match = re.search(r'(?i)Lançamento\s*:?\s*(?:</b>|</strong>)?\s*(?:<a[^>]*>)?\s*(\d{4})', parent_html)
                if year_match:
                    year = int(year_match.group(1))
                    current_year = datetime.now().year
                    if year != current_year:
                        return year
    return None

def _extract_release_year_bludv(doc: BeautifulSoup) -> Optional[int]:
    for span in doc.find_all('span'):
        span_html = str(span)
        if re.search(r'(?i)Lançamento', span_html):
            year_match = re.search(r'(?i)Lançamento\s*:?\s*(?:</em>|</strong>)?\s*(\d{4})', span_html)
            if year_match:
                year = int(year_match.group(1))
                current_year = datetime.now().year
                if year != current_year:
                    return year
    return None

def _extract_release_year_comand(doc: BeautifulSoup) -> Optional[int]:
    for b_tag in doc.find_all('b'):
        b_text = b_tag.get_text(strip=True).lower()
        if 'lançamento' in b_text or 'lancamento' in b_text:
            parent = b_tag.parent
            if parent:
                parent_html = str(parent)
                year_match = re.search(r'(?i)Lançamento\s*:?\s*(?:</b>|</strong>)?\s*(?:<a[^>]*>)?\s*(\d{4})', parent_html)
                if year_match:
                    year = int(year_match.group(1))
                    current_year = datetime.now().year
                    if year != current_year:
                        return year
    return None

def _extract_release_year_rede(doc: BeautifulSoup) -> Optional[int]:
    time_el = doc.select_one('time[itemprop="datePublished"]')
    if time_el:
        year_match = re.search(r'(\d{4})', time_el.get_text(strip=True) or '')
        if not year_match:
            year_match = re.search(r'(\d{4})', time_el.get('datetime') or '')
        if year_match:
            year = int(year_match.group(1))
            current_year = datetime.now().year
            if year != current_year:
                return year

    for strong_tag in doc.find_all('strong'):
        strong_text = strong_tag.get_text(strip=True).lower()
        if 'lançamento' in strong_text or 'lancamento' in strong_text:
            parent = strong_tag.parent
            if parent:
                parent_text = parent.get_text()
                year_match = re.search(r'(?i)Lançamento\s*:?\s*(\d{4})', parent_text)
                if year_match:
                    year = int(year_match.group(1))
                    current_year = datetime.now().year
                    if year != current_year:
                        return year
    return None

def _extract_release_year_torrentclaw(doc: BeautifulSoup) -> Optional[int]:
    for script in doc.select('script[type="application/ld+json"]'):
        raw = (script.string or script.get_text() or '').strip()
        if not raw:
            continue
        try:
            data = json.loads(raw)
        except Exception:
            year_match = re.search(r'"datePublished"\s*:\s*"[^"]*((?:19|20)\d{2})', raw)
            if year_match:
                year = int(year_match.group(1))
                if year != datetime.now().year:
                    return year
            continue
        candidates = data if isinstance(data, list) else [data]
        if isinstance(data, dict) and isinstance(data.get('@graph'), list):
            candidates = data['@graph']
        for item in candidates:
            if not isinstance(item, dict):
                continue
            type_name = str(item.get('@type') or '')
            if type_name not in ('TVSeries', 'Movie', 'TVEpisode'):
                continue
            year_match = re.search(r'((?:19|20)\d{2})', str(item.get('datePublished') or ''))
            if year_match:
                year = int(year_match.group(1))
                if year != datetime.now().year:
                    return year
    return None

SCRAPER_RELEASE_YEAR_EXTRACTORS: Dict[str, Callable[[BeautifulSoup], Optional[int]]] = {
    'starck': _extract_release_year_starck,
    'tfilme': _extract_release_year_tfilme,
    'bludv': _extract_release_year_bludv,
    'comand': _extract_release_year_comand,
    'rede': _extract_release_year_rede,
    'torrentclaw': _extract_release_year_torrentclaw,
}

def extract_release_year_from_page(doc: BeautifulSoup, scraper_type: Optional[str] = None) -> Optional[int]:
    if scraper_type and scraper_type in SCRAPER_RELEASE_YEAR_EXTRACTORS:
        extractor = SCRAPER_RELEASE_YEAR_EXTRACTORS[scraper_type]
        try:
            year = extractor(doc)
            if year:
                return year
        except Exception as e:
            logger.debug(f"Erro ao extrair ano com regra específica do scraper {scraper_type}: {e}")

    for extractor in SCRAPER_RELEASE_YEAR_EXTRACTORS.values():
        try:
            year = extractor(doc)
            if year:
                return year
        except Exception:
            continue


    doc_text = doc.get_text()
    year_match = re.search(r'(?i)Lançamento\s*:?\s*(\d{4})', doc_text)
    if year_match:
        year = int(year_match.group(1))
        current_year = datetime.now().year
        if year != current_year:
            return year

    return None

def extract_release_year_date_from_page(doc: BeautifulSoup, scraper_type: Optional[str] = None) -> Optional[datetime]:
    year = extract_release_year_from_page(doc, scraper_type)
    if year:
        return datetime(year, 12, 31)
    return None

def extract_date_from_page(doc: BeautifulSoup, url: str, scraper_type: Optional[str] = None) -> Optional[datetime]:
    date = parse_date_from_string(url)
    if date:
        return date

    release_year_date = extract_release_year_date_from_page(doc, scraper_type)
    if release_year_date:
        return release_year_date

    return None
