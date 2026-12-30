#!/bin/sh
# Captures a single structured hardware bring-up report for dot1os onboarding.
# Uses only the BusyBox applets already present in image/tools/busybox.config.
#
#   diag-capture [out-file]
set -u

out="${1:-}"
emit() {
    echo "=== SYSTEM ==="
    date 2>&1 || true
    uptime 2>&1 || true
    cat /proc/version 2>&1 || true
    echo -n "cmdline: "; cat /proc/cmdline 2>&1 || true
    if [ -r /sys/firmware/devicetree/base/model ]; then
        echo "dt_model:"
        hexdump -C /sys/firmware/devicetree/base/model 2>&1 || true
    fi
    if [ -r /sys/firmware/devicetree/base/compatible ]; then
        echo "dt_compatible:"
        hexdump -C /sys/firmware/devicetree/base/compatible 2>&1 || true
    fi
    free 2>&1 || true
    head -n 8 /proc/meminfo 2>&1 || true
    grep -E '^(processor|model name|Hardware|CPU architecture|CPU part|BogoMIPS)' /proc/cpuinfo 2>&1 || true
    df 2>&1 || true

    echo "=== MOUNTS ==="
    cat /proc/mounts 2>&1 || true

    echo "=== FLASH ==="
    cat /proc/mtd 2>&1 || true
    if [ -d /sys/class/ubi ]; then
        for u in /sys/class/ubi/ubi*; do
            [ -e "$u" ] || continue
            un="${u##*/}"
            case "$un" in
                *_*)
                    echo "ubi_vol=$un name=$(cat "$u/name" 2>/dev/null) type=$(cat "$u/type" 2>/dev/null) resv=$(cat "$u/reserved_ebs" 2>/dev/null) data_bytes=$(cat "$u/data_bytes" 2>/dev/null) corrupted=$(cat "$u/corrupted" 2>/dev/null)"
                    ;;
                *)
                    echo "ubi_dev=$un total_ebs=$(cat "$u/total_eraseblocks" 2>/dev/null) avail_ebs=$(cat "$u/avail_eraseblocks" 2>/dev/null) eb_size=$(cat "$u/eraseblock_size" 2>/dev/null) bad_peb=$(cat "$u/bad_peb_count" 2>/dev/null) max_ec=$(cat "$u/max_ec" 2>/dev/null)"
                    ;;
            esac
        done
    fi
    if [ -d /sys/block ]; then
        ls -la /sys/block 2>&1 || true
    fi

    echo "=== PARTS ==="
    if [ -x /init ]; then
        /init parts 2>&1 || true
    fi

    echo "=== NETWORK ==="
    ip address 2>&1 || true
    echo "--- route4 ---"
    ip route 2>&1 || true
    echo "--- route6 ---"
    ip -6 route 2>&1 || true
    echo "--- arp ---"
    cat /proc/net/arp 2>&1 || true
    echo "--- sys_net ---"
    for n in /sys/class/net/*; do
        [ -e "$n" ] || continue
        name="${n##*/}"
        dsa="no"
        [ -d "$n/dsa" ] && dsa="yes"
        lowers=""
        uppers=""
        for l in "$n"/lower_*; do
            [ -e "$l" ] && lowers="$lowers ${l##*/lower_}"
        done
        for u in "$n"/upper_*; do
            [ -e "$u" ] && uppers="$uppers ${u##*/upper_}"
        done
        devlink=""
        [ -L "$n/device" ] && devlink=$(ls -ld "$n/device" 2>/dev/null | sed 's/.*-> //')
        phylink=""
        [ -L "$n/phydev" ] && phylink=$(ls -ld "$n/phydev" 2>/dev/null | sed 's/.*-> //')
        echo "net=$name state=$(cat "$n/operstate" 2>/dev/null) carrier=$(cat "$n/carrier" 2>/dev/null) speed=$(cat "$n/speed" 2>/dev/null) duplex=$(cat "$n/duplex" 2>/dev/null) addr=$(cat "$n/address" 2>/dev/null) dsa=$dsa lowers=[${lowers# }] uppers=[${uppers# }] device=$devlink phydev=$phylink"
    done

    echo "=== WIRELESS ==="
    if [ -d /sys/class/ieee80211 ]; then
        for w in /sys/class/ieee80211/*; do
            [ -e "$w" ] || continue
            wn="${w##*/}"
            devlink=""
            [ -L "$w/device" ] && devlink=$(ls -ld "$w/device" 2>/dev/null | sed 's/.*-> //')
            echo "phy=$wn name=$(cat "$w/name" 2>/dev/null) mac=$(cat "$w/macaddress" 2>/dev/null) device=$devlink"
        done
    else
        echo "no /sys/class/ieee80211"
    fi
    echo "--- modules ---"
    if [ -r /proc/modules ]; then
        cat /proc/modules 2>&1 || true
    else
        ls /sys/module 2>&1 || true
    fi
    echo "--- lib_firmware ---"
    if [ -d /lib/firmware ]; then
        ls -la /lib/firmware /lib/firmware/* 2>&1 || true
    fi

    echo "=== LEDS ==="
    if [ -d /sys/class/leds ]; then
        for l in /sys/class/leds/*; do
            [ -e "$l" ] || continue
            echo "led=${l##*/} brightness=$(cat "$l/brightness" 2>/dev/null) max=$(cat "$l/max_brightness" 2>/dev/null) trigger=$(cat "$l/trigger" 2>/dev/null)"
        done
    else
        echo "no /sys/class/leds"
    fi

    echo "=== THERMAL_AND_WATCHDOG ==="
    for z in /sys/class/thermal/thermal_zone*; do
        [ -e "$z" ] || continue
        echo "thermal=${z##*/} type=$(cat "$z/type" 2>/dev/null) temp=$(cat "$z/temp" 2>/dev/null)"
    done
    for w in /sys/class/watchdog/watchdog*; do
        [ -e "$w" ] || continue
        echo "watchdog=${w##*/} identity=$(cat "$w/identity" 2>/dev/null) state=$(cat "$w/state" 2>/dev/null) timeout=$(cat "$w/timeout" 2>/dev/null) bootstatus=$(cat "$w/bootstatus" 2>/dev/null)"
    done

    echo "=== OFFLOAD_AND_CONNTRACK ==="
    echo -n "ip_forward4: "; cat /proc/sys/net/ipv4/ip_forward 2>&1 || true
    echo -n "ip_forward6: "; cat /proc/sys/net/ipv6/conf/all/forwarding 2>&1 || true
    if [ -r /proc/net/nf_conntrack ]; then
        echo -n "conntrack_total: "; wc -l < /proc/net/nf_conntrack 2>&1 || true
        echo -n "conntrack_hw_offload: "; grep -c 'HW_OFFLOAD' /proc/net/nf_conntrack 2>&1 || true
    fi
    for p in /sys/kernel/debug/ppe*; do
        [ -d "$p" ] || continue
        echo "--- ${p##*/}/bind ---"
        head -n 40 "$p/bind" 2>&1 || true
    done

    echo "=== INTERRUPTS_AND_STAT ==="
    head -n 5 /proc/stat 2>&1 || true
    cat /proc/interrupts 2>&1 || true

    echo "=== PROCESSES ==="
    ps 2>&1 || true

    echo "=== DMESG ==="
    dmesg 2>&1 || true

    echo "=== PSTORE ==="
    if [ -d /sys/fs/pstore ]; then
        ls -la /sys/fs/pstore 2>&1 || true
    fi
}

if [ -n "$out" ]; then
    emit > "$out"
    echo "wrote $out ($(wc -c < "$out") bytes)"
else
    emit
fi
