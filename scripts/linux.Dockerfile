# Builds for glibc 2.28, and starts what it built (scripts/smoke-release.sh) on a software graphics driver
# and a virtual display. Run commands in it with scripts/in-linux-container.
FROM docker.io/library/rust:1-slim@sha256:5eca70fb3abeb9e4bc348cdb1200c533f55f7ce3c70958b09a6b4295c8430025 AS rust

FROM quay.io/pypa/manylinux_2_28:2026.12.26-1@sha256:65a081f07054ea1614ec97c884c6b4f35cdca4d8f60b6c8ef0cad2cbd820acf9
COPY --from=rust /usr/local/cargo/bin /usr/local/bin

RUN dnf -y -q --enablerepo=powertools install \
        alsa-lib-devel \
        clang-devel \
        fontconfig-devel \
        libX11-devel \
        libXcursor \
        libXi \
        libXrandr \
        libxkbcommon-x11-devel \
        lld \
        mesa-vulkan-drivers \
        openssl3-devel \
        systemd-devel \
        wayland-devel \
        xorg-x11-server-Xvfb \
        xorg-x11-xauth \
    && dnf clean all
ENV OPENSSL_INCLUDE_DIR=/usr/include/openssl3 OPENSSL_LIB_DIR=/usr/lib64/openssl3

# The build `ort` downloads by itself needs glibc 2.38.
ENV ORT_LIB_PATH=/opt/ort/onnxruntime/capi ORT_PREFER_DYNAMIC_LINK=1
RUN /opt/python/cp312-cp312/bin/pip install -q --root-user-action=ignore --no-deps --target /opt/ort onnxruntime==1.31.1 \
    && ln -s libonnxruntime.so.1.31.1 "$ORT_LIB_PATH/libonnxruntime.so.1" \
    && ln -s libonnxruntime.so.1 "$ORT_LIB_PATH/libonnxruntime.so"

# The mounted checkout belongs to another user.
RUN git config --system --add safe.directory '*'
WORKDIR /src
