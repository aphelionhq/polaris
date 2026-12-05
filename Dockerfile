# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS build
WORKDIR /src
ARG CARGO_BUILD_JOBS
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN sh -c 'if [ -n "$CARGO_BUILD_JOBS" ]; then CARGO_BUILD_JOBS="$CARGO_BUILD_JOBS" cargo build --release --locked; else cargo build --release --locked; fi'

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 polaris \
 && useradd --system --uid 10001 --gid polaris --home-dir /data --shell /usr/sbin/nologin polaris \
 && mkdir -p /data \
 && chown polaris:polaris /data

COPY --from=build /src/target/release/polaris /usr/local/bin/polaris

ENV DATA_DIR=/data \
    PORT=20127 \
    HOST=0.0.0.0
VOLUME ["/data"]
EXPOSE 20127
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -sf http://127.0.0.1:20127/api/health >/dev/null || exit 1
USER polaris
WORKDIR /data
ENTRYPOINT ["polaris"]
CMD ["serve"]
