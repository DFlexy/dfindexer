# Copyright (c) 2025 DFlexy · https://github.com/DFlexy

import html
import json
import re
import time
import logging
from typing import List, Dict, Optional, Tuple
from urllib.parse import quote, urljoin, urlparse
import requests
from bs4 import BeautifulSoup
from app.config import Config
from scraper.base import BaseScraper
from scraper.base import SiteConfig
from utils.http import get_proxy_dict, get_proxy_url, is_proxy_local
from magnet.parser import MagnetParser
from utils.text import find_year_from_text, find_sizes_from_text, remove_accents
from utils.parsing import detect_audio_from_html
from utils.log import ScraperLogContext
from utils.parsing import decode_data_u

logger = logging.getLogger(__name__)

_log_ctx = ScraperLogContext("Starck", logger)

SITE = SiteConfig(
    # Endereço do site: ajuste aqui se o domínio mudar.
    url="https://www.starckfilmes-v35.com/",
    caminho_busca="?s=",
    paginacao="page/{}/",
    seletores={
        "catalogo": "div.post-catalog, div.home.post-catalog",
        "card": ".item",
        "card_conteudo": "div.sub-item",
        "link_do_card_contem": "catalog",
        "post": "div.post",
        "capa": "div.capa",
        "titulo": ".post-description > h2",
        "ficha_paragrafos": ".post-description p",
        "titulo_alternativo": "h2.post-title",
        "botoes_download": ".post-buttons",
    },
)

_RE_STARCK_DATA_U_DQ = re.compile(r'data-u\s*=\s*"([^"]*)"', re.I)
_RE_STARCK_DATA_U_SQ = re.compile(r"data-u\s*=\s*'([^']*)'", re.I)

_GATE_SOFT_MARKERS = (
    'createGenericNotification',
    'Análise de acesso',
    'Comunicado Importante',
    'Ir para o novo site',
    'sendVerification',
    'unshuffleString',
    'Verificação de Segurança',
    'Confirmo que sou um usuário humano',
    'Continuar para o site',
    'Verificação Automática',
    'Verificação concluída',
)
_DEFAULT_TIME_MONIT = '14542588'
_DEFAULT_VERIFY_PATH = '/current-address'
_TIME_MONIT_RE = re.compile(
    r'["\']?timeMonit["\']?\s*:\s*["\']([^"\']+)["\']',
    re.I,
)
_RE_JS_PATH_LITERAL = re.compile(r'["\'](/?[A-Za-z0-9_./-]{6,64})["\']')


def _unshuffle_string(text: str) -> str:
    if not text or not str(text).strip():
        return ''
    s = str(text).strip()
    if (len(s) >= 2) and ((s[0] == s[-1]) and s[0] in '"\''):
        s = s[1:-1]
    length = len(s)
    if length == 0:
        return ''
    used = [False] * length
    out = [''] * length
    n = 0
    for t in range(length):
        while used[n]:
            n = (n + 1) % length
        used[n] = True
        out[t] = s[n]
        n = (n + 3) % length
    return ''.join(out)


def _normalize_verify_path(path: str) -> Optional[str]:
    if not path:
        return None
    p = str(path).strip()
    if (len(p) >= 2) and ((p[0] == p[-1]) and p[0] in '"\''):
        p = p[1:-1].strip()
    if not p:
        return None
    if not p.startswith('/'):
        p = '/' + p
    if '://' in p or '?' in p or '#' in p or ' ' in p:
        return None
    return p


def _is_current_address_path(path: str) -> bool:
    norm = _normalize_verify_path(path)
    return bool(norm) and norm.rstrip('/').lower() == _DEFAULT_VERIFY_PATH


def _scan_verify_path_candidates(chunk: str) -> Tuple[Optional[str], Optional[str]]:
    if not chunk:
        return None, None
    fallback = None
    seen: set = set()
    for match in _RE_JS_PATH_LITERAL.finditer(chunk):
        raw = match.group(1)
        if raw in seen:
            continue
        seen.add(raw)
        for candidate in (raw, _unshuffle_string(raw)):
            if not candidate:
                continue
            if _is_current_address_path(candidate):
                return _DEFAULT_VERIFY_PATH, None
            norm = _normalize_verify_path(candidate)
            if not norm:
                continue
            leaf = norm.rsplit('/', 1)[-1]
            if '.' in leaf:
                continue
            if fallback is None and 6 <= len(norm) <= 48:
                fallback = norm
    return None, fallback


def _discover_starck_verify_path(html_content: str) -> Optional[str]:
    if not html_content:
        return None
    if _DEFAULT_VERIFY_PATH in html_content:
        return _DEFAULT_VERIFY_PATH

    known, _ = _scan_verify_path_candidates(html_content)
    if known:
        return known

    idx = html_content.find('timeMonit')
    if idx >= 0:
        window = html_content[max(0, idx - 400): idx + 3000]
        known, near = _scan_verify_path_candidates(window)
        if known:
            return known
        if near:
            return near
    return None


def _has_starck_catalog_html(html_content: str) -> bool:
    if not html_content:
        return False
    if 'post-catalog' in html_content and '/catalog/' in html_content:
        return True
    if 'sub-item' in html_content and '/catalog/' in html_content:
        return True
    if 'post-buttons' in html_content or 'data-u=' in html_content:
        return True
    if 'class="post"' in html_content or "class='post'" in html_content:
        return True
    return False


def _soft_gate_score(html_content: str) -> int:
    score = sum(1 for marker in _GATE_SOFT_MARKERS if marker in html_content)
    low = html_content.lower()
    if 'verifica' in low and (
        'humano' in low or 'segurança' in low or 'seguranca' in low or 'acesso' in low
    ):
        score += 1
    return score


def _is_starck_gate_page(html_content: str) -> bool:
    if not html_content:
        return False
    if _has_starck_catalog_html(html_content):
        return False

    has_time_monit = 'timeMonit' in html_content
    verify_path = _discover_starck_verify_path(html_content)

    if has_time_monit or verify_path:
        return True

    return _soft_gate_score(html_content) >= 2


def _extract_time_monit(html_content: str) -> str:
    match = _TIME_MONIT_RE.search(html_content or '')
    return match.group(1) if match else _DEFAULT_TIME_MONIT


def _resolve_starck_verify_url(origin: str, html_content: str) -> str:
    path = _discover_starck_verify_path(html_content) or _DEFAULT_VERIFY_PATH
    return urljoin(f'{origin.rstrip("/")}/', path.lstrip('/'))


def _invalidate_starck_gate_cache(redis, url: str) -> None:
    try:
        from cache.store import get_http_cache
        from cache.store import html_long_key, html_short_key

        get_http_cache().delete(url)
        if redis:
            redis.delete(html_long_key(url))
            redis.delete(html_short_key(url))
    except Exception:
        pass


_STARCK_VERSION_RE = re.compile(r'(?i)(starckfilmes-v)(\d+)')
_STARCK_VERSION_STEPS = 3
_STARCK_VERSION_TIMEOUT = 2


def _normalize_starck_base_url(url: str) -> Optional[str]:
    if not url or not url.startswith('http'):
        return None
    parsed = urlparse(url.strip())
    if not parsed.scheme or not parsed.netloc:
        return None
    return f'{parsed.scheme}://{parsed.netloc}/'


def _starck_version_urls(base_url: str) -> List[str]:
    normalized = _normalize_starck_base_url(base_url) or base_url
    parsed = urlparse(normalized)
    match = _STARCK_VERSION_RE.search(parsed.netloc)
    if not match:
        return [normalized]
    number = int(match.group(2))
    urls = []
    for step in range(0, _STARCK_VERSION_STEPS + 1):
        host = (
            parsed.netloc[:match.start()]
            + match.group(1)
            + str(number + step)
            + parsed.netloc[match.end():]
        )
        urls.append(f'{parsed.scheme}://{host}/')
    return urls


def _rewrite_starck_host(url: str, base_url: str) -> str:
    if not url or not str(url).startswith('http'):
        return url
    parsed = urlparse(url)
    base = urlparse(base_url)
    if not _STARCK_VERSION_RE.search(parsed.netloc) or not _STARCK_VERSION_RE.search(base.netloc):
        return url
    if parsed.netloc == base.netloc and parsed.scheme == base.scheme:
        return url
    return parsed._replace(scheme=base.scheme, netloc=base.netloc).geturl()


def _post_starck_verification_requests(
    session: requests.Session,
    verify_url: str,
    origin: str,
    referer: str,
    time_monit: str,
) -> Optional[str]:
    headers = {
        'Content-Type': 'application/json; charset=UTF-8',
        'Accept': '*/*',
        'Origin': origin,
        'Referer': referer,
    }
    payload = json.dumps({'timeMonit': time_monit})
    base_timeout = max(Config.HTTP_REQUEST_TIMEOUT, 30)
    max_attempts = 3

    for attempt in range(1, max_attempts + 1):
        try:
            response = session.post(
                verify_url,
                data=payload,
                headers=headers,
                timeout=base_timeout,
            )
            break
        except requests.exceptions.ReadTimeout as e:
            if attempt < max_attempts:
                _log_ctx.warning(
                    'Timeout na verificação de acesso (tentativa {}/{}), retentando: {}',
                    attempt, max_attempts, type(e).__name__,
                )
                time.sleep(1.0 * attempt)
                continue
            _log_ctx.warning(
                'Timeout na verificação de acesso após {} tentativas para {}',
                max_attempts, verify_url,
            )
            return None
        except requests.exceptions.RequestException as e:
            _log_ctx.warning(
                'Erro de rede na verificação de acesso: {} para {}',
                type(e).__name__, verify_url,
            )
            return None
    else:
        return None

    if not response.ok:
        _log_ctx.warning(
            'Verificação de acesso retornou HTTP {} para {}',
            response.status_code,
            verify_url,
        )
        return None
    return _unshuffle_string(response.text)


def _post_starck_verification_flaresolverr(
    flaresolverr_client,
    session_id: str,
    verify_url: str,
    referer: str,
    time_monit: str,
) -> Optional[str]:
    payload = {
        'cmd': 'request.post',
        'url': verify_url,
        'session': session_id,
        'postData': json.dumps({'timeMonit': time_monit}),
        'headers': {
            'Content-Type': 'application/json; charset=UTF-8',
            'Referer': referer,
        },
        'maxTimeout': 60000,
    }
    proxy_url = get_proxy_url()
    if proxy_url:
        payload['proxy'] = proxy_url
    proxy_dict = get_proxy_dict() if not is_proxy_local() else None
    try:
        response = requests.post(
            flaresolverr_client.api_url,
            json=payload,
            timeout=90,
            headers={'Content-Type': 'application/json'},
            proxies=proxy_dict if proxy_dict else None,
        )
        response.raise_for_status()
        result = response.json()
        if result.get('status') != 'ok':
            _log_ctx.warning(
                'FlareSolverr falhou na verificação: {}',
                result.get('message', 'erro desconhecido'),
            )
            return None
        body = result.get('solution', {}).get('response', '')
        return _unshuffle_string(body) if body else None
    except Exception as e:
        _log_ctx.warning('Erro na verificação via FlareSolverr: {}', type(e).__name__)
        return None


def _bypass_starck_access(
    session: requests.Session,
    url: str,
    html_content: str,
    referer: Optional[str] = None,
    flaresolverr_client=None,
    flaresolverr_base_url: Optional[str] = None,
    is_test: bool = False,
) -> Optional[str]:
    parsed = urlparse(url)
    origin = f'{parsed.scheme}://{parsed.netloc}'
    verify_url = _resolve_starck_verify_url(origin, html_content)
    page_referer = referer or url
    time_monit = _extract_time_monit(html_content)

    resolved: Optional[str] = None
    if flaresolverr_client and flaresolverr_base_url:
        fs_session = flaresolverr_client.get_or_create_session(
            flaresolverr_base_url,
        )
        if fs_session:
            resolved = _post_starck_verification_flaresolverr(
                flaresolverr_client,
                fs_session,
                verify_url,
                page_referer,
                time_monit,
            )

    if resolved is None:
        resolved = _post_starck_verification_requests(
            session,
            verify_url,
            origin,
            page_referer,
            time_monit,
        )

    if resolved is None:
        return None
    if resolved and 'http' in resolved.lower():
        return resolved
    return ''


def _apply_resolved_base_url(scraper: 'StarckScraper', resolved_url: str) -> None:
    new_base = _normalize_starck_base_url(resolved_url)
    if not new_base:
        return
    current = _normalize_starck_base_url(scraper.base_url)
    if current and urlparse(new_base).netloc == urlparse(current).netloc:
        return
    scraper.base_url = new_base


def _starck_season_from_title(page_title: str) -> str:
    text = remove_accents(page_title or '').lower().replace('ª', 'a').replace('º', 'o')
    match = re.search(r'(\d{1,2})\s*a?\s*temporada', text)
    if not match:
        match = re.search(r'temporada\s*(\d{1,2})', text)
    if not match:
        return ''
    number = int(match.group(1))
    if number <= 0 or number > 99:
        return ''
    return str(number).zfill(2)


def _starck_episode_code(label: str, season: str) -> str:
    if not season:
        return ''
    text = re.sub(r'\s+', ' ', remove_accents(label or '').lower())
    match = re.search(
        r'episodio?s?\s*(\d{1,2})\s*(?:ao|ate|a|e)\s*(\d{1,2})',
        text,
    )
    if match:
        start = int(match.group(1))
        end = int(match.group(2))
        if 0 < start < end <= 99:
            return f"S{season}E{start:02d}-{end:02d}"
    match = re.search(r'episodio\s*(\d{1,2})', text)
    if match:
        episode = int(match.group(1))
        if 0 < episode <= 99:
            return f"S{season}E{episode:02d}"
    return ''


def _starck_quality_token(text: str) -> str:
    match = re.search(r'(?i)\b(2160p|1080p|720p|480p|4k)\b', text or '')
    return match.group(1).lower() if match else ''


def _starck_magnet_with_display_name(magnet: str, display_name: str) -> str:
    if not magnet or not display_name:
        return magnet
    if re.search(r'(?:^|[?&])dn=', magnet, re.I):
        return magnet
    return magnet + '&dn=' + quote(display_name)


def _starck_raw_data_u_values(page_html: str) -> List[str]:
    if not page_html:
        return []
    low = page_html.lower()
    i = low.find('post-buttons')
    if i < 0:
        chunk = page_html
    else:
        j = low.find('post-content', i + 1)
        chunk = page_html[i:j] if j > i else page_html[i : i + 900000]
    out: List[str] = []
    seen = set()
    for rx in (_RE_STARCK_DATA_U_DQ, _RE_STARCK_DATA_U_SQ):
        for m in rx.finditer(chunk):
            v = m.group(1).strip()
            if v and v not in seen:
                seen.add(v)
                out.append(v)
    return out

class StarckScraper(BaseScraper):
    SITE = SITE
    SCRAPER_TYPE = "starck"
    DISPLAY_NAME = "Starck"

    def __init__(self, base_url: Optional[str] = None, use_flaresolverr: bool = False):
        super().__init__(base_url, use_flaresolverr)
        self._gate_bypass_attempted: set = set()

    def _open_first_connection(self) -> None:
        candidates = _starck_version_urls(self.base_url)
        no_retry = requests.adapters.HTTPAdapter(max_retries=0)
        self.session.mount('http://', no_retry)
        self.session.mount('https://', no_retry)
        last_error: Optional[Exception] = None
        try:
            for index, candidate in enumerate(candidates):
                try:
                    response = self.session.get(
                        candidate,
                        timeout=_STARCK_VERSION_TIMEOUT,
                        headers={'Referer': candidate},
                        stream=True,
                    )
                    response.close()
                except (requests.exceptions.Timeout, requests.exceptions.ConnectionError) as exc:
                    last_error = exc
                    continue
                if index:
                    _log_ctx.info('Endereço não respondeu em 2s, usando {}', candidate)
                self.base_url = candidate
                return
            if last_error:
                raise last_error
            raise requests.exceptions.ConnectionError('starck indisponível')
        finally:
            self.session.mount('http://', self._http_adapter)
            self.session.mount('https://', self._http_adapter)

    def _fetch_document(self, url: str, referer: str = ''):
        if not self._ensure_site_online():
            return None
        url = _rewrite_starck_host(url, self.base_url)
        if referer:
            referer = _rewrite_starck_host(referer, self.base_url)
        soup = super()._fetch_document(url, referer)
        page_html = self._get_fetched_html() or ''

        if not _is_starck_gate_page(page_html):
            return soup

        gate_key = url.rstrip('/').lower()
        if gate_key in self._gate_bypass_attempted:
            _log_ctx.warning('Página de verificação persistente após bypass: {}', url[:80])
            return None
        self._gate_bypass_attempted.add(gate_key)

        _invalidate_starck_gate_cache(self.redis, url)

        resolved = _bypass_starck_access(
            session=self.session,
            url=url,
            html_content=page_html,
            referer=referer or self.base_url,
            flaresolverr_client=self.flaresolverr_client if self.use_flaresolverr else None,
            flaresolverr_base_url=self.base_url,
            is_test=self._is_test,
        )
        if resolved is None:
            _log_ctx.warning('Falha ao passar pela verificação de acesso')
            return None

        if resolved:
            _apply_resolved_base_url(self, resolved)

        return super()._fetch_document(url, referer)
    
    
    def _extract_links_from_page(self, doc: BeautifulSoup) -> List[str]:
        links = []
        seen_hrefs = set()
        
        catalog_div = doc.select_one(SITE.seletores["catalogo"])
        if not catalog_div:
            catalog_div = doc
        
        items = catalog_div.select(SITE.seletores["card"])
        
        for item in items:

            sub_item = item.select_one(SITE.seletores["card_conteudo"])
            if not sub_item:
                continue
            
            link_hint = SITE.seletores["link_do_card_contem"]
            all_links = sub_item.find_all('a', href=lambda h: h and link_hint in h)
            link_elem = None
            
            for link in all_links:
                parent_h3 = link.find_parent('h3')
                title_attr = link.get('title')
                
                if not parent_h3 and title_attr and title_attr.strip():
                    link_elem = link
                    break
            
            if link_elem:
                href = link_elem.get('href')
                title_attr = link_elem.get('title')
                
                if href and title_attr and title_attr.strip():
                    if not href.startswith('http'):
                        href = urljoin(self.base_url, href)
                    
                    if href not in seen_hrefs:
                        links.append(href)
                        seen_hrefs.add(href)
        
        _log_ctx.debug(f"Encontrados {len(items)} itens na página e extraídos {len(links)} links únicos")
        return links
    
    
    def _extract_search_results(self, doc: BeautifulSoup) -> List[str]:
        links = []
        seen_hrefs = set()
        
        catalog_div = doc.select_one(SITE.seletores["catalogo"])
        if not catalog_div:
            catalog_div = doc
        
        for item in catalog_div.select(SITE.seletores["card"]):

            sub_item = item.select_one(SITE.seletores["card_conteudo"])
            if not sub_item:
                continue
            
            link_hint = SITE.seletores["link_do_card_contem"]
            link_elem = sub_item.find('a', href=lambda h: h and link_hint in h, title=lambda t: t and t.strip())
            
            if link_elem:
                href = link_elem.get('href')
                title_attr = link_elem.get('title')
                
                if href and title_attr and title_attr.strip():
                    if not href.startswith('http'):
                        href = urljoin(self.base_url, href)
                    
                    if href not in seen_hrefs:
                        links.append(href)
                        seen_hrefs.add(href)
        
        return links
    
    def _filter_links_by_result_titles(self, doc: BeautifulSoup, links: List[str], query: str) -> List[str]:
        return links

    def _get_torrents_from_page(self, link: str) -> List[Dict]:
        absolute_link = urljoin(self.base_url, link) if link and not link.startswith('http') else link
        doc = self.get_document(absolute_link, self.base_url)
        if not doc:
            return []
        
        from utils.parsing import extract_date_from_page
        date = extract_date_from_page(doc, absolute_link, self.SCRAPER_TYPE)
        
        post = doc.select_one(SITE.seletores["post"])
        if not post:
            self._log_structure_miss(absolute_link, SITE.seletores["post"])
            return []
        
        capa = post.select_one(SITE.seletores["capa"])
        if not capa:
            self._log_structure_miss(absolute_link, SITE.seletores["capa"])
            return []
        
        page_title = ''
        title_elem = capa.select_one(SITE.seletores["titulo"])
        if title_elem:
            page_title = title_elem.get_text(strip=True)
        
        original_title = ''
        for p in capa.select(SITE.seletores["ficha_paragrafos"]):
            spans = p.find_all('span')
            if len(spans) >= 2:
                if 'Nome Original:' in spans[0].get_text():
                    original_title = spans[1].get_text(strip=True)
                    break
        
        title_translated_processed = ''
        for p in capa.select(SITE.seletores["ficha_paragrafos"]):
            spans = p.find_all('span')
            if len(spans) >= 2:
                span_text = spans[0].get_text()
                if 'Título Traduzido:' in span_text or 'Titulo Traduzido:' in span_text:
                    span2 = spans[1]
                    for tag in span2.find_all(['strong', 'em', 'b', 'i']):
                        tag.unwrap()
                    title_translated_processed = span2.get_text(strip=True)
                    title_translated_processed = html.unescape(title_translated_processed)
                    from utils.text import clean_title_translated_processed
                    title_translated_processed = clean_title_translated_processed(title_translated_processed)
                    break
        
        if not title_translated_processed:
            post_title_elem = capa.select_one(SITE.seletores["titulo_alternativo"])
            if post_title_elem:
                title_translated_processed = post_title_elem.get_text(strip=True)
                title_translated_processed = html.unescape(title_translated_processed)
                from utils.text import clean_title_translated_processed
                title_translated_processed = clean_title_translated_processed(title_translated_processed)
        
        if title_translated_processed:
            title_translated_processed = re.sub(r'<[^>]+>', '', title_translated_processed)
            title_translated_processed = html.unescape(title_translated_processed)
            from utils.text import clean_title_translated_processed
            title_translated_processed = clean_title_translated_processed(title_translated_processed)
        
        if self._should_skip_page_by_query(
            page_title, original_title, title_translated_processed, absolute_link,
        ):
            return []

        year = ''
        sizes = []
        imdb = ''
        audio_info = ''
        audio_html_content = ''
        all_paragraphs_html = []
        for p in capa.select(SITE.seletores["ficha_paragrafos"]):
            text = ' '.join(span.get_text() for span in p.find_all('span'))
            html_content = str(p)
            all_paragraphs_html.append(html_content)
            y = find_year_from_text(text, page_title)
            if y:
                year = y
            sizes.extend(find_sizes_from_text(text))
            
            if not audio_info:
                audio_info = detect_audio_from_html(html_content)
        
        if all_paragraphs_html:
            audio_html_content = ' '.join(all_paragraphs_html)
        
        all_links = post.select('a[href]')

        magnet_links: List[str] = []
        seen_hashes: set = set()
        seen_data_u: set = set()

        def _add_magnet(magnet: str) -> None:
            if not magnet or not magnet.startswith('magnet:'):
                return
            try:
                key = MagnetParser.parse(magnet)['info_hash'].lower()
            except Exception:
                key = magnet
            if key in seen_hashes:
                return
            seen_hashes.add(key)
            magnet_links.append(magnet)

        def _append_decoded_magnets_from_data_u_values(values: List[str]) -> None:
            for data_u_value in values:
                v = html.unescape(data_u_value.strip())
                if not v or v in seen_data_u:
                    continue
                seen_data_u.add(v)
                decoded_magnet = decode_data_u(v)
                if decoded_magnet:
                    _add_magnet(decoded_magnet)

        buttons_root = post.select_one(SITE.seletores["botoes_download"]) or post
        season_code = _starck_season_from_title(page_title)
        dual_section = False
        for block in buttons_root.find_all(['h3', 'p']):
            if block.name == 'h3':
                heading = remove_accents(block.get_text(' ', strip=True)).lower()
                dual_section = 'dual' in heading
                continue
            data_elem = block.select_one('[data-u]')
            if not data_elem:
                continue
            data_u_value = html.unescape((data_elem.get('data-u') or '').strip())
            if not data_u_value or data_u_value in seen_data_u:
                continue
            decoded_magnet = decode_data_u(data_u_value)
            if not decoded_magnet or not decoded_magnet.startswith('magnet:'):
                continue
            seen_data_u.add(data_u_value)
            try:
                display_name = MagnetParser.parse(decoded_magnet).get('display_name') or ''
            except Exception:
                display_name = ''
            if not display_name.strip():
                label = block.get_text(' ', strip=True)
                episode_code = _starck_episode_code(label, season_code)
                quality = _starck_quality_token(data_elem.get_text(' ', strip=True) or label)
                name_parts = [episode_code]
                if year:
                    name_parts.append(str(year))
                name_parts.append('WEB-DL')
                if quality:
                    name_parts.append(quality)
                if dual_section:
                    name_parts.append('DUAL')
                synthetic = '.'.join(part for part in name_parts if part)
                decoded_magnet = _starck_magnet_with_display_name(decoded_magnet, synthetic)
            _add_magnet(decoded_magnet)

        page_html = self._get_fetched_html()
        _append_decoded_magnets_from_data_u_values(_starck_raw_data_u_values(page_html))

        for link in all_links:
            if link.get('data-u'):
                continue
            href = link.get('href', '')
            if not href or 'get.php' in href.lower():
                continue
            resolved_magnet = self._resolve_link(href)
            if not resolved_magnet:
                continue
            try:
                display_name = MagnetParser.parse(resolved_magnet).get('display_name') or ''
            except Exception:
                display_name = ''
            in_buttons = buttons_root is not None and any(parent is buttons_root for parent in link.parents)
            if not display_name.strip() and in_buttons:
                button = link.find_parent('span', class_='btn-down')
                paragraph = link.find_parent('p')
                if paragraph:
                    label = paragraph.get_text(' ', strip=True)
                elif button:
                    label = button.get_text(' ', strip=True)
                else:
                    label = link.get_text(' ', strip=True)
                episode_code = _starck_episode_code(label, season_code)
                quality = _starck_quality_token(label)
                dual = dual_section or ('dual' in remove_accents(label).lower())
                name_parts = []
                if episode_code:
                    name_parts.append(episode_code)
                elif original_title:
                    name_parts.append(re.sub(r'\s+', '.', original_title.strip()))
                if year:
                    name_parts.append(str(year))
                name_parts.append('WEB-DL')
                if quality:
                    name_parts.append(quality)
                if dual:
                    name_parts.append('DUAL')
                synthetic = '.'.join(part for part in name_parts if part)
                resolved_magnet = _starck_magnet_with_display_name(resolved_magnet, synthetic)
            _add_magnet(resolved_magnet)

        if not magnet_links:

            return []
        
        from utils.parsing import extract_legenda_from_page, determine_legend_info
        legenda = extract_legenda_from_page(doc, scraper_type='starck')
        legend_info = determine_legend_info(legenda) if legenda else None

        from core.torrent_builder import build_torrents_from_magnets
        return build_torrents_from_magnets(
            magnet_links=magnet_links,
            sizes=sizes,
            page_title=page_title,
            original_title=original_title,
            title_translated_processed=title_translated_processed,
            year=year,
            imdb=imdb,
            audio_info=audio_info,
            audio_html_content=audio_html_content if audio_html_content else None,
            absolute_link=absolute_link,
            date=date,
            legend_info=legend_info,
            skip_metadata=self._skip_metadata,
            doc=doc,
            scraper_type=self.SCRAPER_TYPE,
            log_ctx=_log_ctx,
        )
