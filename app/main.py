# Copyright (c) 2025 DFlexy · https://github.com/DFlexy

import logging
import os
import sys

ROOT_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if ROOT_DIR not in sys.path:
    sys.path.append(ROOT_DIR)

import requests
from flask import Flask
from waitress import serve

from api.handlers import register_routes
from app.config import CONFIG_WARNINGS, Config
from cache.store import get_redis_client, init_redis
from scraper import available_scraper_types
from utils.http import get_proxy_dict, is_proxy_local
from utils.log import format_error, print_support_banner, setup_logging

setup_logging(Config.LOG_LEVEL, Config.LOG_FORMAT)
print_support_banner(Config.LOG_FORMAT)

logger = logging.getLogger(__name__)

TEMPLATE_DIR = os.path.join(ROOT_DIR, 'api', 'templates')


def _check_redis() -> None:
    init_redis()
    redis_client = get_redis_client()
    if redis_client is None:
        if (Config.REDIS_HOST or '').strip():
            logger.warning("[[ Redis Não Conectado ]]")
        else:
            logger.warning("[[ Redis Não Conectado ]] - REDIS_HOST não configurado")
        return
    try:
        redis_client.ping()
        logger.info("[[ Redis Conectado ]]")
    except Exception as e:
        logger.warning("[[ Redis Não Conectado ]] - %s", format_error(e))


def _check_flaresolverr() -> None:
    if not Config.FLARESOLVERR_ADDRESS:
        logger.warning("[[ FlareSolverr Não Conectado ]] - FLARESOLVERR_ADDRESS não configurado")
        return
    try:
        proxies = get_proxy_dict() if not is_proxy_local() else None
        response = requests.get(f"{Config.FLARESOLVERR_ADDRESS.rstrip('/')}/v1", timeout=2, proxies=proxies)
        if response.status_code in (200, 404, 405):
            logger.info("[[ FlareSolverr Conectado ]]")
        else:
            logger.warning("[[ FlareSolverr Não Conectado ]] - Status %s", response.status_code)
    except requests.exceptions.ConnectionError:
        logger.warning("[[ FlareSolverr Não Conectado ]] - Connection refused")
    except requests.exceptions.Timeout:
        logger.warning("[[ FlareSolverr Não Conectado ]] - Connection timeout")
    except Exception as e:
        logger.warning("[[ FlareSolverr Não Conectado ]] - %s", format_error(e))


def create_app() -> Flask:
    app = Flask(__name__, template_folder=TEMPLATE_DIR)

    for warning in CONFIG_WARNINGS:
        logger.warning("[[ Config inválida ]] - %s", warning)

    register_routes(app)
    _check_redis()
    _check_flaresolverr()

    logger.info("Servidor iniciado na porta %s", Config.PORT)
    logger.info("Scrapers disponíveis: %s", list(available_scraper_types().keys()))
    return app


if __name__ == '__main__':
    serve(
        create_app(),
        host='0.0.0.0',
        port=Config.PORT,
        threads=Config.WEB_THREADS,
        channel_timeout=300,
        recv_bytes=65536,
    )
