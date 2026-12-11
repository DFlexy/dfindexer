# Copyright (c) 2025 DFlexy · https://github.com/DFlexy

import logging
import threading

from cache.store import MetadataCache, TrackerCache, get_redis_client, init_redis

logger = logging.getLogger(__name__)

_CACHE_MODULES = ("cache.store", "utils.parsing", "scraper.base", "magnet.metadata", "utils.http")

_active_requests = 0
_active_lock = threading.Lock()


def begin_request() -> None:
    """Marca o início de uma busca. Deve ser pareado com cleanup_request_caches()."""
    global _active_requests
    with _active_lock:
        _active_requests += 1


def _clear_thread_local_caches() -> None:
    import importlib

    for name in _CACHE_MODULES:
        try:
            mod = importlib.import_module(name)
        except Exception:
            continue
        rc = getattr(mod, "_request_cache", None)
        if isinstance(rc, threading.local):
            for attr in list(vars(rc).keys()):
                try:
                    delattr(rc, attr)
                except AttributeError:
                    pass


def _clear_global_state() -> None:
    from magnet.metadata import cleanup_metadata_state
    from magnet.metadata_async import cleanup_metadata_async_state
    from scraper.base import cleanup_url_state
    from utils.http import cleanup_flaresolverr_state

    for cleanup in (
        cleanup_url_state,
        cleanup_metadata_state,
        cleanup_metadata_async_state,
        cleanup_flaresolverr_state,
    ):
        try:
            cleanup()
        except Exception as e:
            logger.debug("[Cache] Erro em %s: %s", cleanup.__name__, type(e).__name__)


def cleanup_request_caches() -> None:
    """Finaliza uma busca. O estado compartilhado (locks de deduplicação, circuit
    breakers e caches por requisição) só é limpo quando não há outra busca em
    andamento, para que uma requisição não desfaça o estado de outra."""
    global _active_requests
    with _active_lock:
        if _active_requests > 0:
            _active_requests -= 1
        if _active_requests > 0:
            return
        _clear_thread_local_caches()
        _clear_global_state()


__all__ = [
    "init_redis",
    "get_redis_client",
    "MetadataCache",
    "TrackerCache",
    "begin_request",
    "cleanup_request_caches",
]
