# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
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
USER polaris
WORKDIR /data
ENTRYPOINT ["polaris"]
CMD ["serve"]
