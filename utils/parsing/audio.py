# Copyright (c) 2025 DFlexy · https://github.com/DFlexy

"""Detecção de áudio/idioma e legendas."""

import html
import logging
import re
from typing import Optional
from bs4 import BeautifulSoup


logger = logging.getLogger(__name__)


def detect_audio_from_idioma_text(idioma_text: str) -> Optional[str]:
    if not idioma_text:
        return None
    lower = idioma_text.lower()

    detectados = []
    if 'português' in lower or 'portugues' in lower or 'pt-br' in lower or 'ptbr' in lower or 'pt br' in lower:
        detectados.append('português')
    if 'inglês' in lower or 'ingles' in lower or 'english' in lower:
        detectados.append('inglês')
    if 'japonês' in lower or 'japones' in lower or 'japanese' in lower or 'jap' in lower:
        detectados.append('japonês')

    detectados = detectados[:3]
    if len(detectados) >= 2:
        if 'português' in detectados and 'inglês' in detectados:
            return 'dual'
        if 'português' in detectados:
            return 'dual'
        return detectados[0]
    if len(detectados) == 1:
        return detectados[0]
    return None


def detect_audio_from_html(html_content: str) -> Optional[str]:
    if not html_content:
        return None

    text_content = re.sub(r'<[^>]+>', ' ', html_content)
    text_content = re.sub(r'\s+', ' ', text_content)

    has_idioma_label = re.search(r'(?i)(?:Áudio|Idioma)\s*:?', html_content)

    has_portugues = re.search(r'(?i)(?:Áudio|Idioma)\s*:?\s*(?:<[^>]+>)*\s*.*?Português', html_content, re.DOTALL)
    if not has_portugues:
        has_portugues = re.search(r'(?i)(?:Áudio|Idioma)\s*:?\s*.*?Português', text_content)

    has_multi = re.search(r'(?i)Multi-?Áudio|Multi-?Audio', html_content)

    has_ingles_audio = re.search(r'(?i)(?:Áudio|Idioma)\s*:?\s*(?:<[^>]+>)*\s*.*?(?:Inglês|Ingles|English)', html_content, re.DOTALL)
    if not has_ingles_audio:
        has_ingles_audio = re.search(r'(?i)(?:Áudio|Idioma)\s*:?\s*.*?(?:Inglês|Ingles|English)', text_content)

    has_ingles = re.search(r'(?i)Inglês|Ingles|English', html_content)

    has_legenda_legendado = re.search(r'(?i)Legenda\s*:?\s*(?:<[^>]+>)*\s*.*?Legendado', html_content, re.DOTALL)
    if not has_legenda_legendado:
        has_legenda_legendado = re.search(r'(?i)Legenda\s*:?\s*.*?Legendado', text_content)

    has_legenda_ingles = re.search(r'(?i)Legenda\s*:?\s*(?:<[^>]+>)*\s*.*?(?:Inglês|Ingles|English)', html_content, re.DOTALL)
    if not has_legenda_ingles:
        has_legenda_ingles = re.search(r'(?i)Legenda\s*:?\s*.*?(?:Inglês|Ingles|English)', text_content)

    has_legenda_portugues = re.search(r'(?i)Legenda\s*:?\s*(?:<[^>]+>)*\s*.*?(?:PT-BR|PTBR|Português|Portugues|PT)', html_content, re.DOTALL)
    if not has_legenda_portugues:
        has_legenda_portugues = re.search(r'(?i)Legenda\s*:?\s*.*?(?:PT-BR|PTBR|Português|Portugues|PT)', text_content)

    if has_portugues:
        if has_multi or has_ingles_audio or has_ingles:
            return 'dual'
        else:
            return 'português'

    if has_ingles_audio:
        if has_legenda_portugues:
            return 'legendado'
        return None


    if has_idioma_label and has_ingles:
        if has_legenda_portugues:
            return 'legendado'
        return None

    if has_legenda_legendado or has_legenda_portugues or (has_legenda_ingles and not has_portugues):
        return 'legendado'

    return None

def add_audio_tag_if_needed(title: str, magnet_processed: str, info_hash: Optional[str] = None, skip_metadata: bool = False, audio_info_from_html: Optional[str] = None, audio_html_content: Optional[str] = None) -> str:
    title = title.replace('[Brazilian]', '').replace('[Eng]', '').replace('[Jap]', '')
    title = re.sub(r'\s+', ' ', title).strip()

    has_brazilian = '[Brazilian]' in title
    has_eng = '[Eng]' in title
    has_jap = '[Jap]' in title

    has_brazilian_audio = False
    has_eng_audio = False
    has_japones_audio = False

    if audio_info_from_html:
        audio_info_str = str(audio_info_from_html).lower()
        if re.search(r'\bdual\b', audio_info_str):
            has_brazilian_audio = True
            has_eng_audio = True
        elif 'português' in audio_info_str or 'portugues' in audio_info_str:
            has_brazilian_audio = True

    if magnet_processed and not has_brazilian_audio:
        release_lower = magnet_processed.lower()
        if 'dual' in release_lower or 'dublado' in release_lower or 'nacional' in release_lower or 'portugues' in release_lower or 'português' in release_lower:
            has_brazilian_audio = True

    if info_hash and not skip_metadata and not has_brazilian_audio:
        try:
            from magnet.metadata import fetch_metadata_from_itorrents
            metadata = fetch_metadata_from_itorrents(info_hash)
            if metadata and metadata.get('name'):
                metadata_name = metadata.get('name', '').lower()
                if 'dual' in metadata_name or 'dublado' in metadata_name or 'nacional' in metadata_name or 'portugues' in metadata_name or 'português' in metadata_name:
                    has_brazilian_audio = True
        except Exception:
            pass

    if info_hash and not skip_metadata and not has_brazilian_audio:
        try:
            from utils.text import get_cross_data_from_redis
            cross_data = get_cross_data_from_redis(info_hash)
            if cross_data and cross_data.get('magnet_processed'):
                cross_release = cross_data.get('magnet_processed')
                if cross_release and cross_release != 'N/A':
                    cross_release_lower = str(cross_release).lower()
                    if 'dual' in cross_release_lower or 'dublado' in cross_release_lower or 'nacional' in cross_release_lower or 'portugues' in cross_release_lower or 'português' in cross_release_lower:
                        has_brazilian_audio = True
        except Exception:
            pass

    if audio_info_from_html:
        audio_info_str = str(audio_info_from_html).lower()
        if 'inglês' in audio_info_str or 'ingles' in audio_info_str or 'english' in audio_info_str or 'legendado' in audio_info_str:
            has_eng_audio = True

    if magnet_processed and not has_eng_audio:
        release_lower = magnet_processed.lower()
        if 'dual' in release_lower or 'legendado' in release_lower or 'legenda' in release_lower or re.search(r'\bleg\b', release_lower):
            has_eng_audio = True

    if info_hash and not skip_metadata and not has_eng_audio:
        try:
            from magnet.metadata import fetch_metadata_from_itorrents
            metadata = fetch_metadata_from_itorrents(info_hash)
            if metadata and metadata.get('name'):
                metadata_name = metadata.get('name', '').lower()
                if 'dual' in metadata_name or 'legendado' in metadata_name or 'legenda' in metadata_name or re.search(r'\bleg\b', metadata_name):
                    has_eng_audio = True
        except Exception:
            pass

    if info_hash and not skip_metadata and not has_eng_audio:
        try:
            from utils.text import get_cross_data_from_redis
            cross_data = get_cross_data_from_redis(info_hash)
            if cross_data and cross_data.get('magnet_processed'):
                cross_release = cross_data.get('magnet_processed')
                if cross_release and cross_release != 'N/A':
                    cross_release_lower = str(cross_release).lower()
                    if 'dual' in cross_release_lower or 'legendado' in cross_release_lower or 'legenda' in cross_release_lower or re.search(r'\bleg\b', cross_release_lower):
                        has_eng_audio = True
        except Exception:
            pass

    if audio_html_content and not has_eng_audio:
        if re.search(r'(?i)(?:Áudio|Idioma)\s*:?\s*(?:<[^>]+>)*\s*.*?(?:Inglês|Ingles|English)', audio_html_content, re.DOTALL):
            has_eng_audio = True

    if audio_info_from_html:
        audio_info_str = str(audio_info_from_html).lower()
        if 'japonês' in audio_info_str or 'japones' in audio_info_str or 'japanese' in audio_info_str or 'jap' in audio_info_str:
            has_japones_audio = True

    if magnet_processed and not has_japones_audio:
        release_lower = magnet_processed.lower()
        if 'japonês' in release_lower or 'japones' in release_lower or 'japanese' in release_lower or re.search(r'\bjap\b', release_lower):
            has_japones_audio = True

    if info_hash and not skip_metadata and not has_japones_audio:
        try:
            from magnet.metadata import fetch_metadata_from_itorrents
            metadata = fetch_metadata_from_itorrents(info_hash)
            if metadata and metadata.get('name'):
                metadata_name = metadata.get('name', '').lower()
                if 'japonês' in metadata_name or 'japones' in metadata_name or 'japanese' in metadata_name or re.search(r'\bjap\b', metadata_name):
                    has_japones_audio = True
        except Exception:
            pass

    if info_hash and not skip_metadata and not has_japones_audio:
        try:
            from utils.text import get_cross_data_from_redis
            cross_data = get_cross_data_from_redis(info_hash)
            if cross_data and cross_data.get('magnet_processed'):
                cross_release = cross_data.get('magnet_processed')
                if cross_release and cross_release != 'N/A':
                    cross_release_lower = str(cross_release).lower()
                    if 'japonês' in cross_release_lower or 'japones' in cross_release_lower or 'japanese' in cross_release_lower or re.search(r'\bjap\b', cross_release_lower):
                        has_japones_audio = True
        except Exception:
            pass

    tags_to_add = []
    if has_brazilian_audio and not has_brazilian:
        tags_to_add.append('[Brazilian]')
    if has_eng_audio and not has_eng:
        tags_to_add.append('[Eng]')
    if has_japones_audio and not has_jap:
        tags_to_add.append('[Jap]')

    if tags_to_add:
        if '[Brazilian]' in tags_to_add or '[Eng]' in tags_to_add:
            title = re.sub(r'\.?\.?DUAL(?![\.\s]?(?:5\.1|2\.0|7\.1))\.?\.?', '.', title, flags=re.IGNORECASE)
            title = re.sub(r'\.{2,}', '.', title)
            title = title.strip('.')
        if '[Brazilian]' in tags_to_add:
            title = re.sub(r'\.?\.?DUBLADO\.?\.?', '.', title, flags=re.IGNORECASE)
            title = re.sub(r'\.?\.?NACIONAL\.?\.?', '.', title, flags=re.IGNORECASE)
            title = re.sub(r'\.?\.?PORTUGUES\.?\.?', '.', title, flags=re.IGNORECASE)
            title = re.sub(r'\.?\.?PORTUGUÊS\.?\.?', '.', title, flags=re.IGNORECASE)
            title = re.sub(r'\.{2,}', '.', title)
            title = title.strip('.')
        if '[Jap]' in tags_to_add:
            title = re.sub(r'\.?\.?JAPONÊS\.?\.?', '.', title, flags=re.IGNORECASE)
            title = re.sub(r'\.?\.?JAPONES\.?\.?', '.', title, flags=re.IGNORECASE)
            title = re.sub(r'\.?\.?JAPANESE\.?\.?', '.', title, flags=re.IGNORECASE)
            title = re.sub(r'\.?\.?JAP\.?\.?', '.', title, flags=re.IGNORECASE)
            title = re.sub(r'\.{2,}', '.', title)
            title = title.strip('.')
        title = re.sub(r'\.?\.?LEGENDADO\.?\.?', '.', title, flags=re.IGNORECASE)
        title = re.sub(r'\.?\.?LEGENDA\.?\.?', '.', title, flags=re.IGNORECASE)
        title = re.sub(r'\.?\.?LEG\.?\.?', '.', title, flags=re.IGNORECASE)
        title = re.sub(r'\.{2,}', '.', title)
        title = title.strip('.')

        title = title.rstrip()
        title = f"{title} {' '.join(tags_to_add)}"

    result = title
    return result

def _extract_legenda_rede(doc: BeautifulSoup, article: Optional[BeautifulSoup] = None) -> str:
    legenda = ''
    root = article or doc

    for card in root.select('.spec-card-glass'):
        label_el = card.select_one('small')
        value_el = card.select_one('strong')
        if not label_el or not value_el:
            continue
        if re.search(r'legend', label_el.get_text(' ', strip=True), re.I):
            value = value_el.get_text(' ', strip=True)
            if value:
                return value

    if not article:
        article = doc.find('article') or doc

    info_div = article.find('div', id='informacoes') if hasattr(article, 'find') else None
    if not info_div:
        return legenda

    info_html = str(info_div)

    simple_legenda_match = re.search(r'(?i)<strong>Legendas?\s*:\s*</strong>\s*(?:<br\s*/?>)?\s*[\n\r\t\s]*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|Imdb|Vídeo|Áudio|Idioma|$)', info_html, re.DOTALL)
    if simple_legenda_match:
        legenda = simple_legenda_match.group(1).strip()
        legenda = html.unescape(legenda)
        legenda = re.sub(r'<[^>]+>', '', legenda).strip()
        legenda = re.sub(r'\s+', ' ', legenda).strip()
        stop_words = ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio', 'Idioma']
        for stop_word in stop_words:
            if stop_word in legenda:
                idx = legenda.index(stop_word)
                legenda = legenda[:idx].strip()
                break
        if legenda:
            return legenda

    simple_legenda_match = re.search(r'(?i)Legendas?\s*:\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|Imdb|Vídeo|Áudio|Idioma|$)', info_html, re.DOTALL)
    if simple_legenda_match:
        legenda = simple_legenda_match.group(1).strip()
        legenda = html.unescape(legenda)
        legenda = re.sub(r'<[^>]+>', '', legenda).strip()
        legenda = re.sub(r'\s+', ' ', legenda).strip()
        stop_words = ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio', 'Idioma']
        for stop_word in stop_words:
            if stop_word in legenda:
                idx = legenda.index(stop_word)
                legenda = legenda[:idx].strip()
                break
        if legenda:
            return legenda

    legenda_patterns = [
        r'(?i)<strong>Legendas?\s*:\s*</strong>\s*(?:<br\s*/?>)?\s*\n\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|$)',
        r'(?i)<strong>Legendas?\s*:\s*</strong>\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|$)',
        r'(?i)<b>Legendas?\s*:</b>\s*([^<]+?)(?:<br|</div|</p|</b|Nota|Tamanho|$)',
        r'(?i)<[^>]*>Legendas?\s*:\s*</[^>]*>([^<\n\r]+?)(?:<br|</div|</p|$)',
    ]

    for pattern in legenda_patterns:
        legenda_match = re.search(pattern, info_html, re.DOTALL)
        if legenda_match:
            legenda = legenda_match.group(1).strip()
            legenda = html.unescape(legenda)
            legenda = re.sub(r'<[^>]+>', '', legenda).strip()
            legenda = re.sub(r'\s+', ' ', legenda).strip()
            stop_words = ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio', 'Idioma']
            for stop_word in stop_words:
                if stop_word in legenda:
                    idx = legenda.index(stop_word)
                    legenda = legenda[:idx].strip()
                    break
            if legenda:
                return legenda

    for p in article.select('div#informacoes > p'):
        html_content = str(p)
        html_content_preserved = html_content.replace('\t', ' ')
        html_content_preserved = re.sub(r'<br\s*\/?>', '<br>', html_content_preserved)

        legenda_match = re.search(r'(?i)<strong>Legendas?\s*:\s*</strong>\s*(?:<br\s*/?>)?\s*[\n\r\t]*\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|$)', html_content_preserved, re.DOTALL)
        if not legenda_match:
            legenda_match = re.search(r'(?i)<strong>Legendas?\s*:\s*</strong>\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|$)', html_content_preserved, re.DOTALL)

        if legenda_match:
            legenda = legenda_match.group(1).strip()
            legenda = html.unescape(legenda)
            legenda = re.sub(r'<[^>]+>', '', legenda).strip()
            legenda = re.sub(r'\s+', ' ', legenda).strip()
            if legenda:
                return legenda

        legenda_match = re.search(r'(?i)<b>Legendas?\s*:</b>\s*([^<]+?)(?:<br|</div|</p|</b|$)', html_content_preserved, re.DOTALL)
        if legenda_match:
            legenda = legenda_match.group(1).strip()
            legenda = html.unescape(legenda)
            legenda = re.sub(r'<[^>]+>', '', legenda).strip()
            legenda = re.sub(r'\s+', ' ', legenda).strip()
            if legenda:
                return legenda

        legenda_match = re.search(r'(?i)Legendas?\s*:\s*(?:<br\s*/?>)?\s*([^<\n\r]+?)(?:<br|</div|</p|Nota|Tamanho|$)', html_content_preserved, re.DOTALL)
        if legenda_match:
            legenda = legenda_match.group(1).strip()
            legenda = html.unescape(legenda)
            legenda = re.sub(r'<[^>]+>', '', legenda).strip()
            legenda = re.sub(r'\s+', ' ', legenda).strip()
            if legenda:
                return legenda


        parts_by_br = html_content_preserved.split('<br>')
        for i, part in enumerate(parts_by_br):
            if re.search(r'(?i)<strong>Legendas?\s*:', part):
                match = re.search(r'(?i)</strong>\s*[\n\r\t]*\s*([^<\n\r]+?)(?:<br|$)', part, re.DOTALL)
                if match:
                    legenda = match.group(1).strip()
                    legenda = html.unescape(legenda)
                    legenda = re.sub(r'<[^>]+>', '', legenda).strip()
                    legenda = re.sub(r'\s+', ' ', legenda).strip()
                    if legenda:
                        return legenda
                if i + 1 < len(parts_by_br):
                    next_part = parts_by_br[i + 1]
                    next_part_clean = re.sub(r'<[^>]+>', '', next_part).strip()
                    if next_part_clean and next_part_clean not in ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio', 'Idioma']:
                        if not re.search(r'(?i)^\s*<strong>', next_part):
                            legenda = next_part_clean.strip()
                            return legenda
            line_clean = re.sub(r'<[^>]*>', '', part).strip()
            if 'Legendas:' in line_clean or 'Legenda:' in line_clean:
                parts = line_clean.split(':')
                if len(parts) > 1:
                    extracted = ':'.join(parts[1:]).strip()
                    if extracted:
                        legenda = extracted
                        return legenda
                if i + 1 < len(parts_by_br):
                    next_line = re.sub(r'<[^>]*>', '', parts_by_br[i + 1]).strip()
                    if next_line and next_line not in ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio']:
                        legenda = next_line
                        return legenda


    info_text = info_div.get_text(separator='\n')
    lines = info_text.split('\n')
    for i, line in enumerate(lines):
        line_clean = line.strip()
        if re.search(r'(?i)^Legendas?\s*:', line_clean):
            match = re.search(r'(?i)Legendas?\s*:\s*(.+?)$', line_clean)
            if match:
                legenda = match.group(1).strip()
                stop_words = ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio', 'Idioma']
                for stop_word in stop_words:
                    if stop_word in legenda:
                        idx = legenda.index(stop_word)
                        legenda = legenda[:idx].strip()
                        break
                if legenda:
                    return legenda
            if i + 1 < len(lines):
                next_line = lines[i + 1].strip()
                if next_line and next_line not in ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio', 'Idioma']:
                    if not re.search(r'(?i)^(Nota|Tamanho|Imdb|Vídeo|Áudio|Idioma)', next_line):
                        legenda = next_line.strip()
                        return legenda

    legenda_match = re.search(r'(?i)Legendas?\s*:\s*([^\n]+?)(?:\n|Nota|Tamanho|Imdb|Vídeo|Áudio|$)', info_text)
    if legenda_match:
        legenda = legenda_match.group(1).strip()
        legenda = re.sub(r'\s+', ' ', legenda).strip()
        stop_words = ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio', 'Idioma']
        for stop_word in stop_words:
            if stop_word in legenda:
                idx = legenda.index(stop_word)
                legenda = legenda[:idx].strip()
                break
        if legenda:
            return legenda

    for p in article.select('div#informacoes > p'):
        p_text = p.get_text(separator='\n')
        lines = p_text.split('\n')
        for i, line in enumerate(lines):
            line_clean = line.strip()
            if re.search(r'(?i)^Legendas?\s*:', line_clean):
                match = re.search(r'(?i)Legendas?\s*:\s*(.+?)$', line_clean)
                if match:
                    legenda = match.group(1).strip()
                    stop_words = ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio', 'Idioma']
                    for stop_word in stop_words:
                        if stop_word in legenda:
                            idx = legenda.index(stop_word)
                            legenda = legenda[:idx].strip()
                            break
                    if legenda:
                        return legenda
                if i + 1 < len(lines):
                    next_line = lines[i + 1].strip()
                    if next_line and next_line not in ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio', 'Idioma']:
                        if not re.search(r'(?i)^(Nota|Tamanho|Imdb|Vídeo|Áudio|Idioma)', next_line):
                            legenda = next_line.strip()
                            return legenda

        p_text_simple = p.get_text(separator=' ')
        legenda_match = re.search(r'(?i)Legendas?\s*:\s*([^\n\r]+?)(?:\s|$|Nota|Tamanho|Imdb|Vídeo|Áudio|Idioma)', p_text_simple)
        if legenda_match:
            legenda = legenda_match.group(1).strip()
            legenda = re.sub(r'\s+', ' ', legenda).strip()
            stop_words = ['Nota', 'Tamanho', 'Imdb', 'Vídeo', 'Áudio', 'Idioma']
            for stop_word in stop_words:
                if stop_word in legenda:
                    idx = legenda.index(stop_word)
                    legenda = legenda[:idx].strip()
                    break
            if legenda:
                return legenda

    return legenda

def _extract_legenda_bludv(doc: BeautifulSoup, content_div: Optional[BeautifulSoup] = None) -> str:
    legenda = ''

    if not content_div:
        content_div = doc.find('div', class_='content')
        if not content_div:
            content_div = doc.find('div', class_='entry-content')
        if not content_div:
            content_div = doc.find('article')

    if content_div:
        content_html = str(content_div)

        legenda_patterns = [
            r'(?i)Legendas?\s*:\s*([^<\n\r]+?)(?:<br|</div|</p|</span|Qualidade|Duração|Formato|Vídeo|Nota|Tamanho|IMDb|Áudio|Audio|$)',
            r'(?i)<[^>]*>Legendas?\s*:\s*</[^>]*>([^<\n\r]+?)(?:<br|</div|</p|Qualidade|$)',
        ]

        for pattern in legenda_patterns:
            legenda_match = re.search(pattern, content_html, re.DOTALL)
            if legenda_match:
                legenda = legenda_match.group(1).strip()
                legenda = html.unescape(legenda)
                legenda = re.sub(r'<[^>]+>', '', legenda).strip()
                legenda = re.sub(r'\s+', ' ', legenda).strip()
                stop_words = ['Nota', 'Tamanho', 'IMDb', 'Vídeo', 'Áudio', 'Audio', 'Qualidade', 'Duração', 'Formato']
                for stop_word in stop_words:
                    if stop_word in legenda:
                        idx = legenda.index(stop_word)
                        legenda = legenda[:idx].strip()
                        break
                if legenda:
                    return legenda

    return legenda

def _extract_legenda_comand(doc: BeautifulSoup, content_div: Optional[BeautifulSoup] = None) -> str:
    legenda = ''

    if not content_div:
        content_div = doc.find('div', class_='content')
        if not content_div:
            content_div = doc.find('div', class_='entry-content')
        if not content_div:
            content_div = doc.find('article')

    if content_div:
        content_html = str(content_div)

        legenda_patterns = [
            r'(?i)Legendas?\s*:\s*([^<\n\r]+?)(?:<br|</div|</p|</span|Canais|Fansub|Qualidade|Duração|Formato|Vídeo|Nota|Tamanho|IMDb|Áudio|Audio|Status|$)',
            r'(?i)<[^>]*>Legendas?\s*:\s*</[^>]*>([^<\n\r]+?)(?:<br|</div|</p|Canais|Fansub|Qualidade|$)',
            r'(?i)<strong>Legendas?\s*:\s*</strong>\s*(?:<br\s*/?>)?\s*\n\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|$)',
        ]

        for pattern in legenda_patterns:
            legenda_match = re.search(pattern, content_html, re.DOTALL)
            if legenda_match:
                legenda = legenda_match.group(1).strip()
                legenda = html.unescape(legenda)
                legenda = re.sub(r'<[^>]+>', '', legenda).strip()
                legenda = re.sub(r'\s+', ' ', legenda).strip()
                stop_words = ['Nota', 'Tamanho', 'IMDb', 'Vídeo', 'Áudio', 'Audio', 'Canais', 'Fansub', 'Qualidade', 'Duração', 'Formato', 'Status']
                for stop_word in stop_words:
                    if stop_word in legenda:
                        idx = legenda.index(stop_word)
                        legenda = legenda[:idx].strip()
                        break
                if legenda:
                    return legenda

    return legenda

def _extract_legenda_starck(doc: BeautifulSoup, **kwargs) -> str:
    legenda = ''

    capa = doc.find('div', class_='capa')
    if not capa:
        return legenda

    for p in capa.select('.post-description p'):
        html_content = str(p)
        text = ' '.join(span.get_text() for span in p.find_all('span'))

        legenda_patterns = [
            r'(?i)Legenda\s*:\s*([^<\n\r]+?)(?:<br|</p|</div|Nota|Tamanho|IMDb|Vídeo|Áudio|Idioma|$)',
            r'(?i)<[^>]*>Legenda\s*:\s*</[^>]*>([^<\n\r]+?)(?:<br|</p|</div|Nota|Tamanho|$)',
            r'(?i)Legendas?\s*:\s*([^<\n\r]+?)(?:<br|</p|</div|Nota|Tamanho|IMDb|Vídeo|Áudio|Idioma|$)',
        ]

        for pattern in legenda_patterns:
            legenda_match = re.search(pattern, html_content, re.DOTALL)
            if legenda_match:
                legenda = legenda_match.group(1).strip()
                legenda = html.unescape(legenda)
                legenda = re.sub(r'<[^>]+>', '', legenda).strip()
                legenda = re.sub(r'\s+', ' ', legenda).strip()
                stop_words = ['Nota', 'Tamanho', 'IMDb', 'Vídeo', 'Áudio', 'Idioma']
                for stop_word in stop_words:
                    if stop_word in legenda:
                        idx = legenda.index(stop_word)
                        legenda = legenda[:idx].strip()
                        break
                if legenda:
                    return legenda

        text_lower = text.lower()
        if 'legenda' in text_lower:
            legenda_match = re.search(r'(?i)legenda\s*:\s*([^\n\r]+?)(?:\n|Nota|Tamanho|IMDb|Vídeo|Áudio|Idioma|$)', text, re.DOTALL)
            if legenda_match:
                legenda = legenda_match.group(1).strip()
                legenda = re.sub(r'\s+', ' ', legenda).strip()
                if legenda:
                    return legenda

    return legenda

def _extract_legenda_tfilme(doc: BeautifulSoup, **kwargs) -> str:
    legenda = ''

    article = doc.find('article')
    if not article:
        return legenda

    content_div = article.find('div', class_='content')
    if not content_div:
        return legenda

    content_html = str(content_div)

    legenda_match = re.search(r'(?i)<b>Legenda:</b>\s*([^<]+?)(?:<br|</div|</p|</b|Tamanho|IMDb|Vídeo|Áudio|Idioma|$)', content_html)
    if legenda_match:
        legenda = legenda_match.group(1).strip()
        legenda = html.unescape(legenda)
        legenda = re.sub(r'<[^>]+>', '', legenda).strip()
        stop_words = ['Tamanho', 'IMDb', 'Vídeo', 'Áudio', 'Idioma']
        for stop_word in stop_words:
            if stop_word in legenda:
                idx = legenda.index(stop_word)
                legenda = legenda[:idx].strip()
                break
        if legenda:
            return legenda

    if not legenda:
        legenda_match = re.search(r'(?i)Legenda\s*:\s*([^<\n\r]+?)(?:<br|</div|</p|Tamanho|IMDb|Vídeo|Áudio|Idioma|$)', content_html)
        if legenda_match:
            legenda = legenda_match.group(1).strip()
            legenda = html.unescape(legenda)
            legenda = re.sub(r'<[^>]+>', '', legenda).strip()
            stop_words = ['Tamanho', 'IMDb', 'Vídeo', 'Áudio', 'Idioma']
            for stop_word in stop_words:
                if stop_word in legenda:
                    idx = legenda.index(stop_word)
                    legenda = legenda[:idx].strip()
                    break
            if legenda:
                return legenda

    return legenda

LEGENDA_EXTRACTORS = {
    'rede': _extract_legenda_rede,
    'bludv': _extract_legenda_bludv,
    'comand': _extract_legenda_comand,
    'starck': _extract_legenda_starck,
    'tfilme': _extract_legenda_tfilme,
}

def extract_legenda_from_page(doc: BeautifulSoup, scraper_type: Optional[str] = None, **kwargs) -> str:
    if not doc:
        return ''

    if scraper_type and scraper_type in LEGENDA_EXTRACTORS:
        try:
            extractor_func = LEGENDA_EXTRACTORS[scraper_type]
            return extractor_func(doc, **kwargs)
        except Exception as e:
            logger.debug(f"Erro ao extrair legenda com função específica de {scraper_type}: {e}")

    return ''

def determine_legend_info(legenda: str, magnet_processed: Optional[str] = None, info_hash: Optional[str] = None, skip_metadata: bool = False) -> Optional[str]:

    if legenda:
        legenda_original = legenda.strip()
        legenda_lower = legenda_original.lower()

        if legenda_original.upper() in ['S/L', 'S.L.'] or re.match(r'^\s*s[/\.]l\s*$', legenda_lower):
            return legenda_original.upper() if legenda_original.upper() in ['S/L', 'S.L.'] else legenda_original

        valores_detectados = []

        if 's/l' in legenda_lower or 's.l.' in legenda_lower or re.search(r'\bs[/\.]l\b', legenda_lower):
            if 'S/L' in legenda_original:
                valores_detectados.append('S/L')
            elif 'S.L.' in legenda_original:
                valores_detectados.append('S.L.')
            else:
                valores_detectados.append('legendado')

        if ('português' in legenda_lower or 'portugues' in legenda_lower or
            'pt-br' in legenda_lower or 'ptbr' in legenda_lower or
            'pt br' in legenda_lower or re.search(r'\bpt\s*[-:]?\s*br\b', legenda_lower)):
            valores_detectados.append('Português')

        if ('inglês' in legenda_lower or 'ingles' in legenda_lower or
            'english' in legenda_lower or re.search(r'\beng\b', legenda_lower)):
            valores_detectados.append('Inglês')

        if ('espanhol' in legenda_lower or 'espanol' in legenda_lower or
            'spanish' in legenda_lower or re.search(r'\besp\b', legenda_lower)):
            valores_detectados.append('Espanhol')

        if ('japonês' in legenda_lower or 'japones' in legenda_lower or
            'japanese' in legenda_lower or re.search(r'\bjap\b', legenda_lower)):
            valores_detectados.append('Japonês')

        valores_detectados = valores_detectados[:3]

        if valores_detectados:
            return ', '.join(valores_detectados) if len(valores_detectados) > 1 else valores_detectados[0]

    if magnet_processed:
        release_lower = magnet_processed.lower()
        if 'legendado' in release_lower or 'legenda' in release_lower or re.search(r'\bleg\b', release_lower):
            return 'legendado'

    if info_hash and not skip_metadata:
        try:
            from magnet.metadata import fetch_metadata_from_itorrents
            metadata = fetch_metadata_from_itorrents(info_hash)
            if metadata and metadata.get('name'):
                metadata_name = metadata.get('name', '').lower()
                if 'legendado' in metadata_name or 'legenda' in metadata_name or re.search(r'\bleg\b', metadata_name):
                    return 'legendado'
        except Exception:
            pass

    if info_hash and not skip_metadata:
        try:
            from utils.text import get_cross_data_from_redis
            cross_data = get_cross_data_from_redis(info_hash)
            if cross_data and cross_data.get('magnet_processed'):
                cross_release = cross_data.get('magnet_processed')
                if cross_release and cross_release != 'N/A':
                    cross_release_lower = str(cross_release).lower()
                    if 'legendado' in cross_release_lower or 'legenda' in cross_release_lower or re.search(r'\bleg\b', cross_release_lower):
                        return 'legendado'
        except Exception:
            pass

    return None

def determine_legend_presence(legend_info_from_html: Optional[str] = None, audio_html_content: Optional[str] = None, magnet_processed: Optional[str] = None, info_hash: Optional[str] = None, skip_metadata: bool = False) -> bool:
    has_legenda = False

    if legend_info_from_html:
        legend_info_str = str(legend_info_from_html).lower()
        if 'legendado' in legend_info_str or 's/l' in legend_info_str or 's.l.' in legend_info_str or re.search(r'\bs[/\.]l\b', legend_info_str):
            has_legenda = True
            return has_legenda

    if audio_html_content and not has_legenda:
        if re.search(r'(?i)(?:legendado|legenda|\bleg\b|s[/\.]l\b)', audio_html_content):
            has_legenda = True
            return has_legenda

    if magnet_processed and not has_legenda:
        release_lower = magnet_processed.lower()
        if 'legendado' in release_lower or 'legenda' in release_lower or re.search(r'\bleg\b', release_lower):
            has_legenda = True
            return has_legenda

    if info_hash and not skip_metadata and not has_legenda:
        try:
            from magnet.metadata import fetch_metadata_from_itorrents
            metadata = fetch_metadata_from_itorrents(info_hash)
            if metadata and metadata.get('name'):
                metadata_name = metadata.get('name', '').lower()
                if 'legendado' in metadata_name or 'legenda' in metadata_name or re.search(r'\bleg\b', metadata_name):
                    has_legenda = True
                    return has_legenda
        except Exception:
            pass

    if info_hash and not skip_metadata and not has_legenda:
        try:
            from utils.text import get_cross_data_from_redis
            cross_data = get_cross_data_from_redis(info_hash)
            if cross_data and cross_data.get('magnet_processed'):
                cross_release = cross_data.get('magnet_processed')
                if cross_release and cross_release != 'N/A':
                    cross_release_lower = str(cross_release).lower()
                    if 'legendado' in cross_release_lower or 'legenda' in cross_release_lower or re.search(r'\bleg\b', cross_release_lower):
                        has_legenda = True
                        return has_legenda
        except Exception:
            pass

    return has_legenda
