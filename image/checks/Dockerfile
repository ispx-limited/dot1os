# The tools for `make advisories`, `make coverage` and `make fuzz`, so that nobody has to
# install them. Nothing of this goes in an image for a router.
FROM rust:1-slim-trixie
COPY rust-toolchain.toml /toolchain/
WORKDIR /toolchain
# The compiler that everything else is built with.
RUN rustup component add llvm-tools && rustc --version \
    && apt-get update -qq && apt-get install -qqy --no-install-recommends ca-certificates curl g++ git libssl-dev pkg-config procps python3 >/dev/null
ENV DENY=0.22.3 DENY_SHA256=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c \
    COVERAGE=0.9.4 COVERAGE_SHA256=bbb821cd0a04d712d80a667724b86139373fdf534e51cdbf158ece6d90613267 \
    FUZZ=0.13.2 FUZZ_SHA256=b5b704018b63e0f151c17a057ac53b5111e1db545d1b9f72fee79f08a545931c
RUN for=x86_64-unknown-linux-musl from=https://github.com \
    && curl -fsSL -o deny $from/EmbarkStudios/cargo-deny/releases/download/$DENY/cargo-deny-$DENY-$for.tar.gz \
    && curl -fsSL -o coverage $from/taiki-e/cargo-llvm-cov/releases/download/v$COVERAGE/cargo-llvm-cov-$for.tar.gz \
    && curl -fsSL -o fuzz $from/rust-fuzz/cargo-fuzz/releases/download/$FUZZ/cargo-fuzz-$FUZZ-$for.tar.gz \
    && printf '%s  %s\n' $DENY_SHA256 deny $COVERAGE_SHA256 coverage $FUZZ_SHA256 fuzz | sha256sum -c - \
    && tar xzf deny --strip-components=1 -C /usr/local/bin cargo-deny-$DENY-$for/cargo-deny \
    && tar xzf coverage -C /usr/local/bin && tar xzf fuzz -C /usr/local/bin
# The flags for fuzzing are not stable, and this allows them in the compiler that we use.
ENV RUSTC_BOOTSTRAP=1 CARGO_HOME=/work/target/checks/cargo HOME=/tmp
WORKDIR /work
