# Estágio 1: compila o binário
FROM rust:1-slim-bookworm AS builder

WORKDIR /build

# Baixa e compila as dependências numa camada separada (cache entre builds)
COPY Cargo.toml Cargo.lock* ./
RUN mkdir src && echo "fn main() {}" > src/main.rs \
    && cargo build --release \
    && rm -rf src target/release/deps/dfindexer* target/release/dfindexer*

COPY src ./src
COPY assets ./assets
RUN cargo build --release


# Estágio 2: imagem final só com o binário
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -m -u 1000 appuser

COPY --from=builder /build/target/release/dfindexer /usr/local/bin/dfindexer

USER appuser

EXPOSE 7006

HEALTHCHECK --interval=30s --timeout=10s --start-period=10s --retries=3 \
    CMD ["dfindexer", "healthcheck"]

CMD ["dfindexer"]
