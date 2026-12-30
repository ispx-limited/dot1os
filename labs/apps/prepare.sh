#!/bin/sh
# Builds a minimal OCI store with busybox for the 3 lab apps and patches their digests into first.json.
set -eu
images=${1:-dot1os}
work="target/labs/apps"
store="$work/store"
mkdir -p "$store"
cid=$(docker create "${images}-router")
ecid=
cleanup() {
    docker rm -f "$cid" >/dev/null 2>&1 || true
    [ -z "$ecid" ] || docker rm -f "$ecid" >/dev/null 2>&1 || true
}
trap cleanup EXIT
docker cp "$cid:/bin/busybox" "$work/busybox"
docker rm -f "$cid" >/dev/null
cid=
# Copy iputils ping and its shared libraries from the emulator image because busybox ping lacks SOCK_DGRAM fallback.
ping_root="$work/ping-root"
rm -rf "$ping_root"
mkdir -p "$ping_root"
ecid=$(docker create "${images}-emulator")
ping_libs=$(docker run --rm --entrypoint sh "${images}-emulator" -c 'ldd /usr/bin/ping | grep -o "/[^ ]*" | grep "^/"')
for f in /usr/bin/ping $ping_libs; do
    mkdir -p "$ping_root$(dirname "$f")"
    docker cp -L "$ecid:$f" "$ping_root$f"
done
docker rm -f "$ecid" >/dev/null
ecid=
trap - EXIT

python3 - "$work" <<'PY'
import gzip, hashlib, io, json, os, pathlib, sys, tarfile

work = pathlib.Path(sys.argv[1])
store = work / "store"
busybox = (work / "busybox").read_bytes()
ping_root = work / "ping-root"

# One shared OCI layer containing /bin/busybox.
def pack_layer(add_files):
    tar_buf = io.BytesIO()
    with tarfile.open(fileobj=tar_buf, mode="w") as tf:
        add_files(tf)
    diff_bytes = tar_buf.getvalue()
    diff_id = "sha256:" + hashlib.sha256(diff_bytes).hexdigest()
    gz_buf = io.BytesIO()
    with gzip.GzipFile(fileobj=gz_buf, mode="wb", mtime=0) as gz:
        gz.write(diff_bytes)
    layer_bytes = gz_buf.getvalue()
    layer_hex = hashlib.sha256(layer_bytes).hexdigest()
    (store / layer_hex).write_bytes(layer_bytes)
    return diff_id, layer_hex, len(layer_bytes)

def add_busybox(tf):
    info = tarfile.TarInfo("bin/busybox")
    info.size = len(busybox)
    info.mode = 0o755
    tf.addfile(info, io.BytesIO(busybox))

def add_ping(tf):
    for root, _, files in os.walk(ping_root):
        for name in sorted(files):
            full = pathlib.Path(root) / name
            rel = full.relative_to(ping_root).as_posix()
            data = full.read_bytes()
            info = tarfile.TarInfo(rel)
            info.size = len(data)
            info.mode = 0o755
            tf.addfile(info, io.BytesIO(data))

bb_diff, bb_hex, bb_size = pack_layer(add_busybox)
ping_diff, ping_hex, ping_size = pack_layer(add_ping)

import platform
arch = "arm64" if platform.machine() in ("aarch64", "arm64") else "amd64"

def write_app(script, with_ping=False):
    layers = [(bb_diff, bb_hex, bb_size)]
    if with_ping:
        layers.append((ping_diff, ping_hex, ping_size))
    cfg = {
        "architecture": arch,
        "os": "linux",
        "config": {"Entrypoint": ["/bin/busybox", "sh", "-c", script]},
        "rootfs": {"type": "layers", "diff_ids": [d for d, _, _ in layers]},
    }
    cfg_bytes = json.dumps(cfg, sort_keys=True).encode()
    cfg_hex = hashlib.sha256(cfg_bytes).hexdigest()
    (store / cfg_hex).write_bytes(cfg_bytes)
    manifest = {
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "application/vnd.oci.image.config.v1+json",
            "digest": f"sha256:{cfg_hex}",
            "size": len(cfg_bytes),
        },
        "layers": [{
            "mediaType": "application/vnd.oci.image.layer.v1.tar+gzip",
            "digest": f"sha256:{h}",
            "size": sz,
        } for _, h, sz in layers],
    }
    man_bytes = json.dumps(manifest, sort_keys=True).encode()
    man_hex = hashlib.sha256(man_bytes).hexdigest()
    (store / man_hex).write_bytes(man_bytes)
    return man_hex

webout_script = """
/bin/busybox mkdir -p /tmp/www
(
  while :; do
    web=$(/bin/busybox wget -q -T 2 -O - http://198.51.100.80 2>/dev/null | /bin/busybox tr -d '\\n')
    dns=$(/bin/busybox nslookup web.test 2>/dev/null | /bin/busybox awk '/Address/ && !/172\\.30\\.0\\.5/ {print $NF; exit}')
    /usr/bin/ping -c 1 -W 1 172.30.0.5 >/dev/null 2>&1 && ping_ok=ok || ping_ok=fail
    /bin/busybox wget -q -T 1 -O /dev/null http://172.30.0.10:8080/ >/dev/null 2>&1 && iso=fail || iso=ok
    printf 'WEB=%s\\nDNS=%s\\nPING=%s\\nISOLATED=%s\\n' "${web:-fail}" "${dns:-fail}" "$ping_ok" "$iso" >/tmp/www/index.html
    /bin/busybox sleep 1
  done
) &
exec /bin/busybox httpd -f -p 8080 -h /tmp/www
"""

noout_script = """
/bin/busybox mkdir -p /tmp/www
(
  while :; do
    /bin/busybox wget -q -T 1 -O /dev/null http://198.51.100.80 >/dev/null 2>&1 && out=open || out=blocked
    printf 'OUT=%s\\n' "$out" >/tmp/www/index.html
    /bin/busybox sleep 1
  done
) &
exec /bin/busybox httpd -f -p 8080 -h /tmp/www
"""

hostnet_script = """
while :; do
  if /bin/busybox grep -q 'eth1:' /proc/net/dev && /bin/busybox grep -q 'br1:' /proc/net/dev; then
    uid=$(/bin/busybox id -u)
    caps=$(/bin/busybox awk '/^CapEff:/ {print $2}' /proc/self/status)
    echo "HOSTNET=ok UID=$uid CAPEFF=$caps"
  else
    echo "HOSTNET=waiting"
  fi
  /bin/busybox sleep 1
done
"""

digests = {
    "0" * 64: write_app(webout_script, with_ping=True),
    "1" * 64: write_app(noout_script),
    "2" * 64: write_app(hostnet_script),
}

first_path = work / "cpe" / "first.json"
text = first_path.read_text()
for old, new in digests.items():
    text = text.replace(old, new)
first_path.write_text(text)
PY
rm -rf "$work/busybox" "$work/ping-root"
