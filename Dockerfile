# syntax=docker/dockerfile:1.7

FROM node:22-bookworm-slim AS web-builder
WORKDIR /src

# Build the unified web application and stage replaceable LGPL-2.1 STEP assets.
COPY web/viewer ./web/viewer
COPY web/app/package.json web/app/package-lock.json ./web/app/
RUN npm --prefix web/app ci
COPY docs/brand/studios.svg ./docs/brand/studios.svg
COPY crates/docs-pdf/fonts ./crates/docs-pdf/fonts
COPY crates/samples/src/*.json ./crates/samples/src/
COPY crates/issues/workflows.json ./crates/issues/
COPY crates/erp-core/calendars.json ./crates/erp-core/
COPY examples/ranch-monitor/cad ./examples/ranch-monitor/cad
COPY examples/bracket/*.step ./examples/bracket/
COPY step/browser.js step/convert.cjs step/NOTICE.txt ./step/
COPY web/app ./web/app
RUN npm --prefix web/app run build
COPY web/mcp-app/package.json web/mcp-app/package-lock.json ./web/mcp-app/
RUN npm --prefix web/mcp-app ci
COPY web/mcp-app/build.mjs web/mcp-app/index.html web/mcp-app/main.js ./web/mcp-app/
RUN npm --prefix web/mcp-app run build

COPY step/package.json step/package-lock.json ./step/
RUN npm --prefix step ci --omit=dev
COPY step/import.mjs step/jsc.js ./step/
RUN mkdir -p /opt/bomcad-step \
    && cp -f \
      step/convert.cjs \
      step/import.mjs \
      step/jsc.js \
      step/NOTICE.txt \
      step/node_modules/occt-import-js/dist/occt-import-js.js \
      step/node_modules/occt-import-js/dist/occt-import-js.wasm \
      step/node_modules/occt-import-js/dist/license.occt.txt \
      step/node_modules/occt-import-js/dist/license.occt-import-js.txt \
      /opt/bomcad-step/

FROM rust:1-slim-bookworm AS rust-builder
WORKDIR /src

# The manifold build clones its C++ sources, oneTBB and Clipper2 with git.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
      build-essential \
      ca-certificates \
      cmake \
      git \
      ninja-build \
      pkg-config \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY examples/pump-mount ./examples/pump-mount
COPY examples/ranch-monitor/cad ./examples/ranch-monitor/cad
COPY step/convert.cjs step/jsc.js ./step/
COPY --from=web-builder /src/web/mcp-app/dist/viewer.html ./web/mcp-app/dist/viewer.html
COPY --from=web-builder /src/web/app/dist ./web/app/dist

RUN cargo build --release --locked -p bomcad --bin bomcad \
    && strip /src/target/release/bomcad

FROM debian:bookworm-slim AS runtime

LABEL org.opencontainers.image.title="Bomcad Team Server" \
      org.opencontainers.image.description="Self-hosted Bomcad Engineering, Operations, and Books server with open-file SQLite workspaces." \
      org.opencontainers.image.source="https://github.com/derekbreden/bomcad" \
      org.opencontainers.image.licenses="MIT"

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
      ca-certificates \
      curl \
      libatomic1 \
      libstdc++6 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 bomcad \
    && useradd --uid 10001 --gid 10001 --home-dir /data --no-create-home --shell /usr/sbin/nologin bomcad \
    && mkdir -p /app/step /data \
    && chown -R 10001:10001 /app /data

COPY --from=web-builder /usr/local/bin/node /usr/local/bin/node
COPY --from=rust-builder --chown=10001:10001 /src/target/release/bomcad /app/bomcad
COPY --from=web-builder --chown=10001:10001 /opt/bomcad-step/ /app/step/
COPY --chown=10001:10001 LICENSE THIRD-PARTY.md /app/

ENV BOMCAD_AUTH_MODE=multi_user \
    BOMCAD_STEP_DIR=/app/step \
    BOMCAD_STEP_HELPER=/app/step/import.mjs

USER 10001:10001
WORKDIR /data
VOLUME ["/data"]
EXPOSE 3480

HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
  CMD curl -fsS http://127.0.0.1:3480/api/status || exit 1

ENTRYPOINT ["/app/bomcad"]
CMD ["serve", "--workspace", "/data", "--host", "0.0.0.0", "--port", "3480"]
