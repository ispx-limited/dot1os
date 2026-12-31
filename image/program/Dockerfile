# The program for a chip that Rust has no ready-made library for, so the library is
# built as well. Bench routers only.
FROM rust:1-slim-trixie AS build
WORKDIR /src
# The compiler that everything else is built with. Building the library is not a
# stable feature, and RUSTC_BOOTSTRAP is what allows it.
COPY rust-toolchain.toml .
RUN rustup component add rust-src && apt-get update -qq \
    && apt-get install -qqy --no-install-recommends gcc-mips-linux-gnu libc6-dev-mips-cross gcc-mipsel-linux-gnu libc6-dev-mipsel-cross gcc-mips64-linux-gnuabi64 libc6-dev-mips64-cross qemu-user >/dev/null
# Rust 1.101 comes with libc 0.2.191, which has the wrong numbers for sockets on
# mips64. 0.2.192 is right (rust-lang/libc 5651). Goes when Rust has it.
RUN lock="$(rustc --print sysroot)/lib/rustlib/src/rust/library/Cargo.lock" \
    && sed -i '/^name = "libc"$/,/^$/{ s/"0.2.191"/"0.2.192"/; s/65cd87c9a6d60536580b316ad985726104730a5151c99845f2490428ef91240a/8cccbe505377e09edd634cc071be482879f2a2c6e8503a71693da34dba924308/ }' "$lock" \
    && grep -A3 '^name = "libc"$' "$lock" | grep -q 8cccbe505377e09edd634cc071be482879f2a2c6e8503a71693da34dba924308
ENV RUSTC_BOOTSTRAP=1 CARGO_TARGET_MIPS64_UNKNOWN_LINUX_GNUABI64_LINKER=mips64-linux-gnuabi64-gcc \
    CARGO_TARGET_MIPS64_UNKNOWN_LINUX_GNUABI64_RUSTFLAGS="-C target-feature=+crt-static" \
    CARGO_TARGET_MIPS64_UNKNOWN_LINUX_GNUABI64_RUNNER=qemu-mips64
COPY . .
