# The SSH server and the shell for images made to find faults with. An image
# without them is the same in every other way.
FROM debian:trixie-slim AS build
ARG CHIP=virt
RUN dpkg --add-architecture armhf && dpkg --add-architecture arm64 && apt-get update -qq && apt-get install -qqy --no-install-recommends \
    bzip2 ca-certificates curl gcc gcc-arm-linux-gnueabihf gcc-aarch64-linux-gnu gcc-mips64-linux-gnuabi64 libc6-dev libc6-dev-mips64-cross \
    linux-libc-dev-armhf-cross linux-libc-dev-arm64-cross make musl-dev:armhf musl-dev:arm64 >/dev/null
WORKDIR /build
# musl, so that a static program is small and needs nothing beside it.
RUN lib=/usr/lib/arm-linux-musleabihf inc=/usr/include/arm-linux-musleabihf && ls $lib/libc.a $inc/stdio.h \
    && ln -s /usr/arm-linux-gnueabihf/include/linux /usr/arm-linux-gnueabihf/include/asm \
             /usr/arm-linux-gnueabihf/include/asm-generic /usr/arm-linux-gnueabihf/include/mtd $inc/ \
    && gcc=$(dirname "$(arm-linux-gnueabihf-gcc -print-libgcc-file-name)") \
    && printf '%s\n' '#!/bin/sh' \
       'case " $* " in *" -c "*|*" -E "*|*" -S "*|*" -r "*|*" -nostdlib "*) link= ;; *) link=yes ;; esac' \
       "set -- -nostdinc -isystem $inc -isystem $gcc/include \"\$@\"" \
       "[ -z \"\$link\" ] || set -- -static -nostdlib $lib/crt1.o $lib/crti.o $gcc/crtbeginT.o \"\$@\" -L$lib -Wl,--start-group -lc -lgcc -lgcc_eh -Wl,--end-group $gcc/crtend.o $lib/crtn.o" \
       'exec arm-linux-gnueabihf-gcc -Os "$@"' > /usr/local/bin/arm-musl-gcc && chmod +x /usr/local/bin/arm-musl-gcc \
    && for tool in ar strip ranlib nm objcopy; do ln -s "$(command -v arm-linux-gnueabihf-$tool)" "/usr/local/bin/arm-musl-$tool"; done
RUN lib=/usr/lib/aarch64-linux-musl inc=/usr/include/aarch64-linux-musl && ls $lib/libc.a $inc/stdio.h \
    && ln -s /usr/aarch64-linux-gnu/include/linux /usr/aarch64-linux-gnu/include/asm \
             /usr/aarch64-linux-gnu/include/asm-generic /usr/aarch64-linux-gnu/include/mtd $inc/ \
    && gcc=$(dirname "$(aarch64-linux-gnu-gcc -print-libgcc-file-name)") \
    && printf '%s\n' '#!/bin/sh' \
       'case " $* " in *" -c "*|*" -E "*|*" -S "*|*" -r "*|*" -nostdlib "*) link= ;; *) link=yes ;; esac' \
       "set -- -nostdinc -isystem $inc -isystem $gcc/include \"\$@\"" \
       "[ -z \"\$link\" ] || set -- -static -nostdlib $lib/crt1.o $lib/crti.o $gcc/crtbeginT.o \"\$@\" -L$lib -Wl,--start-group -lc -lgcc -lgcc_eh -Wl,--end-group $gcc/crtend.o $lib/crtn.o" \
       'exec aarch64-linux-gnu-gcc -Os "$@"' > /usr/local/bin/aarch64-musl-gcc && chmod +x /usr/local/bin/aarch64-musl-gcc \
    && for tool in ar strip ranlib nm objcopy; do ln -s "$(command -v aarch64-linux-gnu-$tool)" "/usr/local/bin/aarch64-musl-$tool"; done
# On 64-bit MIPS there is no such musl package, so it is the C library that Debian has.
RUN printf '%s\n' '#!/bin/sh' 'exec mips64-linux-gnuabi64-gcc -static -Os "$@"' > /usr/local/bin/mips-static-gcc \
    && chmod +x /usr/local/bin/mips-static-gcc \
    && for tool in ar strip ranlib nm objcopy; do ln -s "$(command -v mips64-linux-gnuabi64-$tool)" "/usr/local/bin/mips-static-$tool"; done
COPY chips /chips
RUN . "/chips/$CHIP/chip.conf" && case "$ARCH" in arm) echo "PRE=arm-musl HOST=arm-linux-musleabihf OPENSSL_FOR=linux-armv4" ;; \
    arm64) echo "PRE=aarch64-musl HOST=aarch64-linux-musl OPENSSL_FOR=linux-aarch64" ;; \
    mips) echo "PRE=mips-static HOST=mips64-linux-gnuabi64 OPENSSL_FOR=linux64-mips64" ;; esac > /pre
ENV DROPBEAR=2026.95 DROPBEAR_SHA256=931b8ed5e8f5493951af656bf0e52164e7cc49a073f8942fabb580472680ad36 \
    BUSYBOX=1.37.0 BUSYBOX_SHA256=3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4
RUN curl -fsSLO "https://matt.ucc.asn.au/dropbear/releases/dropbear-$DROPBEAR.tar.bz2" \
    && curl -fsSLO "https://www.busybox.net/downloads/busybox-$BUSYBOX.tar.bz2" \
    && printf '%s  %s\n' "$DROPBEAR_SHA256" "dropbear-$DROPBEAR.tar.bz2" "$BUSYBOX_SHA256" "busybox-$BUSYBOX.tar.bz2" | sha256sum -c - \
    && for file in *.tar.bz2; do tar xjf "$file"; done
COPY tools/busybox.config tools/dropbear.h /build/
RUN . /pre && cp dropbear.h "dropbear-$DROPBEAR/localoptions.h" && cd "dropbear-$DROPBEAR" \
    && ./configure --host=$HOST CC=$PRE-gcc AR=$PRE-ar RANLIB=$PRE-ranlib --enable-static --disable-zlib --disable-harden --disable-lastlog \
       --disable-utmp --disable-utmpx --disable-wtmp --disable-wtmpx --disable-pututline --disable-pututxline >/dev/null \
    && make -s -j"$(nproc)" PROGRAMS=dropbear >log 2>&1 || { tail -30 log; exit 1; }; $PRE-strip -o /dropbear dropbear
RUN . /pre && cd "busybox-$BUSYBOX" && make -s allnoconfig >/dev/null && grep '^CONFIG' ../busybox.config > want \
    && sed 's/=y/ /' want | while read -r name; do sed -i "/$name /d" .config; done && cat want >> .config \
    && yes '' 2>/dev/null | make -s oldconfig >/dev/null 2>&1 \
    && while read -r line; do case "$line" in CONFIG_*) grep -qxF "$line" .config || echo "not taken: $line" ;; esac; done < want \
    && make -s -j"$(nproc)" CROSS_COMPILE=$PRE- >log 2>&1 || { tail -30 log; exit 1; }; cp busybox /busybox

# The one cryptography library, for the link to the controller and for WPA3: the release with long support, until 2030.
RUN apt-get install -qqy --no-install-recommends perl >/dev/null
COPY tools/openssl.sh /build/
RUN mkdir -p /parts && . /pre && export PRE OPENSSL_FOR && sh openssl.sh /parts

# Wi-Fi, for the chips that have it: hostapd and the rules of each country. The firmware
# of its radios is in the file of each model. These go into an image whose router has radios, and not only to find faults.
ENV HOSTAPD=2.12 HOSTAPD_SHA256=f43502561c28ba47ab77e18e1a973d07361c68cc8b14178e619bd5796b70eabd \
    CLIENT_SHA256=08e23937e16d0155e55cab2b51f51fbe10d80a1aa91c4e15442645059b737ef6 \
    LIBNL=3.12.0 LIBNL_SHA256=fc51ca7196f1a3f5fdf6ffd3864b50f4f9c02333be28be4eeca057e103c0dd18 \
    REGDB=2026.09.03 REGDB_SHA256=b22e0901227b820cd1c280abe681a15b773a5103a5e10dc442e94ebb34cbf58d
RUN apt-get install -qqy --no-install-recommends bison flex perl pkg-config xz-utils >/dev/null
COPY tools/wifi.sh /build/
RUN sh wifi.sh libraries && if [ -d nl ]; then cp -R /parts/. nl/; fi
COPY tools/hostapd.config tools/client.config tools/add-vif.c /build/
RUN sh wifi.sh

FROM scratch
COPY --from=build /dropbear /busybox /wifi /
# What dot1os is linked with. See image/parts.sh.
COPY --from=build /parts /parts
