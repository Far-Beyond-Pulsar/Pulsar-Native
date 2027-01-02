# One image for every container of the local build cluster: Nebula's programs,
# the engine's builder host and the plugins it loads. The build context is the
# engine repository, with its submodules.

# The compiler of `rust-toolchain.toml`: plugins and compiles match the editor's.
FROM rust:1.101.0-slim-trixie AS rust

# Ubuntu 24.04, which the engine's own Linux builds use.
FROM ubuntu:24.04 AS base
# The secret is a certificate to trust while fetching, for machines behind a
# proxy that has its own and lets only HTTPS through. Without it nothing changes.
RUN --mount=type=secret,id=ca,required=false,mode=0444 \
    apt=""; if [ -s /run/secrets/ca ]; then \
      sed -i 's|http://|https://|g' /etc/apt/sources.list.d/ubuntu.sources; \
      apt="-o Acquire::https::CaInfo=/run/secrets/ca"; fi \
 && apt-get $apt update && apt-get $apt install -y --no-install-recommends \
    ca-certificates clang cmake g++ gcc git libasound2-dev libclang-dev libfontconfig-dev \
    libssl-dev libudev-dev libwayland-dev libx11-dev libx11-xcb-dev libxkbcommon-x11-dev \
    libzstd-dev lld llvm make mesa-vulkan-drivers pkg-config \
 && rm -rf /var/lib/apt/lists/*
COPY --from=rust /usr/local/rustup /usr/local/rustup
COPY --from=rust /usr/local/cargo /usr/local/cargo
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

FROM base AS build
ARG JOBS=4
ENV CARGO_BUILD_JOBS=$JOBS CARGO_INCREMENTAL=0
# The tools the repository pins, without the wasm target, which nothing here builds.
ENV RUSTUP_TOOLCHAIN=1.101.0
WORKDIR /src
COPY . .
# The secret is a certificate to trust while fetching, for machines behind a
# proxy that has its own. Without it nothing is changed.
RUN --mount=type=secret,id=ca,required=false \
    --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    if [ -s /run/secrets/ca ]; then export CARGO_HTTP_CAINFO=/run/secrets/ca SSL_CERT_FILE=/run/secrets/ca; fi; \
    cargo run --release -p plugin_builder -- --release --no-host --out /opt/pulsar --with pulsar_builder_host \
 && (cd crates/external/nebula && CARGO_TARGET_DIR=/src/target/nebula cargo build --release --locked \
        -p nebula-coordinator -p nebula-agent -p nebula-cli -p nebula-rustc \
     && cd /src/target/nebula/release \
     && cp nebula-coordinator nebula-agent nebula-rustc /usr/local/bin/ \
     && cp nebula-cli /usr/local/bin/nebula) \
 && LD_LIBRARY_PATH=/opt/pulsar /opt/pulsar/pulsar_builder_host \
        --plugin-dir /opt/pulsar/plugins/editor --manifest /opt/pulsar/nebula

FROM base
COPY --from=build /usr/local/bin/nebula /usr/local/bin/nebula-coordinator \
     /usr/local/bin/nebula-agent /usr/local/bin/nebula-rustc /usr/local/bin/
COPY --from=build /opt/pulsar /opt/pulsar
ENV LD_LIBRARY_PATH=/opt/pulsar
