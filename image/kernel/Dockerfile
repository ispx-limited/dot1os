# syntax=docker/dockerfile:1
# Linux for a family of chips built from the pinned dot1os-linux tree (decision 0044).
#
# Built from a staged context created by `make image-parts` containing:
#   linux.tar.zst, chip.conf, common.config, small.config, wifi-kernel.config,
#   check.sh, order.py, kernel.config, and optional wifi.config.
#
# Uses a BuildKit ccache mount keyed per chip so toggling kernel config options
# reuses compiled object files across rebuilds and worktrees.
# The result keeps its build tree so linking a new dot1os image is fast,
# while deleting the ephemeral module signing private key before committing.
FROM debian:trixie-slim AS built
RUN apt-get update -qq && apt-get install -qqy --no-install-recommends \
    bc bison bzip2 ca-certificates ccache cpio cryptsetup-bin device-tree-compiler flex \
    gcc gcc-arm-linux-gnueabihf gcc-aarch64-linux-gnu gcc-mips-linux-gnu gcc-mipsel-linux-gnu gcc-mips64-linux-gnuabi64 libc6-dev libssl-dev \
    make openssl patch python3 squashfs-tools u-boot-tools xz-utils zstd >/dev/null \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /usr/local/ccache-bin \
    && for cc in gcc arm-linux-gnueabihf-gcc aarch64-linux-gnu-gcc mips-linux-gnu-gcc mipsel-linux-gnu-gcc mips64-linux-gnuabi64-gcc; do \
        ln -s /usr/bin/ccache "/usr/local/ccache-bin/$cc"; \
    done

WORKDIR /build
COPY linux.tar.zst /tmp/linux.tar.zst
RUN mkdir -p /build/linux /build/modules \
    && tar --zstd -xf /tmp/linux.tar.zst -C /build/linux \
    && rm -f /tmp/linux.tar.zst
COPY chip.conf common.config small.config wifi-kernel.config check.sh order.py kernel.config /build/
COPY wifi.config* /build/

ARG CHIP=virt
ENV KBUILD_BUILD_USER=dot1os KBUILD_BUILD_HOST=dot1os
RUN --mount=type=cache,id=dot1os-ccache-${CHIP},target=/ccache \
    set -eu; \
    export PATH="/usr/local/ccache-bin:$PATH" \
        CCACHE_DIR=/ccache \
        CCACHE_BASEDIR=/build/linux \
        CCACHE_NOHASHDIR=1 \
        CCACHE_SLOPPINESS=time_macros,file_macro; \
    . /build/chip.conf; \
    export ARCH CROSS_COMPILE="$CROSS"; \
    cd /build/linux; \
    : > .config; \
    ours="/build/common.config ${SMALL:+/build/small.config} ${WIFI:+/build/wifi-kernel.config} /build/kernel.config"; \
    for file in dot1os/config/generic.config dot1os/config/chip.config $ours; do \
        [ ! -e "$file" ] || cat "$file" >> .config; \
    done; \
    make -s olddefconfig; \
    sh /build/check.sh $ours; \
    make -s -j"$(nproc)" "$(basename "$KERNEL")" modules; \
    if [ -e /build/wifi.config ]; then \
        bp=/build/linux/dot1os/wifi/backports; \
        cp /build/wifi.config "$bp/defconfig"; \
        make -C "$bp" ARCH="$ARCH" CROSS_COMPILE="$CROSS" KLIB_BUILD=/build/linux \
            KLIB=/build/modules EXTRA_CFLAGS="-I$bp/include" MODPROBE=true \
            KBUILD_LDFLAGS_MODULE_PREREQ= usedefconfig; \
        (cd "$bp" && sh /build/check.sh /build/wifi.config); \
        make -C "$bp" -j"$(nproc)" ARCH="$ARCH" CROSS_COMPILE="$CROSS" KLIB_BUILD=/build/linux \
            KLIB=/build/modules EXTRA_CFLAGS="-I$bp/include" MODPROBE=true \
            KBUILD_LDFLAGS_MODULE_PREREQ= CPTCFG_CFG80211_EXTRA_REGDB_KEYDIR= modules; \
        find "$bp" -name '*.ko' -exec cp {} /build/modules/ \; ; \
        if [ -n "${MT76:-}" ]; then \
            mt=/build/linux/dot1os/wifi/mt76; \
            bp_ver=$(cat "$bp/compat_version"); \
            make -C /build/linux -j"$(nproc)" ARCH="$ARCH" CROSS_COMPILE="$CROSS" \
                M="$mt" KBUILD_EXTRA_SYMBOLS="$bp/Module.symvers" \
                NOSTDINC_FLAGS="-I$mt -I$bp/backport-include/uapi -I$bp/backport-include -I$bp/include/uapi -I$bp/include -include $bp/backport-include/backport/autoconf.h -include $bp/backport-include/backport/backport.h -DBACKPORTS_GIT_TRACKED=\\\"$bp_ver\\\" -DCONFIG_MT76_LEDS ${MT76_CFLAGS:-}" \
                $MT76 modules; \
            find "$mt" -name '*.ko' -exec cp {} /build/modules/ \; ; \
        fi; \
        if [ -n "${MT76_FIRMWARE:-}" ]; then \
            fwdir="/build/firmware/${MT76_FIRMWARE_DIR:-mediatek}"; \
            mkdir -p "$fwdir"; \
            for fw in $MT76_FIRMWARE; do \
                cp "/build/linux/dot1os/wifi/mt76/firmware/$fw" "$fwdir/"; \
            done; \
        fi; \
        for ko in /build/modules/*.ko; do \
            "${CROSS}strip" --strip-debug "$ko"; \
            /build/linux/scripts/sign-file sha256 \
                /build/linux/certs/signing_key.pem \
                /build/linux/certs/signing_key.x509 "$ko"; \
        done; \
        if [ -d /build/firmware ]; then \
            python3 -c 'import os, pathlib, sys; fw_root = pathlib.Path("/build/firmware"); declared = set(); [declared.update(p[9:].decode("ascii", "ignore") for p in pathlib.Path("/build/modules", f).read_bytes().split(b"\0") if p.startswith(b"firmware=")) for f in os.listdir("/build/modules") if f.endswith(".ko")]; staged = set(); bad = []; [bad.append(f"non-regular or empty: {p}") if (p.is_symlink() or not p.is_file() or p.stat().st_size == 0) else staged.add(str(p.relative_to(fw_root))) for p in fw_root.rglob("*") if p.is_symlink() or not p.is_dir()]; bad += [f"staged firmware not declared in module .modinfo: {s}" for s in sorted(staged - declared) if declared]; sys.exit("\n".join(bad)) if bad else print(f"firmware check ok: {sorted(staged)}")'; \
        fi; \
        python3 /build/order.py /build/modules; \
        if [ -e /build/linux/certs/signing_key.x509 ]; then \
            openssl x509 -inform DER -in /build/linux/certs/signing_key.x509 -out /build/linux/certs/dot1os_module_key.pem; \
            sed -i 's|^CONFIG_MODULE_SIG_KEY=.*|CONFIG_MODULE_SIG_KEY=""|' /build/linux/.config; \
            sed -i 's|^CONFIG_SYSTEM_TRUSTED_KEYS=.*|CONFIG_SYSTEM_TRUSTED_KEYS="certs/dot1os_module_key.pem"|' /build/linux/.config; \
            make -s olddefconfig; \
        fi; \
    fi; \
    rm -f /build/linux/certs/signing_key.pem /build/linux/certs/signing_key.x509
