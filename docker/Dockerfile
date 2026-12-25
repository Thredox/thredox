FROM rust:1.92-alpine AS builder

RUN apk add --no-cache musl-dev linux-headers cmake

WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY tests tests

RUN HOST_TRIPLE="$(rustc -vV | awk '/^host:/{print $2}')" \
    && RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --target "${HOST_TRIPLE}" --bin thredox \
    && mkdir -p target/release \
    && cp "target/${HOST_TRIPLE}/release/thredox" target/release/thredox

FROM debian:bookworm-slim AS runtime-base

LABEL org.opencontainers.image.title="Thredox Proxy" \
      org.opencontainers.image.description="High-performance, zero-GC Minecraft Reverse Proxy in Rust"

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -r thredox \
    && useradd -r -g thredox -d /data -m thredox

# Image assembled from a binary already built for the target platform
# (dist/<docker-arch>/thredox). Used by the release workflow via target: prebuilt.
FROM runtime-base AS prebuilt
ARG TARGETARCH
COPY dist/${TARGETARCH}/thredox /usr/local/bin/thredox
RUN chmod +x /usr/local/bin/thredox

USER thredox
WORKDIR /data
VOLUME ["/data"]

EXPOSE 25565/tcp 25577/udp 9090/tcp

HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 \
    CMD if [ "${THREDOX_METRICS_ENABLED:-true}" = "true" ]; then \
            curl -fsS "http://127.0.0.1:${THREDOX_METRICS_PORT:-9090}/metrics" >/dev/null; \
        else \
            bash -c "exec 3<>/dev/tcp/127.0.0.1/${THREDOX_PORT:-${SERVER_PORT:-25565}}"; \
        fi

ENTRYPOINT ["/usr/local/bin/thredox"]
CMD ["--config", "/data/proxy.toml", "--plain-console"]

# Image that compiles Thredox from source. Default target for local builds.
FROM runtime-base AS source
COPY --from=builder /src/target/release/thredox /usr/local/bin/thredox
RUN chmod +x /usr/local/bin/thredox

USER thredox
WORKDIR /data
VOLUME ["/data"]

EXPOSE 25565/tcp 25577/udp 9090/tcp

HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 \
    CMD if [ "${THREDOX_METRICS_ENABLED:-true}" = "true" ]; then \
            curl -fsS "http://127.0.0.1:${THREDOX_METRICS_PORT:-9090}/metrics" >/dev/null; \
        else \
            bash -c "exec 3<>/dev/tcp/127.0.0.1/${THREDOX_PORT:-${SERVER_PORT:-25565}}"; \
        fi

ENTRYPOINT ["/usr/local/bin/thredox"]
CMD ["--config", "/data/proxy.toml", "--plain-console"]
