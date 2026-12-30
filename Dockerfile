# syntax=docker/dockerfile:1
# The control plane as a static binary. There are two images of it:
#
#   docker build -t dot1os .                          the control plane alone, with nothing beside it
#   docker build -t dot1os-router --target router .   a whole router, see docs/containers.md
# OpenSSL, for the link to the controller. It has the headers of the kernel, which musl does not bring.
FROM rust:1-slim-trixie AS openssl
RUN apt-get update -qq && apt-get install -qqy --no-install-recommends ca-certificates curl make musl-tools perl >/dev/null \
    && for tool in ar ranlib; do ln -s "$(command -v $tool)" /usr/local/bin/musl-$tool; done \
    && ln -s /usr/include/linux /usr/include/asm-generic "/usr/include/$(gcc -dumpmachine)/asm" "/usr/include/$(uname -m)-linux-musl/"
WORKDIR /build
COPY image/tools/openssl.sh .
RUN PRE=musl OPENSSL_FOR="linux-$(uname -m)" sh openssl.sh /parts

FROM rust:1-slim-trixie AS build
COPY --from=openssl /parts /parts
# Only the part of the C compiler that reads headers is used, so it need not know musl.
ENV OPENSSL_DIR=/parts OPENSSL_STATIC=1 TARGET_CC=cc CRATE_CC_NO_DEFAULTS=1
WORKDIR /src
# The compiler is the one rust-toolchain.toml names, whatever the image holds.
COPY rust-toolchain.toml .
RUN rustup target add "$(uname -m)-unknown-linux-musl"
COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
COPY crates crates
RUN --mount=type=cache,id=dot1os-cargo-reg,target=/usr/local/cargo/registry \
    --mount=type=cache,id=dot1os-cargo-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=dot1os-router-target,target=/src/target \
    cargo build --locked --release --target "$(uname -m)-unknown-linux-musl" \
    && mkdir -p /out/state && cp "target/$(uname -m)-unknown-linux-musl/release/dot1os" /out/

# What a new router starts with, checked. Settings of your own go in the folder MINE, as for a real one, and the profile
# of a provider is PROFILE. The variables that a profile names are in a file with NAME=value: --secret id=profile,src=<file>
FROM python:3-alpine AS rows
ARG MINE=image/routers/container
ARG PROFILE=
WORKDIR /src
COPY . .
RUN --mount=type=secret,id=profile mkdir -p /out/etc/dot1os /work /empty \
    && if [ "$MINE" = image/routers/container ]; then MINE=/empty; fi \
    && if [ -f /run/secrets/profile ]; then set -a && . /run/secrets/profile && set +a; fi \
    && python3 image/model.py container "$MINE" /work ${PROFILE:+"$PROFILE"} \
    && install -m 600 /work/first.json /out/etc/dot1os/ && grep DOT1OS_USP_ /work/model.conf > /out/etc/dot1os.conf || [ $? = 1 ] \
    && . /work/model.sh && if [ -n "${AUTHORITY:-}" ]; then cp "$AUTHORITY" /out/etc/usp.authority \
    && echo DOT1OS_USP_AUTHORITY=/etc/usp.authority >> /out/etc/dot1os.conf; fi \
    && python3 image/users.py crates/dot1os/managers "$MINE/managers" > /out/etc/passwd

# With a shell, because a lab wants to look inside.
FROM busybox:1-musl AS router
COPY --from=build /out/dot1os /dot1os
COPY --from=rows /out/etc /etc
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
