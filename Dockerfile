FROM --platform=$BUILDPLATFORM node:24-bookworm-slim AS web
WORKDIR /src/web
RUN npm install -g pnpm@12.9.0
COPY web/package.json web/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY web/ ./
RUN pnpm build

FROM rust:1-bookworm AS rust
WORKDIR /src
# AVIF decoder (rav1d) uses NASM for x86_64 SIMD assembly; arm64 uses standard gas.
RUN if [ "$(uname -m)" = "x86_64" ]; then \
      apt-get update && apt-get install -y --no-install-recommends nasm && rm -rf /var/lib/apt/lists/*; \
    fi
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    cargo build --release --locked --bin shuku --bin shuku-migrate-lrr

FROM debian:bookworm-slim AS runtime
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates tzdata && \
    rm -rf /var/lib/apt/lists/* && \
    mkdir -p /comics /data /usr/local/share/shuku/web
COPY --from=rust /src/target/release/shuku /src/target/release/shuku-migrate-lrr /usr/local/bin/
COPY --from=web /src/web/build /usr/local/share/shuku/web
COPY LICENSE /usr/local/share/shuku/LICENSE

LABEL org.opencontainers.image.source="https://github.com/chinrw/shuku" \
      org.opencontainers.image.description="Self-hosted manga and doujinshi archive server" \
      org.opencontainers.image.licenses="MIT"

ENV SHUKU_CONTENT_DIR=/comics \
    SHUKU_DATA_DIR=/data \
    SHUKU_WEB_DIR=/usr/local/share/shuku/web \
    SHUKU_LISTEN=0.0.0.0:3002

WORKDIR /data
VOLUME ["/comics", "/data"]
EXPOSE 3002
STOPSIGNAL SIGINT

ENTRYPOINT ["shuku"]
