# syntax=docker/dockerfile:1
# Vectorr web server: the interface in a browser, the engine behind it.
#   docker build -t vectorr .            (or: docker buildx build --platform linux/amd64,linux/arm64)
#   docker run -p 8080:8080 vectorr
# The engine is pure Rust, so other architectures are cross-compiled on the build machine
# (no emulation); the final image has no RUN step.

# Interface (same for every architecture).
FROM --platform=$BUILDPLATFORM node:26-alpine AS web
WORKDIR /src/app
COPY app/package.json app/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY app/ ./
RUN npm run build:web

# Server, compiled for the target architecture.
FROM --platform=$BUILDPLATFORM rust:1.100.1-slim-trixie AS server
ARG TARGETARCH
WORKDIR /src
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) arch=x86_64; deb=amd64 ;; \
      arm64) arch=aarch64; deb=arm64 ;; \
      *) echo "unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    echo "$arch" > /target-arch; \
    if [ "$(uname -m)" != "$arch" ]; then \
      apt-get update; \
      apt-get install -y --no-install-recommends "gcc-$(echo $arch | tr _ -)-linux-gnu" "libc6-dev-$deb-cross"; \
      rm -rf /var/lib/apt/lists/*; \
    fi; \
    rustup target add "$arch-unknown-linux-gnu"
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    set -eu; \
    arch=$(cat /target-arch); \
    up=$(echo "$arch" | tr a-z A-Z); \
    export "CARGO_TARGET_${up}_UNKNOWN_LINUX_GNU_LINKER=$arch-linux-gnu-gcc"; \
    cargo build --release --locked -p vectorr-server --target "$arch-unknown-linux-gnu"; \
    mkdir -p /out; \
    cp "target/$arch-unknown-linux-gnu/release/vectorr-server" /out/

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=server /out/vectorr-server /usr/local/bin/vectorr-server
COPY --from=web /src/app/dist-web /srv/vectorr/web
ENV VECTORR_ADDR=0.0.0.0:8080 \
    VECTORR_WEB=/srv/vectorr/web
EXPOSE 8080
USER nonroot
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s CMD ["/usr/local/bin/vectorr-server", "health"]
ENTRYPOINT ["/usr/local/bin/vectorr-server"]
