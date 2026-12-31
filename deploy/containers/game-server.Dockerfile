# A game's dedicated server, from the folder `pulsar package --server` made:
#
#   docker build -f game-server.Dockerfile --build-arg SERVER=mygame-server \
#       --build-context package=out/ .
#
# The base image needs a C library at least as new as the one of the machine
# that built the package.
FROM ubuntu:24.04
# The program's name in the folder.
ARG SERVER
ENV SERVER=$SERVER
# The engine's shared libraries link these, although a server draws nothing.
RUN apt-get update \
    && apt-get install -y --no-install-recommends libfontconfig1 libfreetype6 libx11-6 \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --system --home-dir /data --create-home pulsar
COPY --from=package . /game
RUN test -x "/game/$SERVER"
USER pulsar
# A world that is kept goes here (`--world /data/world`).
VOLUME /data
WORKDIR /data
EXPOSE 7777/udp
# `exec`, so that the server is the process that is told to stop.
ENTRYPOINT ["/bin/sh", "-c", "exec /game/\"$SERVER\" \"$@\"", "server"]
CMD ["--port", "7777"]
