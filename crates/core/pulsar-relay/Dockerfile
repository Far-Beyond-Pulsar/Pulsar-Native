# Multi-stage Docker build for Pulsar Relay
# Builds only the pulsar-relay binary from the workspace.

# Stage 1: Builder
FROM rust:1.101-slim@sha256:80ef3a39857119e38e07dec5b547e64e0834a0454a94786fd3b4addf82d18f97 AS builder

WORKDIR /app

ENV DEBIAN_FRONTEND=noninteractive

# Install build dependencies
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    ca-certificates \
    protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

# Cargo reads every workspace member's manifest, so the whole context is copied
# at once (see .dockerignore).
COPY . .

# Build only the relay binary
RUN cargo build --release -p pulsar-relay --bin pulsar-relay

# Stage 2: Runtime
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c

WORKDIR /app

# Install runtime dependencies
RUN apt-get update && apt-get install -y \
    ca-certificates \
    libssl3 \
    && rm -rf /var/lib/apt/lists/*

# Create non-root user
RUN groupadd -g 1000 pulsar && useradd -r -u 1000 -g pulsar pulsar

# Copy binary from builder
COPY --from=builder /app/target/release/pulsar-relay /usr/local/bin/pulsar-relay

# Set ownership
RUN chown pulsar:pulsar /usr/local/bin/pulsar-relay

# Switch to non-root user
USER pulsar

# Expose ports
# 8080 - HTTP admin API
# 8443 - QUIC relay
EXPOSE 8080 8443

# Set environment variables
ENV RUST_LOG=info
ENV PULSAR_HTTP_BIND=0.0.0.0:8080
ENV PULSAR_QUIC_BIND=0.0.0.0:8443

# Health check
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/pulsar-relay", "--version"] || exit 1

# Run the application
ENTRYPOINT ["/usr/local/bin/pulsar-relay"]
