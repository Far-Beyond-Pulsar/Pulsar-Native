# The join-code relay (`plugins/vendor/join_codes`). The build context is a
# folder with `join_relay` and the Rust standard library it was built with:
#
#   cargo build --release -p join_relay
#   mkdir -p out/relay
#   cp target/release/join_relay "$(rustc --print target-libdir)"/libstd-*.so out/relay/
#   docker build -f relay.Dockerfile --build-context package=out/relay .
FROM ubuntu:24.04
COPY --from=package . /relay
RUN useradd --system pulsar
USER pulsar
EXPOSE 7000/udp
# It stops on an interrupt.
STOPSIGNAL SIGINT
ENTRYPOINT ["/relay/join_relay"]
