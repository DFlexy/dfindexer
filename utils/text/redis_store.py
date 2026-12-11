# Copyright (c) 2025 DFlexy · https://github.com/DFlexy

"""Leitura/gravação de cross-data e release title no Redis."""

import logging
from typing import Any, Dict, Optional
from app.config import Config



logger = logging.getLogger(__name__)

def get_cross_data_from_redis(info_hash: str) -> Optional[Dict[str, Any]]:
    if not info_hash or len(info_hash) != 40:
        return None

    try:
        from cache.store import get_redis_client
        from cache.store import torrent_cross_data_key

        redis = get_redis_client()
        if not redis:
            return None

        info_hash_lower = info_hash.lower()
        key = torrent_cross_data_key(info_hash_lower)
        data = redis.hgetall(key)
        if not data:
            return None

        result = {}
        for field, value in data.items():
            field_str = field.decode('utf-8')
            value_str = value.decode('utf-8')

            if field_str == 'missing_dn':
                result[field_str] = value_str.lower() == 'true'
            elif field_str == 'has_legenda':
                result[field_str] = value_str.lower() == 'true'
            elif field_str in ('tracker_seed', 'tracker_leech'):
                try:
                    result[field_str] = int(value_str) if value_str and value_str != 'N/A' else 0
                except (ValueError, TypeError):
                    result[field_str] = 0
            else:
                result[field_str] = value_str if value_str and value_str != 'N/A' else None

        if result:
            return result
    except Exception:
        pass

    return None

def save_cross_data_to_redis(info_hash: str, data: Dict[str, Any]) -> None:
    if not info_hash or len(info_hash) != 40:
        return

    if not data:
        return

    try:
        from cache.store import get_redis_client
        from cache.store import torrent_cross_data_key

        redis = get_redis_client()
        if not redis:
            return

        info_hash_lower = info_hash.lower()
        key = torrent_cross_data_key(info_hash_lower)

        to_save = {}
        for field, value in data.items():
            if value is None:
                continue

            if field in ('tracker_seed', 'tracker_leech'):
                if value != '' and value != 'N/A':
                    if isinstance(value, int):
                        to_save[field] = str(value)
                    elif isinstance(value, str) and value.strip().isdigit():
                        to_save[field] = value.strip()
            else:
                if isinstance(value, bool):
                    to_save[field] = 'true' if value else 'false'
                elif isinstance(value, int):
                    to_save[field] = str(value)
                else:
                    value_str = str(value).strip()
                    if value_str and value_str != 'N/A' and len(value_str) >= 1:
                        to_save[field] = value_str

        if not to_save:
            return

        redis.hset(key, mapping=to_save)

        has_tracker_data = 'tracker_seed' in to_save or 'tracker_leech' in to_save

        current_ttl = redis.ttl(key)

        if has_tracker_data:
            if current_ttl == -1 or current_ttl > Config.CROSS_DATA_TTL_WITH_TRACKER:
                redis.expire(key, Config.CROSS_DATA_TTL_WITH_TRACKER)
        else:
            if current_ttl == -1 or current_ttl < Config.CROSS_DATA_TTL_DEFAULT:
                redis.expire(key, Config.CROSS_DATA_TTL_DEFAULT)
    except Exception:
        pass

def get_release_title_from_redis(info_hash: str) -> Optional[str]:
    if not info_hash or len(info_hash) != Config.INFO_HASH_LENGTH:
        return None

    try:
        from cache.store import get_redis_client
        from cache.store import release_title_key

        redis = get_redis_client()
        if not redis:
            return None

        key = release_title_key(info_hash)
        cached = redis.get(key)
        if cached:
            release_title = cached.decode('utf-8').strip()
            if release_title and len(release_title) >= 3:
                return release_title
    except Exception:
        pass

    return None

def save_release_title_to_redis(info_hash: str, release_title: str) -> None:
    if not info_hash or len(info_hash) != 40:
        return

    if not release_title or len(release_title.strip()) < 3:
        return

    try:
        from cache.store import get_redis_client
        from cache.store import release_title_key

        redis = get_redis_client()
        if not redis:
            return

        key = release_title_key(info_hash)
        redis.setex(key, Config.RELEASE_TITLE_CACHE_TTL, release_title.strip())
    except Exception:
        pass
