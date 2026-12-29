# The control plane as a static binary. There are two images of it:
#
#   docker build -t dot1os .                          the control plane alone, with nothing beside it
#   docker build -t dot1os-router --target router .   a whole router, see docs/containers.md
FROM rust:1-slim-trixie AS build
WORKDIR /src
# The compiler is the one rust-toolchain.toml names, whatever the image holds.
COPY rust-toolchain.toml .
RUN rustup target add "$(uname -m)-unknown-linux-musl"
COPY . .
RUN cargo build --locked --release --target "$(uname -m)-unknown-linux-musl" \
    && mkdir -p /out/state && cp "target/$(uname -m)-unknown-linux-musl/release/dot1os" /out/

# What a new router starts with, checked. Settings of your own go in the folder MINE, as for a real one.
FROM python:3-alpine AS rows
ARG MINE=image/routers/container
WORKDIR /src
COPY . .
RUN mkdir -p /out /empty && if [ "$MINE" = image/routers/container ]; then MINE=/empty; fi \
    && python3 image/model.py container "$MINE" /out \
    && python3 image/users.py crates/dot1os/managers "$MINE/managers" > /out/passwd

# With a shell, because a lab wants to look inside.
FROM busybox:1-musl AS router
COPY --from=build /out/dot1os /dot1os
COPY --from=rows /out/first.json /etc/dot1os/first.json
COPY --from=rows /out/passwd /etc/passwd
COPY image/container/start.sh /start
ENV DOT1OS_MANUFACTURER=dot1os DOT1OS_MODEL=Container
# What it has to keep is on disk before anybody is told, so nothing waits for a slow goodbye.
STOPSIGNAL SIGKILL
ENTRYPOINT ["/start"]

FROM scratch
COPY --from=build /out/dot1os /dot1os
COPY --from=build --chown=65532:65532 /out/state /var/lib/dot1os
VOLUME /var/lib/dot1os
USER 65532:65532
ENTRYPOINT ["/dot1os", "core"]
