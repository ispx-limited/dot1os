# The control plane alone, as a static binary with nothing beside it.
FROM rust:1-slim-trixie AS build
WORKDIR /src
# The compiler is the one rust-toolchain.toml names, whatever the image holds.
COPY rust-toolchain.toml .
RUN rustup target add "$(uname -m)-unknown-linux-musl"
COPY . .
RUN cargo build --locked --release --target "$(uname -m)-unknown-linux-musl" \
    && mkdir -p /out/state && cp "target/$(uname -m)-unknown-linux-musl/release/dot1os" /out/

FROM scratch
COPY --from=build /out/dot1os /dot1os
COPY --from=build --chown=65532:65532 /out/state /var/lib/dot1os
VOLUME /var/lib/dot1os
USER 65532:65532
ENTRYPOINT ["/dot1os", "core"]
