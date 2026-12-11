# Copyright (c) 2025 DFlexy · https://github.com/DFlexy

"""Constantes e normalização básica de texto (acentos, títulos, tamanhos)."""

import html
import re
from typing import List



STOP_WORDS = [
    'the', 'my', 'a', 'an', 'and', 'of', 'to', 'in', 'for', 'or', 'as',
    'os', 'o', 'e', 'de', 'do', 'da', 'em', 'que', 'temporada', 'season',
    'gli', 'dei', 'del', 'della', 'delle', 'degli', 'dello', 'dall', 'dalla', 'dalle', 'dallo', 'dall\'',
    'los', 'las', 'del', 'de', 'el', 'la',
    'les', 'des', 'du', 'de', 'le', 'la'
]

RELEASE_CLEAN_REGEX = re.compile(
    r'(?i)(COMANDO\.TO|COMANDOTORRENTS|WWW\.BLUDV\.TV|BLUDV|WWW\.COMANDOTORRENTS|'
    r'TORRENTBR|BAIXEFILMES|\[EZTVx\.to\]|\[TGx\]|\[rartv\]|\[YTS\.MX\]|'
    r'TRUFFLE|ETHEL|FLUX|GalaxyRG|TOONSHUB|ERAI\.RAWS|HIDRATORRENTS\.ORG|NETFLIX|'
    r'WWW\.[A-Z0-9.-]+\.[A-Z]{2,}|\[ACESSE[^\]]*\])\s*-?\s*'
)

REGEX_MULTIPLE_SPACES = re.compile(r'\s+')
REGEX_MULTIPLE_DOTS = re.compile(r'\.{2,}')
REGEX_LEADING_TRAILING_DOTS = re.compile(r'^\.|\.$')
REGEX_SPACE_AROUND_DOTS = re.compile(r'\s*\.\s*')
REGEX_HTML_TAGS = re.compile(r'<[^>]+>')
REGEX_TITULO_TRADUZIDO_START = re.compile(r'(?i)^\s*T[íi]tulo\s+Traduzido\s*:?\s*')
REGEX_TITULO_TRADUZIDO_MIDDLE = re.compile(r'(?i)\s*T[íi]tulo\s+Traduzido\s*:?\s*')
REGEX_ORDINAL_ENTITIES = re.compile(r'&ord[fm];', re.IGNORECASE)
REGEX_TEMPORADA_ORDINAL = re.compile(r'(?i)\s*[0-9]+[ªº]\s*Temporada\s*')
REGEX_TEMPORADA_ORDINAL_ALT = re.compile(r'(?i)\s*[0-9]+[aªº]\s*Temporada\s*')
REGEX_SEASON_EPISODE = re.compile(r'(?i)\s*S\d{1,2}(?:E\d{1,2})?\s*')
REGEX_TEMPORADA_WORD = re.compile(r'(?i)\s*Temporada\s*')
REGEX_TORRENT_WORD = re.compile(r'(?i)\s*Torrent\s*')
REGEX_COMPLETA_NUMBER = re.compile(r'(\d+)\s*Complet[ao]\b', re.IGNORECASE)
REGEX_COMPLETA_WORD = re.compile(r'([A-Za-z]+)Complet[ao]\b', re.IGNORECASE)
REGEX_COMPLETA_STANDALONE = re.compile(r'\bComplet[ao]\b', re.IGNORECASE)
REGEX_AUDIO_WORDS = re.compile(r'(?i)\b(?:Dublado|DUBLADO|Nacional|NACIONAL|Portugues|PORTUGUES|Português|PORTUGUÊS)\b')
REGEX_SITE_WORDS = re.compile(r'(?i)\b(?:Download|DOWNLOAD|Assistir|ASSISTIR|Online|ONLINE|ou|OU|e|E)\b')
REGEX_DUPLICATE_WORDS = re.compile(r'\b(\w+)\s+\1\b', re.IGNORECASE)
CONTAINER_EXTENSIONS = frozenset({'mkv', 'mp4', 'avi', 'mpeg', 'mov'})
REGEX_CONTAINER_TOKEN = re.compile(
    r'(?i)(^|[.\s_-])(?:mkv|mp4|avi|mpeg|mov)(?=$|[.\s_-])'
)
REGEX_YEAR_PARENTHESES = re.compile(r'\s*\(((?:19|20)\d{2}(?:-\d{2})?)\)\s*')
REGEX_YEAR_END = re.compile(r'\s+(19|20)\d{2}\s*$')
REGEX_YEAR_IN_TITLE = re.compile(r'(19|20)\d{2}')
REGEX_SEASON_EPISODE_PATTERN = re.compile(r'(?i)S(\d{1,2})E(\d{1,2})')
REGEX_SEASON_ONLY_PATTERN = re.compile(r'(?i)S(\d{1,2})(?![E\d])')
REGEX_BRACKETS_CONTENT = re.compile(r'\[.*?\]')
REGEX_PARENTHESES_CONTENT = re.compile(r'\s*\([^)]*\)\s*')
REGEX_NON_LATIN_CHARS = re.compile(
    r'[\u4e00-\u9fff\u3040-\u309f\u30a0-\u30ff\uac00-\ud7af\u0400-\u04ff\u0e00-\u0e7f'
    r'\u0900-\u09ff\u0600-\u06ff\u0590-\u05ff\u0370-\u03ff\u0c00-\u0c7f\u0b80-\u0bff'
    r'\u0c80-\u0cff\u0d00-\u0d7f\u0a80-\u0aff\u0b00-\u0b7f]'
)

def remove_accents(text: str) -> str:
    replacements = {
        'á': 'a', 'à': 'a', 'ã': 'a', 'â': 'a', 'ä': 'a',
        'é': 'e', 'è': 'e', 'ê': 'e', 'ë': 'e',
        'í': 'i', 'ì': 'i', 'î': 'i', 'ï': 'i',
        'ó': 'o', 'ò': 'o', 'õ': 'o', 'ô': 'o', 'ö': 'o',
        'ú': 'u', 'ù': 'u', 'û': 'u', 'ü': 'u',
        'ç': 'c', 'ñ': 'n',
        'Á': 'A', 'À': 'A', 'Ã': 'A', 'Â': 'A', 'Ä': 'A',
        'É': 'E', 'È': 'E', 'Ê': 'E', 'Ë': 'E',
        'Í': 'I', 'Ì': 'I', 'Î': 'I', 'Ï': 'I',
        'Ó': 'O', 'Ò': 'O', 'Õ': 'O', 'Ô': 'O', 'Ö': 'O',
        'Ú': 'U', 'Ù': 'U', 'Û': 'U', 'Ü': 'U',
        'Ç': 'C', 'Ñ': 'N',
        'İ': 'I',
        'ı': 'i',
        'ş': 's', 'Ş': 'S',
        'ğ': 'g', 'Ğ': 'G',
        'ü': 'u', 'Ü': 'U',
        'ö': 'o', 'Ö': 'O'
    }
    return ''.join(replacements.get(c, c) for c in text)

def clean_title(title: str) -> str:
    cleaned = RELEASE_CLEAN_REGEX.sub('', title)
    cleaned = REGEX_MULTIPLE_SPACES.sub(' ', cleaned)
    cleaned = REGEX_MULTIPLE_DOTS.sub('.', cleaned)
    cleaned = REGEX_LEADING_TRAILING_DOTS.sub('', cleaned)
    cleaned = REGEX_SPACE_AROUND_DOTS.sub('.', cleaned)
    cleaned = REGEX_CONTAINER_TOKEN.sub(r'\1', cleaned)
    cleaned = REGEX_MULTIPLE_DOTS.sub('.', cleaned)
    cleaned = cleaned.strip('.')
    return cleaned.strip()

def clean_title_translated_processed(title_translated_processed: str) -> str:
    if not title_translated_processed:
        return ''

    title_translated_processed = str(title_translated_processed)

    while REGEX_HTML_TAGS.search(title_translated_processed):
        title_translated_processed = REGEX_HTML_TAGS.sub('', title_translated_processed)

    title_translated_processed = html.unescape(title_translated_processed)

    title_translated_processed = REGEX_TITULO_TRADUZIDO_START.sub('', title_translated_processed)
    title_translated_processed = REGEX_TITULO_TRADUZIDO_MIDDLE.sub('', title_translated_processed)

    title_translated_processed = REGEX_ORDINAL_ENTITIES.sub('', title_translated_processed)
    title_translated_processed = html.unescape(title_translated_processed)

    title_translated_processed = REGEX_TEMPORADA_ORDINAL.sub('', title_translated_processed)
    title_translated_processed = REGEX_TEMPORADA_ORDINAL_ALT.sub('', title_translated_processed)
    title_translated_processed = REGEX_SEASON_EPISODE.sub('', title_translated_processed)
    title_translated_processed = REGEX_TEMPORADA_WORD.sub('', title_translated_processed)

    title_translated_processed = REGEX_TORRENT_WORD.sub('', title_translated_processed)

    title_translated_processed = REGEX_COMPLETA_NUMBER.sub(r'\1', title_translated_processed)
    title_translated_processed = REGEX_COMPLETA_WORD.sub(r'\1', title_translated_processed)
    title_translated_processed = REGEX_COMPLETA_STANDALONE.sub('', title_translated_processed)

    title_translated_processed = REGEX_AUDIO_WORDS.sub('', title_translated_processed)
    title_translated_processed = re.sub(r'(?i)\b(?:Legendado|LEGENDADO|Legenda|LEGENDA|Leg|LEG)\b', '', title_translated_processed)
    title_translated_processed = re.sub(r'(?i)\b(?:Dual|DUAL)(?![\.\s]?(?:5\.1|2\.0|7\.1))\b', '', title_translated_processed)

    title_translated_processed = REGEX_SITE_WORDS.sub('', title_translated_processed)

    title_translated_processed = re.sub(r'\s*\([0-9]{4}(?:-[0-9]{4})?\)\s*', '', title_translated_processed)
    title_translated_processed = re.sub(r'\s+(19|20)\d{2}\s*$', '', title_translated_processed)

    title_translated_processed = re.sub(r'(?i)\s*—\s*[^—]+Torrent\s*–\s*Baixe\s+Filmes\s+e\s+S[ée]ries\s*$', '', title_translated_processed)
    title_translated_processed = re.sub(r'(?i)\s*—\s*[^—]+$', '', title_translated_processed)
    title_translated_processed = re.sub(r'(?i)\s*–\s*[^–]+$', '', title_translated_processed)
    title_translated_processed = re.sub(r'(?i)\s*Baixe\s+Filmes\s+e\s+S[ée]ries\s*', '', title_translated_processed)

    title_translated_processed = re.sub(r'(?i).*?T[íi]tulo\s+Original:.*$', '', title_translated_processed)
    title_translated_processed = re.sub(r'(?i).*?IMDb:.*$', '', title_translated_processed)
    title_translated_processed = re.sub(r'(?i).*?Lançamento.*$', '', title_translated_processed)

    title_translated_processed = re.sub(r'([A-Za-z]+)\1+', r'\1', title_translated_processed, flags=re.IGNORECASE)
    words = title_translated_processed.split()
    if len(words) > 1:
        deduplicated_words = []
        prev_word_lower = None
        for word in words:
            word_lower = word.lower()
            if word_lower != prev_word_lower:
                deduplicated_words.append(word)
                prev_word_lower = word_lower
        title_translated_processed = ' '.join(deduplicated_words)

    title_translated_processed = title_translated_processed.rstrip(' .,:;—–-')

    title_translated_processed = re.sub(r'\s+', ' ', title_translated_processed).strip()

    return title_translated_processed

def find_year_from_text(text: str, title: str) -> str:
    year_match = re.search(r'(?:Lançamento|Year):\s*.*?(\d{4})', text)
    if year_match:
        return year_match.group(1)

    year_match = re.search(r'\((\d{4})\)', title)
    if year_match:
        return year_match.group(1)

    return ''

def find_sizes_from_text(text: str) -> List[str]:
    sizes = re.findall(r'(\d+[\.,]?\d+)\s*(GB|MB)', text)
    return [f"{size[0]} {size[1]}" for size in sizes]

def format_bytes(size: int) -> str:
    try:
        size = int(size)
    except (TypeError, ValueError):
        return ""
    if size <= 0:
        return ""
    units = ["B", "KB", "MB", "GB", "TB", "PB"]
    idx = 0
    value = float(size)
    while value >= 1024 and idx < len(units) - 1:
        value /= 1024
        idx += 1
    if idx == 0:
        return f"{int(value)} {units[idx]}"
    return f"{value:.2f} {units[idx]}"
