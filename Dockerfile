# syntax=docker/dockerfile:1
# The control plane as a static binary. There are two images of it:
#
#   docker build -t dot1os .                          the control plane alone, with nothing beside it
#   docker build -t dot1os-router --target router .   a whole router, see docs/containers.md
# OpenSSL and hostapd, for the link to the controller and virtual Wi-Fi labs.
FROM rust:1-slim-trixie AS openssl
RUN apt-get update -qq && apt-get install -qqy --no-install-recommends \
    bison ca-certificates curl flex make musl-tools perl pkg-config xz-utils >/dev/null \
    && for tool in ar nm ranlib objcopy strip; do ln -s "$(command -v $tool)" /usr/local/bin/musl-$tool; done \
    && ln -s /usr/include/linux /usr/include/asm-generic "/usr/include/$(gcc -dumpmachine)/asm" "/usr/include/$(uname -m)-linux-musl/"
WORKDIR /build
COPY image/tools/openssl.sh .
RUN PRE=musl OPENSSL_FOR="linux-$(uname -m)" sh openssl.sh /parts
ENV HOSTAPD=2.12 HOSTAPD_SHA256=f43502561c28ba47ab77e18e1a973d07361c68cc8b14178e619bd5796b70eabd \
    CLIENT_SHA256=08e23937e16d0155e55cab2b51f51fbe10d80a1aa91c4e15442645059b737ef6 \
    LIBNL=3.12.0 LIBNL_SHA256=fc51ca7196f1a3f5fdf6ffd3864b50f4f9c02333be28be4eeca057e103c0dd18 \
    REGDB=2026.09.03 REGDB_SHA256=b22e0901227b820cd1c280abe681a15b773a5103a5e10dc442e94ebb34cbf58d
COPY image/tools/wifi.sh image/tools/hostapd.config image/tools/client.config ./
RUN printf 'PRE=musl HOST=%s-linux-musl\n' "$(uname -m)" > /pre \
    && WIFI=yes sh wifi.sh libraries \
    && cp -R /parts/. /build/nl/ \
    && WIFI=yes sh wifi.sh hostapd

FROM rust:1-slim-trixie AS build
COPY --from=openssl /parts /parts
# Only the part of the C compiler that reads headers is used, so it need not know musl.
ENV OPENSSL_DIR=/parts OPENSSL_STATIC=1 HOSTAPD_PARTS=/parts TARGET_CC=cc CRATE_CC_NO_DEFAULTS=1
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
    cargo build --locked --release --features hostapd --target "$(uname -m)-unknown-linux-musl" \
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
