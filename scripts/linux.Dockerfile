# Builds for glibc 2.28. Run commands in it with scripts/in-linux-container.
FROM docker.io/library/rust:1-slim@sha256:5eca70fb3abeb9e4bc348cdb1200c533f55f7ce3c70958b09a6b4295c8430025 AS rust

FROM quay.io/pypa/manylinux_2_28:2026.12.26-1@sha256:65a081f07054ea1614ec97c884c6b4f35cdca4d8f60b6c8ef0cad2cbd820acf9
COPY --from=rust /usr/local/cargo/bin /usr/local/bin

RUN dnf -y -q --enablerepo=powertools install \
        alsa-lib-devel \
        clang-devel \
        fontconfig-devel \
        libX11-devel \
        libxkbcommon-x11-devel \
        lld \
        openssl3-devel \
        systemd-devel \
        wayland-devel \
    && dnf clean all
ENV OPENSSL_INCLUDE_DIR=/usr/include/openssl3 OPENSSL_LIB_DIR=/usr/lib64/openssl3

# The build `ort` downloads by itself needs glibc 2.38.
RUN version=1.31.1; \
    case "$(uname -m)" in \
        x86_64) arch=x64 sha=c849e36a1ef3e22d4ff217b9d1ce4a3cf5b9467b975610913ae959ad5b16bdc9 ;; \
        aarch64) arch=aarch64 sha=5317505e2da99be65f8e2775ba3c2afd6d2961fd78aba1bd8f56159f48820c78 ;; \
    esac; \
    curl -fsSL --retry 3 -o /tmp/ort.tgz "https://github.com/microsoft/onnxruntime/releases/download/v$version/onnxruntime-linux-$arch-$version.tgz" \
    && echo "$sha  /tmp/ort.tgz" | sha256sum -c - \
    && mkdir /opt/onnxruntime \
    && tar -xzf /tmp/ort.tgz -C /opt/onnxruntime --strip-components=1 \
    && rm /tmp/ort.tgz
ENV ORT_LIB_PATH=/opt/onnxruntime/lib ORT_PREFER_DYNAMIC_LINK=1

# The mounted checkout belongs to another user.
RUN git config --system --add safe.directory '*'
WORKDIR /src
