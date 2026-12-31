#!/usr/bin/env python3
"""Unit tests for build-program.sh, check-dtb.sh, and stage-firmware.py. Run by `make test`."""

import os
import shutil
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent


def run_stage_fw(linux_dir, modules_dir, fw_out, extra_env):
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("CHIP_FIRMWARE", "MT76_FIRMWARE"))
    }
    env.update(extra_env)
    return subprocess.run(
        ["python3", str(HERE / "kernel" / "stage-firmware.py"), str(linux_dir), str(modules_dir), str(fw_out)],
        env=env,
        capture_output=True,
        text=True,
    )


def test_stage_firmware():
    # 1. Valid staging into root (".") and custom vendor subdir with matching .modinfo.
    for dst_rel, mod_fw in [(".", "a.bin"), ("vendorx", "vendorx/a.bin")]:
        with tempfile.TemporaryDirectory() as td:
            td = Path(td)
            src = td / "linux" / "vendor" / "fw"
            mods = td / "modules"
            out = td / "firmware"
            src.mkdir(parents=True)
            mods.mkdir(parents=True)
            (src / "a.bin").write_bytes(b"fwdata")
            (mods / "drv.ko").write_bytes(b"head\0firmware=" + mod_fw.encode() + b"\0tail\0")
            r = run_stage_fw(
                td / "linux",
                mods,
                out,
                {
                    "CHIP_FIRMWARE": "a.bin",
                    "CHIP_FIRMWARE_SRC": "vendor/fw",
                    "CHIP_FIRMWARE_DIR": dst_rel,
                },
            )
            assert r.returncode == 0, f"expected ok for {dst_rel}: {r.stdout} {r.stderr}"
            expected = out / "a.bin" if dst_rel == "." else out / dst_rel / "a.bin"
            assert expected.read_bytes() == b"fwdata"
            assert "firmware check ok" in r.stdout

    # 2. Symlink blob is rejected loudly.
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        src = td / "linux" / "dot1os" / "wifi" / "mt76" / "firmware"
        mods = td / "modules"
        out = td / "firmware"
        src.mkdir(parents=True)
        mods.mkdir(parents=True)
        (src / "real.bin").write_bytes(b"real")
        (src / "link.bin").symlink_to("real.bin")
        r = run_stage_fw(td / "linux", mods, out, {"CHIP_FIRMWARE": "link.bin"})
        assert r.returncode != 0, "symlink firmware must fail"
        assert "non-regular or empty" in r.stderr, r.stderr

    # 3. Zero-byte blob is rejected loudly.
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        src = td / "linux" / "dot1os" / "wifi" / "mt76" / "firmware"
        mods = td / "modules"
        out = td / "firmware"
        src.mkdir(parents=True)
        mods.mkdir(parents=True)
        (src / "empty.bin").write_bytes(b"")
        r = run_stage_fw(td / "linux", mods, out, {"CHIP_FIRMWARE": "empty.bin"})
        assert r.returncode != 0, "empty firmware must fail"
        assert "non-regular or empty" in r.stderr, r.stderr

    # 4. Missing source file fails loudly.
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        mods = td / "modules"
        mods.mkdir()
        r = run_stage_fw(td / "linux", mods, td / "firmware", {"CHIP_FIRMWARE": "missing.bin"})
        assert r.returncode != 0, "missing source must fail"
        assert "missing firmware source" in r.stderr, r.stderr

    # 5. Staged firmware path not declared in .modinfo fails loudly.
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        src = td / "linux" / "dot1os" / "wifi" / "mt76" / "firmware"
        mods = td / "modules"
        out = td / "firmware"
        src.mkdir(parents=True)
        mods.mkdir(parents=True)
        (src / "wrong.bin").write_bytes(b"data")
        (mods / "drv.ko").write_bytes(b"\0firmware=other/expected.bin\0")
        r = run_stage_fw(td / "linux", mods, out, {"CHIP_FIRMWARE": "wrong.bin", "CHIP_FIRMWARE_DIR": "."})
        assert r.returncode != 0, "undeclared firmware must fail"
        assert "not declared in module .modinfo" in r.stderr, r.stderr

    # 6. Legacy MT76_FIRMWARE / MT76_FIRMWARE_DIR fallback works.
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        src = td / "linux" / "dot1os" / "wifi" / "mt76" / "firmware"
        mods = td / "modules"
        out = td / "firmware"
        src.mkdir(parents=True)
        mods.mkdir(parents=True)
        (src / "legacy.bin").write_bytes(b"legacy")
        (mods / "mt.ko").write_bytes(b"\0firmware=mediatek/legacy.bin\0")
        r = run_stage_fw(
            td / "linux",
            mods,
            out,
            {"MT76_FIRMWARE": "legacy.bin", "MT76_FIRMWARE_DIR": "mediatek"},
        )
        assert r.returncode == 0, f"legacy fallback failed: {r.stderr}"
        assert (out / "mediatek" / "legacy.bin").read_bytes() == b"legacy"

    # 7. Succeeds when no .ko declares firmware= (in-tree driver).
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        src = td / "linux" / "vendor" / "fw"
        mods = td / "modules"
        out = td / "firmware"
        src.mkdir(parents=True)
        mods.mkdir(parents=True)
        (src / "intree.bin").write_bytes(b"ok")
        r = run_stage_fw(
            td / "linux",
            mods,
            out,
            {"CHIP_FIRMWARE": "intree.bin", "CHIP_FIRMWARE_SRC": "vendor/fw"},
        )
        assert r.returncode == 0, f"no-declared-firmware case failed: {r.stderr}"
        assert (out / "intree.bin").read_bytes() == b"ok"

    # 8. Accepts firmware declared in modules.builtin.modinfo alongside a .ko declaring another blob.
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        src = td / "linux" / "vendor" / "fw"
        mods = td / "modules"
        out = td / "firmware"
        src.mkdir(parents=True)
        mods.mkdir(parents=True)
        (src / "wo.bin").write_bytes(b"wofw")
        (src / "wifi.bin").write_bytes(b"wififw")
        (mods / "wifi.ko").write_bytes(b"\0firmware=mediatek/wifi.bin\0")
        (td / "linux" / "modules.builtin.modinfo").write_bytes(b"mtk_eth.firmware=mediatek/wo.bin\0")
        r = run_stage_fw(
            td / "linux",
            mods,
            out,
            {
                "CHIP_FIRMWARE": "wifi.bin wo.bin",
                "CHIP_FIRMWARE_SRC": "vendor/fw",
                "CHIP_FIRMWARE_DIR": "mediatek",
            },
        )
        assert r.returncode == 0, f"builtin modinfo firmware failed: {r.stderr}"
        assert (out / "mediatek" / "wo.bin").read_bytes() == b"wofw"


def make_stub_repo(tmp: Path) -> Path:
    repo = tmp / "repo"
    shutil.copytree(ROOT / "image", repo / "image")
    parts = repo / "image" / "parts.sh"
    parts.write_text('#!/bin/sh\nmkdir -p "$(dirname "$0")/../target/parts/$1"\n')
    parts.chmod(0o755)
    name = repo / "image" / "name.sh"
    name.write_text("#!/bin/sh\necho dot1os-test\n")
    name.chmod(0o755)
    return repo


def test_build_program():
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        repo = make_stub_repo(td)
        bin_dir = td / "bin"
        bin_dir.mkdir()
        log_file = td / "calls.log"
        log_file.write_text("")

        (bin_dir / "docker").write_text(
            f"""#!/bin/sh
echo "DOCKER $*" >> "{log_file}"
if [ "$1" = "run" ]; then
    # Extract target triple from CARGO_TARGET_* or install path in command string.
    cmd=""
    for a in "$@"; do cmd="$a"; done
    for bin in dot1os dot1os-stage1; do
        t=$(printf '%s' "$cmd" | sed -n "s|.*/out/\\([^/]*/release/$bin\\).*|\\1|p")
        if [ -n "$t" ]; then
            mkdir -p "$(dirname "{repo}/target/$t")"
            printf '1234567890' > "{repo}/target/$t"
        fi
    done
fi
exit 0
"""
        )
        (bin_dir / "docker").chmod(0o755)

        (bin_dir / "cargo").write_text(
            f"""#!/bin/sh
env_bits=""
for v in HOSTAPD_PARTS ARMV7_UNKNOWN_LINUX_MUSLEABIHF_OPENSSL_DIR; do
    eval val=\\${{$v:-}}
    [ -z "$val" ] || env_bits="$env_bits $v=$val"
done
echo "CARGO$env_bits $*" >> "{log_file}"
target=""
pkg=""
prev=""
for a in "$@"; do
    [ "$prev" = "--target" ] && target="$a"
    [ "$prev" = "-p" ] && pkg="$a"
    prev="$a"
done
if [ -n "$target" ] && [ -n "$pkg" ]; then
    mkdir -p "{repo}/target/$target/release"
    printf '1234567890' > "{repo}/target/$target/release/$pkg"
fi
exit 0
"""
        )
        (bin_dir / "cargo").chmod(0o755)

        env = dict(os.environ, PATH=f"{bin_dir}:{os.environ['PATH']}")

        # mt7621: Docker build-std with -latomic, --features hostapd, and dot1os-stage1.
        log_file.write_text("")
        r = subprocess.run([str(repo / "image" / "build-program.sh"), "mt7621"], env=env, capture_output=True, text=True)
        assert r.returncode == 0, f"mt7621 failed: {r.stderr}"
        log = log_file.read_text()
        assert "MIPSEL_UNKNOWN_LINUX_GNU_OPENSSL_DIR=/parts" in log, log
        assert "-C link-arg=-latomic" in log, log
        assert "--features hostapd" in log, log
        assert "dot1os-stage1" in log, log
        assert "cargo test" not in log, log

        # octeon: Docker build-std with cargo test --lib, no -latomic, no hostapd, no stage1.
        log_file.write_text("")
        r = subprocess.run([str(repo / "image" / "build-program.sh"), "octeon"], env=env, capture_output=True, text=True)
        assert r.returncode == 0, f"octeon failed: {r.stderr}"
        log = log_file.read_text()
        assert "cargo test -q --locked -Zbuild-std=std,panic_abort,test --target mips64-unknown-linux-gnuabi64 --workspace --lib" in log, log
        assert "-latomic" not in log, log
        assert "--features hostapd" not in log, log
        assert "dot1os-stage1" not in log, log

        # virt: host cargo build and DOT1OS_LIMIT enforcement.
        log_file.write_text("")
        r = subprocess.run(
            [str(repo / "image" / "build-program.sh"), "virt"],
            env=dict(env, DOT1OS_LIMIT="100", STAGE1_LIMIT="100"),
            capture_output=True,
            text=True,
        )
        assert r.returncode == 0, f"virt failed: {r.stderr}"
        log = log_file.read_text()
        assert "CARGO" in log and "DOCKER" not in log, log
        assert "ARMV7_UNKNOWN_LINUX_MUSLEABIHF_OPENSSL_DIR=" in log, log
        assert "10 bytes of 100" in r.stdout, r.stdout

        r_fail = subprocess.run(
            [str(repo / "image" / "build-program.sh"), "virt"],
            env=dict(env, DOT1OS_LIMIT="5"),
            capture_output=True,
            text=True,
        )
        assert r_fail.returncode != 0, "exceeding DOT1OS_LIMIT must fail"
        assert "exceeds limit" in r_fail.stderr, r_fail.stderr


def test_check_dtb():
    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        bin_dir = td / "bin"
        bin_dir.mkdir()
        cpp_log = td / "cpp.log"
        cpp_log.write_text("")

        (bin_dir / "cpp").write_text(
            f"""#!/bin/sh
echo "CPP $*" >> "{cpp_log}"
cat <<'EOF'
/dts-v1/;
/ {{}};
EOF
"""
        )
        (bin_dir / "cpp").chmod(0o755)
        (bin_dir / "dtc").write_text("#!/bin/sh\ncat >/dev/null\nexit ${FAKE_DTC_RC:-0}\n")
        (bin_dir / "dtc").chmod(0o755)

        linux = td / "fake-linux"
        (linux / "arch" / "mips" / "boot" / "dts" / "ralink").mkdir(parents=True)
        (linux / "arch" / "arm" / "boot" / "dts" / "qcom").mkdir(parents=True)
        (linux / "include").mkdir(parents=True)
        (linux / "arch" / "mips" / "boot" / "dts" / "ralink" / "mt7621_samknows_whitebox-v8.dts").write_text("/dts-v1/; / {};\n")
        (linux / "arch" / "arm" / "boot" / "dts" / "qcom" / "qcom-ipq4019-whw03v2.dts").write_text("/dts-v1/; / {};\n")
        subprocess.run(["git", "init", "-q", str(linux)], check=True)
        subprocess.run(["git", "-C", str(linux), "config", "user.email", "test@example.com"], check=True)
        subprocess.run(["git", "-C", str(linux), "config", "user.name", "Test"], check=True)
        subprocess.run(["git", "-C", str(linux), "add", "."], check=True)
        subprocess.run(["git", "-C", str(linux), "commit", "-q", "-m", "init"], check=True)

        env = dict(os.environ, PATH=f"{bin_dir}:{os.environ['PATH']}")

        # samknows-sk-wb8 resolves ralink/mt7621_samknows_whitebox-v8.dts.
        cpp_log.write_text("")
        r = subprocess.run([str(ROOT / "image" / "kernel" / "check-dtb.sh"), "samknows-sk-wb8", str(linux)], env=env, capture_output=True, text=True)
        assert r.returncode == 0, f"samknows-sk-wb8 failed: {r.stdout} {r.stderr}"
        assert "ok: samknows-sk-wb8 (ralink/mt7621_samknows_whitebox-v8.dtb)" in r.stdout, r.stdout
        assert "mt7621_samknows_whitebox-v8.dts" in cpp_log.read_text()

        # linksys-whw03v2 prefers board.dts.
        cpp_log.write_text("")
        r = subprocess.run([str(ROOT / "image" / "kernel" / "check-dtb.sh"), "linksys-whw03v2", str(linux)], env=env, capture_output=True, text=True)
        assert r.returncode == 0, f"linksys-whw03v2 failed: {r.stdout} {r.stderr}"
        assert str(ROOT / "image" / "routers" / "linksys-whw03v2" / "board.dts") in cpp_log.read_text()

        # small has no device_tree and skips cleanly.
        r = subprocess.run([str(ROOT / "image" / "kernel" / "check-dtb.sh"), "small", str(linux)], env=env, capture_output=True, text=True)
        assert r.returncode == 0, r.stderr
        assert "skip: small has no device_tree" in r.stdout, r.stdout

        # dtc error propagates non-zero.
        r = subprocess.run(
            [str(ROOT / "image" / "kernel" / "check-dtb.sh"), "samknows-sk-wb8", str(linux)],
            env=dict(env, FAKE_DTC_RC="1"),
            capture_output=True,
            text=True,
        )
        assert r.returncode != 0, "dtc failure must fail check-dtb.sh"


def test_wpas_symbol_isolation():
    dockerfile = (ROOT / "Dockerfile").read_text()
    assert "for tool in ar nm ranlib objcopy strip;" in dockerfile, "Dockerfile must symlink musl-nm"
    wifi_sh = (ROOT / "image" / "tools" / "wifi.sh").read_text()
    assert "--keep-global-symbol" not in wifi_sh, "wifi.sh must not demote wpa_supplicant globals to STB_LOCAL"
    assert "--redefine-syms=wpas.syms" in wifi_sh, "wifi.sh must prefix wpa_supplicant globals via --redefine-syms"
    assert "> wpas.nm" in wifi_sh, "wifi.sh must capture nm output without a silent shell pipe"
    assert "[ -s wpas.syms ]" in wifi_sh, "wifi.sh must fail when wpas.syms is empty"

    with tempfile.TemporaryDirectory() as td:
        td = Path(td)
        (td / "wpas_a.c").write_text("int helper(void) { return 41; }\n")
        (td / "wpas_main.c").write_text("int helper(void); int main(void) { return helper() + 1; }\n")
        (td / "hostapd.c").write_text(
            "int helper(void) { return 10; }\n"
            "int wpa_supplicant_main(void);\n"
            "int main(void) { return (helper() == 10 && wpa_supplicant_main() == 42) ? 0 : 1; }\n"
        )
        subprocess.run(["cc", "-ffunction-sections", "-fdata-sections", "-c", "wpas_a.c", "wpas_main.c"], cwd=td, check=True)
        subprocess.run(["objcopy", "--redefine-sym", "main=wpa_supplicant_main", "wpas_main.o"], cwd=td, check=True)
        subprocess.run(
            ["cc", "-r", "-nostdlib", "-Wl,--gc-sections", "-Wl,-u,wpa_supplicant_main", "-o", "wpas_all.o", "wpas_a.o", "wpas_main.o"],
            cwd=td,
            check=True,
        )
        nm = subprocess.run(["nm", "--defined-only", "-g", "--format=posix", "wpas_all.o"], cwd=td, check=True, capture_output=True, text=True)
        syms = [
            f"{line.split()[0]} __wpas_{line.split()[0]}"
            for line in nm.stdout.splitlines()
            if line.strip() and line.split()[0] != "wpa_supplicant_main"
        ]
        (td / "wpas.syms").write_text("\n".join(syms) + "\n")
        subprocess.run(["objcopy", "--redefine-syms=wpas.syms", "--strip-debug", "wpas_all.o"], cwd=td, check=True)
        nm_after = subprocess.run(["nm", "--defined-only", "-g", "--format=posix", "wpas_all.o"], cwd=td, check=True, capture_output=True, text=True)
        globals_after = {line.split()[0] for line in nm_after.stdout.splitlines() if line.strip()}
        assert "wpa_supplicant_main" in globals_after, globals_after
        assert "__wpas_helper" in globals_after, globals_after
        assert "helper" not in globals_after, globals_after

        subprocess.run(["ar", "rc", "libwpasupplicant.a", "wpas_all.o"], cwd=td, check=True)
        subprocess.run(["cc", "hostapd.c", "libwpasupplicant.a", "-o", "combined"], cwd=td, check=True)
        subprocess.run([str(td / "combined")], cwd=td, check=True)


if __name__ == "__main__":
    test_stage_firmware()
    test_build_program()
    test_check_dtb()
    test_wpas_symbol_isolation()
    print("ok: build-program, check-dtb, stage-firmware, and wpas-symbol-isolation")
