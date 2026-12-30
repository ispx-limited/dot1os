# Linux for a family of chips: the release from kernel.org, OpenWrt's patches for the
# chip, and a configuration of our own. See decision 0015.
#
# The result keeps its build tree, so that putting a file system inside the
# kernel is a link and not a build.
FROM debian:trixie-slim AS source
RUN apt-get update -qq && apt-get install -qqy --no-install-recommends \
    bc bison bzip2 ca-certificates cpio curl device-tree-compiler flex gcc gcc-arm-linux-gnueabihf gcc-mips64-linux-gnuabi64 git \
    libc6-dev libssl-dev make patch python3 u-boot-tools xz-utils zstd >/dev/null
# One pair of versions, checked by its hashes.
ENV OPENWRT=9b2171e9c4934faed2e074f9075c26686b55b505 \
    LINUX=6.12.122 \
    LINUX_SHA256=9996dbb27157f37ead16b49d64fef540a5a49e87165aeb129dd088d1dfc18f3a
WORKDIR /build
RUN curl -fsSL "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-$LINUX.tar.xz" -o linux.tar.xz \
    && echo "$LINUX_SHA256  linux.tar.xz" | sha256sum -c - && tar xJf linux.tar.xz && mv "linux-$LINUX" linux && rm linux.tar.xz
RUN git init -q openwrt && cd openwrt && git remote add origin https://github.com/openwrt/openwrt.git \
    && git sparse-checkout set target/linux/generic target/linux/ipq40xx target/linux/armsr target/linux/octeon scripts \
    && git fetch -q --depth 1 --filter=blob:none origin "$OPENWRT" && git checkout -q FETCH_HEAD

FROM source AS patched
ARG CHIP
COPY kernel/patch.sh kernel/check.sh chips /build/
RUN . "/build/$CHIP/chip.conf" && sh patch.sh "$OPENWRT"

FROM patched AS built
ARG CHIP
RUN apt-get update -qq && apt-get install -qqy --no-install-recommends \
    cryptsetup-bin squashfs-tools >/dev/null && rm -rf /var/lib/apt/lists/*
COPY kernel/common.config kernel/small.config /build/
ENV KBUILD_BUILD_USER=dot1os KBUILD_BUILD_HOST=dot1os
RUN . "./$CHIP/chip.conf" && export ARCH CROSS_COMPILE="$CROSS" && from=openwrt/target/linux/$OPENWRT && cd linux && : > .config \
    && ours="../common.config ${SMALL:+../small.config} ../$CHIP/kernel.config" \
    && for file in "../openwrt/target/linux/generic/config-6.12" "../$from/config-6.12" "../$from/armv7/config-6.12" \
           $ours; do \
           [ ! -e "$file" ] || cat "$file" >> .config; done \
    && make -s olddefconfig && sh ../check.sh $ours \
    && make -s -j"$(nproc)" "$(basename "$KERNEL")"
