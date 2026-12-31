#!/usr/bin/env bash
# Generic bench helper for U-Boot TFTP RAM boots and recovery.
# Configures a NetworkManager Ethernet profile without touching the default route,
# runs a TFTP-only dnsmasq instance with --bind-dynamic (survives link flaps),
# and restores the previous NetworkManager settings on stop.
set -euo pipefail

usage() {
  cat <<'EOF' >&2
Usage:
  tftp-bench.sh start --iface <dev> --nm-con <profile> --server-cidr <ip/prefix> --image <path> --filename <name> [--state-dir <dir>]
  tftp-bench.sh status [--state-dir <dir>]
  tftp-bench.sh stop [--keep-ip] [--state-dir <dir>]
EOF
  exit 1
}

require_root() {
  if [ "$(id -u)" -ne 0 ]; then
    echo "tftp-bench.sh: must run as root (try sudo)" >&2
    exit 1
  fi
}

cmd="${1:-}"
[ -n "$cmd" ] || usage
shift

iface=""
nm_con=""
server_cidr=""
image=""
filename=""
state_dir="/tmp/tftp-bench"
keep_ip=0

while [ "$#" -gt 0 ]; do
  case "$1" in
    --iface) iface="${2:-}"; shift 2 ;;
    --nm-con) nm_con="${2:-}"; shift 2 ;;
    --server-cidr) server_cidr="${2:-}"; shift 2 ;;
    --image) image="${2:-}"; shift 2 ;;
    --filename) filename="${2:-}"; shift 2 ;;
    --state-dir) state_dir="${2:-}"; shift 2 ;;
    --keep-ip) keep_ip=1; shift ;;
    -h|--help) usage ;;
    *) echo "tftp-bench.sh: unknown argument: $1" >&2; usage ;;
  esac
done

pid_file="$state_dir/dnsmasq.pid"
log_file="$state_dir/tftp.log"
root_dir="$state_dir/root"
nm_env="$state_dir/nm.env"

stop_dnsmasq() {
  if [ -f "$pid_file" ]; then
    local pid
    pid="$(cat "$pid_file" 2>/dev/null || true)"
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
      sleep 0.3
      kill -9 "$pid" 2>/dev/null || true
    fi
    rm -f "$pid_file"
  fi
}

case "$cmd" in
  start)
    require_root
    [ -n "$iface" ] && [ -n "$nm_con" ] && [ -n "$server_cidr" ] && [ -n "$image" ] && [ -n "$filename" ] || usage
    if [ ! -f "$image" ]; then
      echo "tftp-bench.sh: image not found: $image" >&2
      exit 1
    fi
    command -v nmcli >/dev/null || { echo "tftp-bench.sh: nmcli not found" >&2; exit 1; }
    command -v dnsmasq >/dev/null || { echo "tftp-bench.sh: dnsmasq not found" >&2; exit 1; }

    mkdir -p "$root_dir"
    chmod 755 "$state_dir" "$root_dir"
    cp -f "$image" "$root_dir/$filename"
    chmod 644 "$root_dir/$filename"
    sha256sum "$root_dir/$filename"

    if [ ! -f "$nm_env" ]; then
      prev_method="$(nmcli -g ipv4.method con show "$nm_con")"
      prev_addrs="$(nmcli -g ipv4.addresses con show "$nm_con")"
      prev_gw="$(nmcli -g ipv4.gateway con show "$nm_con")"
      prev_never="$(nmcli -g ipv4.never-default con show "$nm_con")"
      {
        printf 'SAVED_CON=%q\n' "$nm_con"
        printf 'SAVED_IFACE=%q\n' "$iface"
        printf 'PREV_METHOD=%q\n' "$prev_method"
        printf 'PREV_ADDRS=%q\n' "$prev_addrs"
        printf 'PREV_GW=%q\n' "$prev_gw"
        printf 'PREV_NEVER=%q\n' "$prev_never"
      } > "$nm_env"
    fi

    nmcli con mod "$nm_con" \
      ipv4.method manual \
      ipv4.addresses "$server_cidr" \
      ipv4.gateway "" \
      ipv4.never-default yes
    nmcli con up "$nm_con" >/dev/null

    stop_dnsmasq
    : > "$log_file"
    chmod 644 "$log_file"
    dnsmasq \
      --port=0 \
      --enable-tftp \
      --tftp-root="$root_dir" \
      --interface="$iface" \
      --bind-dynamic \
      --log-facility="$log_file" \
      --pid-file="$pid_file"

    sleep 0.3
    echo "=== listener ==="
    ss -ulnp | grep -E ':69\b' || { echo "tftp-bench.sh: UDP/69 listener not found" >&2; exit 1; }
    echo "=== interface ==="
    ip -br addr show "$iface"
    if command -v ufw >/dev/null && ufw status 2>/dev/null | grep -qi '^Status: active'; then
      echo "warning: ufw is active; verify UDP/69 is allowed on $iface" >&2
    fi
    ;;

  status)
    if [ -f "$pid_file" ]; then
      pid="$(cat "$pid_file" 2>/dev/null || true)"
      if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
        echo "dnsmasq: running (pid $pid)"
      else
        echo "dnsmasq: stale pid file ($pid)"
      fi
    else
      echo "dnsmasq: stopped"
    fi
    ss -ulnp 2>/dev/null | grep -E ':69\b' || echo "udp/69: not listening"
    if [ -f "$nm_env" ]; then
      # shellcheck disable=SC1090
      . "$nm_env"
      ip -br addr show "$SAVED_IFACE" 2>/dev/null || true
    fi
    if [ -f "$log_file" ]; then
      echo "=== tftp.log ==="
      tail -n 20 "$log_file"
    fi
    ;;

  stop)
    require_root
    stop_dnsmasq
    if [ "$keep_ip" -eq 0 ]; then
      if [ -f "$nm_env" ]; then
        # shellcheck disable=SC1090
        . "$nm_env"
        nmcli con mod "$SAVED_CON" \
          ipv4.method "$PREV_METHOD" \
          ipv4.addresses "$PREV_ADDRS" \
          ipv4.gateway "$PREV_GW" \
          ipv4.never-default "$PREV_NEVER"
        nmcli con up "$SAVED_CON" >/dev/null 2>&1 || true
      fi
      rm -rf "$state_dir"
      echo "stopped dnsmasq, restored NetworkManager profile, removed $state_dir"
    else
      echo "stopped dnsmasq (kept interface IP and $state_dir)"
    fi
    ;;

  *)
    usage
    ;;
esac
