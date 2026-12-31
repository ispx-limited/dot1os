#!/bin/sh
# Probes /sys/class/leds one LED at a time for router.toml onboarding.
# Uses only POSIX builtins plus cat, sed, sleep, and rm (minimal BusyBox).
#
#   diag-leds [--auto [seconds]]
set -u

LEDS_DIR="${LEDS_DIR:-/sys/class/leds}"
AUTO=0
SECS=3

if [ "${1:-}" = "--auto" ]; then
    AUTO=1
    SECS="${2:-3}"
    case "$SECS" in
        ''|*[!0-9]*)
            echo "usage: diag-leds [--auto [seconds]]" >&2
            exit 1
            ;;
    esac
elif [ -n "${1:-}" ]; then
    echo "usage: diag-leds [--auto [seconds]]" >&2
    exit 1
fi

STATE="/tmp/diag-leds.$$"
OUT="/tmp/diag-leds-out.$$"
: > "$STATE"
: > "$OUT"

active_trigger() {
    if [ -r "$1/trigger" ]; then
        sed -n 's/.*\[\([^]]*\)\].*/\1/p' "$1/trigger" 2>/dev/null
    fi
}

restore() {
    while IFS='|' read -r name trig bright; do
        [ -n "$name" ] || continue
        dir="$LEDS_DIR/$name"
        [ -d "$dir" ] || continue
        # On Linux, writing brightness=0 after setting a trigger clears the trigger back to none.
        if [ -n "$trig" ] && [ "$trig" != "none" ] && [ -w "$dir/trigger" ]; then
            printf '%s' "$trig" > "$dir/trigger" 2>/dev/null || true
        else
            if [ -n "$trig" ] && [ -w "$dir/trigger" ]; then
                printf '%s' "$trig" > "$dir/trigger" 2>/dev/null || true
            fi
            if [ -n "$bright" ] && [ -w "$dir/brightness" ]; then
                printf '%s' "$bright" > "$dir/brightness" 2>/dev/null || true
            fi
        fi
    done < "$STATE"
    rm -f "$STATE" "$OUT"
}
trap restore EXIT INT TERM

if [ ! -d "$LEDS_DIR" ]; then
    echo "diag-leds: no $LEDS_DIR" >&2
    exit 1
fi

total=0
for dir in "$LEDS_DIR"/*; do
    [ -d "$dir" ] || continue
    name="${dir##*/}"
    trig=$(active_trigger "$dir")
    bright=$(cat "$dir/brightness" 2>/dev/null || printf '0')
    printf '%s|%s|%s\n' "$name" "$trig" "$bright" >> "$STATE"
    total=$((total + 1))
done

if [ "$total" -eq 0 ]; then
    echo "diag-leds: no LEDs found in $LEDS_DIR" >&2
    exit 0
fi

# Turn all LEDs off so only the probed LED illuminates.
for dir in "$LEDS_DIR"/*; do
    [ -d "$dir" ] || continue
    if [ -w "$dir/trigger" ]; then
        printf 'none' > "$dir/trigger" 2>/dev/null || true
    fi
    if [ -w "$dir/brightness" ]; then
        printf '0' > "$dir/brightness" 2>/dev/null || true
    fi
done

echo "[leds]" > "$OUT"
idx=0
while IFS='|' read -r name trig bright; do
    [ -n "$name" ] || continue
    dir="$LEDS_DIR/$name"
    idx=$((idx + 1))
    max=$(cat "$dir/max_brightness" 2>/dev/null || printf '1')
    [ -n "$max" ] || max=1

    has_timer=0
    if [ -r "$dir/trigger" ]; then
        trigs=$(cat "$dir/trigger" 2>/dev/null || true)
        case " $trigs " in
            *" timer "*|*" [timer] "*) has_timer=1 ;;
        esac
    fi
    if [ "$has_timer" -eq 1 ] && [ -w "$dir/trigger" ]; then
        printf 'timer' > "$dir/trigger" 2>/dev/null || true
        [ -w "$dir/delay_on" ] && printf '150' > "$dir/delay_on" 2>/dev/null || true
        [ -w "$dir/delay_off" ] && printf '150' > "$dir/delay_off" 2>/dev/null || true
    elif [ -w "$dir/brightness" ]; then
        printf '%s' "$max" > "$dir/brightness" 2>/dev/null || true
    fi

    echo "[$idx/$total] $name (max=$max, saved=${trig:-none})"
    if [ "$AUTO" -eq 1 ]; then
        if [ "$SECS" -gt 0 ]; then
            sleep "$SECS"
        fi
        printf '%s = { at = "%s" } # max %s, saved %s\n' "$idx" "$name" "$max" "${trig:-none}" >> "$OUT"
    else
        printf '  label (empty to skip): '
        IFS= read -r label || label=""
        if [ -n "$label" ]; then
            printf '  trigger (default-on, wan, wifi, netdev:<iface>, or empty): '
            IFS= read -r want_trig || want_trig=""
            if [ -n "$want_trig" ]; then
                printf '%s = { label = "%s", at = "%s", X_ISPX-CO_Trigger = "%s" }\n' "$idx" "$label" "$name" "$want_trig" >> "$OUT"
            else
                printf '%s = { label = "%s", at = "%s" }\n' "$idx" "$label" "$name" >> "$OUT"
            fi
        fi
    fi

    if [ -w "$dir/trigger" ]; then
        printf 'none' > "$dir/trigger" 2>/dev/null || true
    fi
    if [ -w "$dir/brightness" ]; then
        printf '0' > "$dir/brightness" 2>/dev/null || true
    fi
done < "$STATE"

echo ""
cat "$OUT"
