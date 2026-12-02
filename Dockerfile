# Multi-stage: the toolchain never reaches the shipped image.
#
# The builder tag must match rust-toolchain.toml. Drift between them means CI and
# local disagree about which compiler ran.

FROM rust:1.95.0-bookworm AS builder

WORKDIR /app

# Dependencies first, in their own layer. Sources change on every commit;
# Cargo.toml does not, so this layer survives and the build stays seconds
# instead of minutes.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
RUN mkdir src \
    && echo 'fn main() {}' > src/main.rs \
    && echo '' > src/lib.rs \
    && cargo build --release \
    && rm -rf src

COPY src ./src
# Cargo keys off mtime; without this it reuses the stub build above.
RUN touch src/main.rs src/lib.rs \
    && cargo build --release \
    && strip target/release/rust-backend


FROM debian:bookworm-slim AS runtime

# ca-certificates for outbound TLS — SMTP, SMS providers, any HTTPS client.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Non-root, and no login shell. A compromised handler gets as little as possible.
RUN useradd --system --create-home --shell /usr/sbin/nologin --uid 10001 app

WORKDIR /app

COPY --from=builder /app/target/release/rust-backend /usr/local/bin/rust-backend
# Settings::load reads these relative to the working directory.
COPY config ./config

USER app

EXPOSE 8080

# No secrets in the image, in a layer, or in a build argument. Everything
# environment-specific arrives as a runtime variable.
ENV RUN_ENV=production

# No HEALTHCHECK: it would mean installing curl into a distro-slim image for
# something every orchestrator already does better. Probe GET /health.
ENTRYPOINT ["/usr/local/bin/rust-backend"]
