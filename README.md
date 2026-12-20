<div align="center">

# 💖 Apoie este projeto

**Este projeto é 100% independente e open-source.**
💜 Seu apoio mantém o desenvolvimento ativo e faz o projeto continuar evoluindo.

<a href="https://ko-fi.com/Y1E52CE1OA" target="_blank">
  <img src="https://img.shields.io/badge/Apoie%20este%20projeto-ff0000?style=for-the-badge&logo=kofi&logoColor=white" alt="Apoie este projeto no Ko-fi" width="500" />
</a>
</div>

# DF Indexer - Rust Torrent Indexer

Indexador que organiza torrents brasileiros em formato padronizado, pronto para o **Prowlarr**,
**Sonarr** e **Radarr**. Escrito em Rust: um único binário, sem runtime, com a mesma API, as mesmas
variáveis de ambiente e o mesmo cache Redis da versão Python anterior (dá para trocar uma pela outra
sem mexer no Prowlarr).

## 🚀 Características
- ✅ Vários scrapers de torrents brasileiros, com títulos padronizados para Sonarr/Radarr
- ✅ Metadata (iTorrents.org), trackers UDP/HTTP (seeds/leechers) e tags de idioma automáticas
- ✅ FlareSolverr opcional para sites com Cloudflare
- ✅ Cache Redis + memória, cross-data entre scrapers e circuit breakers
- ✅ Funciona sem Redis: os caches ficam na memória do processo
- ✅ Buscas iguais ao mesmo tempo viram uma só, e o resultado fica guardado por 90s
- ✅ Modo `wait=poll` para clientes que não podem esperar a busca inteira numa requisição

### 📝 Padronização de Títulos
- **Episódios**: `Title.S02E01.2025.WEB-DL.1080p`
- **Episódios Múltiplos**: `Title.S02E05-06-07.2025.WEB-DL.1080p`
- **Séries Completas**: `Title.S02.2025.WEB-DL`
- **Filmes**: `Title.2025.1080p.BluRay`

### 🎬 Tags de Idioma
Tags adicionadas ao título conforme o áudio detectado (HTML → magnet → metadata → cache):
- **[Brazilian]** — português / dublado / nacional
- **[Eng]** — inglês / legendado
- **[Jap]** — japonês

### 🌐 Sites Suportados
| ID | Site | Observação |
|---|---|---|
| `starck` | **$†@Я©Ҝ** | |
| `rede` | **Я€Ð€** | |
| `tfilme` | **†₣!£₥€** | |
| `comand` | **©Ø₥@₦ÐØ** | Necessário selecionar o FlareSolverr |

## 🐳 Docker

Os exemplos usam **`network_mode: host`**: os containers compartilham a rede do host.
Serviços em `localhost` nas portas padrão: Redis `6379`, FlareSolverr `8191`, API `7006`, Prowlarr `9696`.

> **Requisito:** `host` funciona nativamente no **Linux**. No Docker Desktop (Windows/macOS) o comportamento pode ser limitado.

### Opção 1: Docker Compose (recomendado)

```bash
docker compose -f docker/docker-compose.yml up -d
docker compose -f docker/docker-compose.yml logs -f
docker compose -f docker/docker-compose.yml down
```

Sobe Redis, FlareSolverr, DF Indexer e Prowlarr, com os dados do Redis em `docker/redis_data`.

**API:** `http://localhost:7006/` · **Prowlarr:** `http://localhost:9696/`

### Opção 2: Docker Run

```bash
docker run -d --name=redis --restart=unless-stopped --network=host \
  -v "$(pwd)/redis_data:/data" redis:7-alpine redis-server --appendonly yes

docker run -d --name=flaresolverr --restart=unless-stopped --network=host \
  -e LOG_LEVEL=info -e TZ=America/Sao_Paulo ghcr.io/flaresolverr/flaresolverr:latest

docker run -d --name=dfindexer --restart=unless-stopped --network=host \
  -e REDIS_HOST=localhost -e FLARESOLVERR_ADDRESS=http://localhost:8191 \
  -e PORT=7006 -e LOG_LEVEL=1 ghcr.io/dflexy/dfindexer:latest
```

A imagem é publicada para `linux/amd64` e `linux/arm64` (Raspberry Pi 4/5, Oracle Ampere...).

## 🛠️ Rodar sem Docker

Precisa do Rust 1.80 ou mais novo (<https://rustup.rs>).

```bash
cargo build --release
./target/release/dfindexer
```

Sem `REDIS_HOST` ele roda só com cache em memória. Para conferir se o serviço está de pé
(é o que o `HEALTHCHECK` da imagem usa): `dfindexer healthcheck`.

## ⚙️ Variáveis de ambiente

Durações aceitam `90s`, `10m`, `12h`, `7d` ou só segundos.

| Variável | Descrição | Padrão |
|---|---|---|
| `PORT` | Porta da API | `7006` |
| `REDIS_HOST` | Host do Redis (sem ele, cache só em memória) | — |
| `REDIS_PORT` / `REDIS_DB` | Porta e banco lógico do Redis | `6379` / `0` |
| `FLARESOLVERR_ADDRESS` | Endereço do FlareSolverr | — |
| `LOG_LEVEL` | `0` debug, `1` info, `2` warn, `3` error | `1` |
| `LOG_FORMAT` | `console` ou `json` | `console` |
| `HTML_CACHE_TTL_SHORT` / `HTML_CACHE_TTL_LONG` | Cache de HTML das páginas (curto / páginas grandes) | `10m` / `12h` |
| `METADATA_CACHE_TTL` | Metadata do iTorrents (nome/tamanho do .torrent) | `7d` |
| `TRACKER_CACHE_TTL` | Seeds/leechers dos trackers | `24h` |
| `IMDB_CACHE_TTL` | IDs do IMDb | `7d` |
| `RESOLVED_LINK_CACHE_TTL` | Links protegidos já resolvidos (link → magnet) | `7d` |
| `CROSS_DATA_TTL_WITH_TRACKER` / `CROSS_DATA_TTL_DEFAULT` | Cross-data com / sem dados de tracker | `24h` / `30d` |
| `SEARCH_RESULT_CACHE_TTL` | Resultado de uma busca com query (`0` desliga cache e coalescência) | `90s` |
| `FLARESOLVERR_SESSION_TTL` | Duração das sessões do FlareSolverr | `8h` |
| `EMPTY_QUERY_MAX_LINKS` | Links processados na listagem sem query (teste do Prowlarr) | `16` |
| `RUN_ASYNC_TIMEOUT` | Tempo máximo de uma busca, em segundos | `180` |
| `ALL_SCRAPERS_MAX_CONCURRENT` | Sites buscados ao mesmo tempo em `/indexer` | `4` |
| `HTTP_REQUEST_TIMEOUT` | Tempo limite de cada requisição aos sites, em segundos | `20` |
| `HTTP_RETRY_MAX_ATTEMPTS` | Repetições em falha de conexão ou `Retry-After` de até 10s | `3` |
| `PROXY_TYPE` | `http`, `https`, `socks5` ou `socks5h` | `http` |
| `PROXY_HOST` / `PROXY_PORT` | Proxy (opcional) | — |
| `PROXY_USER` / `PROXY_PASS` | Usuário e senha do proxy (opcional, os dois juntos) | — |
| `FLARESOLVERR_USE_PROXY` | Repassar o proxy também ao FlareSolverr | `false` |
| `TRACKER_SCRAPING_ENABLED` | Consulta de seeds/leechers nos trackers | `true` |
| `ITORRENTS_URL` | Endereço do iTorrents (ou de um espelho) para a metadata | `https://itorrents.org` |

`socks5h` resolve o DNS no proxy (evita vazamento de DNS).

Por padrão o FlareSolverr acessa os sites **sem** o proxy (como o Python fazia na prática). Com `FLARESOLVERR_USE_PROXY=true` o proxy é repassado ao Chrome do FlareSolverr: `socks5h` vai como `socks5` (o Chrome não aceita `socks5h`, mas já resolve o DNS pelo proxy SOCKS5). Proxy SOCKS com usuário e senha não funciona no Chrome; nesse caso o FlareSolverr fica sem proxy e avisa no log. Pelo Tor, o Cloudflare às vezes não libera dentro do tempo limite.

## 🌐 API

| Rota | Descrição |
|---|---|
| `GET /` | Informações, sites configurados e total de torrents indexados |
| `GET /health` | Saúde do serviço |
| `GET /indexers/{site}?q=...` | Busca em um site |
| `GET /indexer?q=...` | Busca em todos os sites |
| `GET /api` | Página de busca no navegador |

Parâmetros: `q` (busca; vazio = listagem de recentes), `page`, `use_flaresolverr=true`,
`max_results`, `debug_no_filter=true` (desliga o filtro de similaridade) e `wait=poll`.

### Modo `wait=poll`
Com `wait=poll` a resposta é imediata. Enquanto a busca roda, vem `{"pending": true, "results": [], "count": 0}`;
repita a mesma requisição até chegar a resposta normal. A busca continua no servidor entre as chamadas
e é descartada se ninguém buscar o resultado em 10 minutos.

## 🔌 Prowlarr

### Configuração inicial
1. Baixe [`docker/prowlarr.yml`](docker/prowlarr.yml)
2. Coloque em `<Prowlarr_Config_Directory>/Definitions/Custom/` (crie a pasta se não existir)
3. Reinicie o Prowlarr ([tutorial](https://wiki.servarr.com/prowlarr/indexers#adding-a-custom-yml-definition))

### Adicionar o indexador
1. **Indexers** → **"+"** → busque **"DF Indexer"**
2. Ajuste as opções e salve

### Vários sites
Clone o primeiro indexador no Prowlarr e escolha outro site no campo **Scraper** (`starck`, `rede`, `comand`...).

### FlareSolverr
Edite o indexador e marque **[Usar FlareSolverr]**. Hoje só **©Ø₥@₦ÐØ** precisa.
As sessões ficam no Redis (ou na memória, sem Redis) e as requisições a um mesmo site pelo
FlareSolverr são feitas uma de cada vez, para uma página não ser trocada por outra.

## 💾 Cache

HTML das páginas em três camadas: memória (30s), Redis curto (10 min, páginas < 500 KB) e Redis
longo (12h, páginas maiores).

| Situação | HTML usa cache? | Vê links novos? |
|---|---|---|
| **Busca sem query** (consulta automática do Radarr/Sonarr) | ❌ Não, sempre busca fresco | ✅ Sim |
| **Busca com query** (consulta manual) | ✅ Sim, conforme o TTL | ⚠️ Quando o cache expira |

O resultado de uma busca com query fica guardado por `SEARCH_RESULT_CACHE_TTL` (90s): o Prowlarr
costuma repetir a mesma busca em seguida, e ela volta na hora.

### 🔍 API WEB
`http://localhost:7006/api`

> Selecionar todos os sites pode demorar, principalmente os que usam Cloudflare.

## 📄 Licença
Este projeto é mantido por **DFlexy**.

## 🤝 Contribuindo
Contribuições são bem-vindas! Abra issues ou pull requests.

## ⚠️ Notas
Este é um projeto de indexação de torrents. Use com responsabilidade e respeite os direitos autorais.
