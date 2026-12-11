# Copyright (c) 2025 DFlexy · https://github.com/DFlexy

import hashlib
import json
import logging
import threading
import time
from typing import Any, Dict, Optional, TYPE_CHECKING

from app.config import Config

def url_hash(url: str) -> str:
    return hashlib.md5(url.encode('utf-8')).hexdigest()

def html_long_key(url: str) -> str:
    return f"html:long:{url_hash(url)}"

def html_short_key(url: str) -> str:
    return f"html:short:{url_hash(url)}"

def html_failure_key(url: str) -> str:
    return f"html:failure:{url_hash(url)}"

def metadata_key(info_hash: str) -> str:
    return f"metadata:data:{info_hash.lower()}"

def metadata_failure_key(info_hash: str) -> str:
    return f"metadata:failure:{info_hash.lower()}"

def metadata_failure503_key(info_hash: str) -> str:
    return f"metadata:failure503:{info_hash.lower()}"

def tracker_key(info_hash: str) -> str:
    return f"tracker:data:{info_hash.lower()}"

def tracker_list_key() -> str:
    return "tracker:list:"

def imdb_key(info_hash: str) -> str:
    return f"imdb:hash:{info_hash.lower()}"

def imdb_title_key(base_title: str) -> str:
    normalized = base_title.lower().strip()
    normalized = ' '.join(normalized.split())
    title_hash = hashlib.md5(normalized.encode('utf-8')).hexdigest()
    return f"imdb:title:{title_hash}"

def release_title_key(info_hash: str) -> str:
    return f"release:title:{info_hash.lower()}"

def torrent_cross_data_key(info_hash: str) -> str:

    return f"cross:torrent:{info_hash.lower()}"

def protlink_key(url: str) -> str:
    return f"link:protected:{url_hash(url)}"

def circuit_metadata_key() -> str:
    return "circuit:metadata"

def circuit_tracker_key() -> str:
    return "circuit:tracker"

def flaresolverr_session_key(base_url: str) -> str:
    return f"flaresolverr:session:{base_url}"

def flaresolverr_created_key(base_url: str) -> str:
    return f"flaresolverr:created:{base_url}"

def flaresolverr_failure_key(url: str) -> str:
    return f"flaresolverr:failure:{url_hash(url)}"

def flaresolverr_session_creation_failure_key(base_url: str) -> str:
    return f"flaresolverr:session_creation_failure:{base_url}"

if TYPE_CHECKING:
    import redis
else:
    try:
        import redis
    except ImportError:
        redis = None

logger = logging.getLogger(__name__)

_redis_client: Optional['redis.Redis'] = None
_redis_init_lock = threading.Lock()
_last_connect_attempt = 0.0
_RECONNECT_COOLDOWN = 30.0


def init_redis() -> None:
    global _redis_client, _last_connect_attempt

    _last_connect_attempt = time.monotonic()

    if redis is None or not (Config.REDIS_HOST or '').strip():
        _redis_client = None
        return

    try:
        client = redis.Redis(
            host=Config.REDIS_HOST,
            port=Config.REDIS_PORT,
            db=Config.REDIS_DB,
            decode_responses=False,
            socket_connect_timeout=2,
            socket_timeout=2
        )
        client.ping()
        _redis_client = client
    except Exception as e:
        logger.debug("[Redis] Falha ao conectar: %s", type(e).__name__)
        _redis_client = None


def get_redis_client() -> Optional['redis.Redis']:
    if redis is None:
        return None

    if _redis_client is None:
        # Evita tentar reconectar (timeout de 2s) a cada chamada enquanto o Redis está fora
        if time.monotonic() - _last_connect_attempt < _RECONNECT_COOLDOWN:
            return None
        with _redis_init_lock:
            if _redis_client is None and time.monotonic() - _last_connect_attempt >= _RECONNECT_COOLDOWN:
                init_redis()
    return _redis_client

class HTTPLocalCache:

    def __init__(self, ttl: Optional[int] = None, max_size: int = 200):
        self._cache: Dict[str, Dict[str, Any]] = {}
        self._lock = threading.Lock()
        self.ttl = ttl if ttl is not None else (Config.LOCAL_CACHE_TTL if hasattr(Config, 'LOCAL_CACHE_TTL') else 30)
        self.max_size = max_size
        self.enabled = Config.LOCAL_CACHE_ENABLED if hasattr(Config, 'LOCAL_CACHE_ENABLED') else True
        self._last_cleanup = time.time()
        self._cleanup_interval = 30

    def get(self, key: str) -> Optional[bytes]:
        if not self.enabled:
            return None

        with self._lock:
            if key not in self._cache:
                return None

            entry = self._cache[key]
            now = time.time()

            if now > entry['expires_at']:
                del self._cache[key]
                return None

            entry['hits'] += 1
            entry['last_access'] = now
            return entry['value']

    def set(self, key: str, value: bytes) -> None:
        if not self.enabled:
            return

        with self._lock:
            now = time.time()

            if now - self._last_cleanup > self._cleanup_interval:
                self._cleanup_expired(now)
                self._last_cleanup = now

            if len(self._cache) >= self.max_size:
                self._cleanup_expired(now)
                if len(self._cache) >= self.max_size:
                    self._evict_oldest()

            self._cache[key] = {
                'value': value,
                'expires_at': now + self.ttl,
                'created_at': now,
                'last_access': now,
                'hits': 0
            }

    def _cleanup_expired(self, now: float) -> None:
        expired_keys = [
            key for key, entry in self._cache.items()
            if now > entry['expires_at']
        ]
        for key in expired_keys:
            del self._cache[key]

    def _evict_oldest(self) -> None:
        if not self._cache:
            return

        to_remove = max(1, len(self._cache) // 4)
        sorted_keys = sorted(
            self._cache.keys(),
            key=lambda k: self._cache[k]['last_access']
        )
        for key in sorted_keys[:to_remove]:
            del self._cache[key]

    def delete(self, key: str) -> None:
        with self._lock:
            self._cache.pop(key, None)

    def clear(self) -> None:
        with self._lock:
            self._cache.clear()

    def stats(self) -> Dict[str, Any]:
        with self._lock:
            total_hits = sum(entry['hits'] for entry in self._cache.values())
            return {
                'size': len(self._cache),
                'max_size': self.max_size,
                'total_hits': total_hits,
                'ttl': self.ttl,
                'enabled': self.enabled
            }

_http_cache = None
_http_cache_lock = threading.Lock()

def get_http_cache() -> HTTPLocalCache:
    global _http_cache

    if _http_cache is None:
        with _http_cache_lock:
            if _http_cache is None:
                _http_cache = HTTPLocalCache()

    return _http_cache

# Fallback em memória (sem Redis), com escopo de requisição/thread.
# Cada cache usa seu próprio dicionário para não misturar dados.
_request_cache = threading.local()


def _local_store(name: str) -> Dict[str, Any]:
    store = getattr(_request_cache, name, None)
    if store is None:
        store = {}
        setattr(_request_cache, name, store)
    return store


class MetadataCache:
    def __init__(self):
        self.redis = get_redis_client()

    def get(self, info_hash: str) -> Optional[Dict[str, Any]]:
        info_hash_lower = info_hash.lower()

        if not self.redis:
            return _local_store('metadata_store').get(info_hash_lower)

        key = metadata_key(info_hash_lower)
        try:
            data_str = self.redis.get(key)
            if data_str:
                return json.loads(data_str.decode('utf-8'))
        except json.JSONDecodeError as e:
            logger.warning("[MetadataCache] Erro ao decodificar JSON: %s... (chave: %s) - %s", info_hash_lower[:16], key, e)
        except Exception as e:
            logger.debug("[MetadataCache] Erro ao ler Redis: %s - %s...", type(e).__name__, info_hash_lower[:16])
        return None

    def set(self, info_hash: str, metadata: Dict[str, Any]) -> None:
        info_hash_lower = info_hash.lower()

        if not self.redis:
            _local_store('metadata_store')[info_hash_lower] = metadata
            return

        try:
            metadata_json = json.dumps(metadata, separators=(',', ':'))
            self.redis.setex(metadata_key(info_hash_lower), Config.METADATA_CACHE_TTL, metadata_json)
        except Exception as e:
            logger.debug("[MetadataCache] Erro ao salvar Redis: %s - %s...", type(e).__name__, info_hash_lower[:16])

    def set_failure(self, info_hash: str, ttl: int = 60, is_503: bool = False) -> None:
        info_hash_lower = info_hash.lower()

        if not self.redis:
            _local_store('metadata_failure_store')[info_hash_lower] = time.time() + ttl
            return

        key = metadata_failure503_key(info_hash_lower) if is_503 else metadata_failure_key(info_hash_lower)
        try:
            self.redis.setex(key, ttl, str(int(time.time())))
        except Exception as e:
            logger.debug("[MetadataCache] Erro ao salvar falha: %s", type(e).__name__)

    def is_failure_cached(self, info_hash: str) -> bool:
        info_hash_lower = info_hash.lower()

        if not self.redis:
            failures = _local_store('metadata_failure_store')
            expire_at = failures.get(info_hash_lower)
            if expire_at and time.time() < expire_at:
                return True
            failures.pop(info_hash_lower, None)
            return False

        try:
            return bool(self.redis.exists(
                metadata_failure503_key(info_hash_lower),
                metadata_failure_key(info_hash_lower),
            ))
        except Exception:
            return False


class TrackerCache:
    def __init__(self):
        self.redis = get_redis_client()

    def get(self, info_hash: str) -> Optional[Dict[str, Any]]:
        info_hash_lower = info_hash.lower()

        if not self.redis:
            return _local_store('tracker_store').get(info_hash_lower)

        try:
            peers_str = self.redis.hget(tracker_key(info_hash_lower), 'peers')
            if peers_str:
                return json.loads(peers_str.decode('utf-8'))
        except Exception as e:
            logger.debug("[TrackerCache] Erro ao buscar cache Redis: %s", type(e).__name__)
        return None

    def set(self, info_hash: str, tracker_data: Dict[str, Any]) -> None:
        info_hash_lower = info_hash.lower()

        if not self.redis:
            _local_store('tracker_store')[info_hash_lower] = tracker_data
            return

        try:
            key = tracker_key(info_hash_lower)
            now = str(int(time.time()))
            pipe = self.redis.pipeline()
            pipe.hset(key, mapping={
                'peers': json.dumps(tracker_data, separators=(',', ':')),
                'last_scrape': now,
                'created': now,
            })
            pipe.expire(key, Config.TRACKER_CACHE_TTL)
            pipe.execute()
        except Exception as e:
            logger.debug("[TrackerCache] Erro ao salvar cache Redis: %s", type(e).__name__)