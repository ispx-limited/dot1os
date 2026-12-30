//! End-to-end container escape, cgroup OOM/pids, HostObject and Privileged tests.
//!
//! Marked `#[ignore = "needs root"]` so unprivileged `make test` stays green.
//! Run as root (for example inside `docker run --rm --privileged`).

use dot1os_jail::cgroup::AppCgroup;
use dot1os_jail::{ContainerMount, ContainerNetwork, ContainerSetup, enter_and_exec};
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

const PROBE_C: &str = r#"
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <netinet/ip_icmp.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/ptrace.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysmacros.h>
#include <sys/wait.h>
#include <unistd.h>

static int status_has(const char *needle) {
    int fd = open("/proc/self/status", O_RDONLY);
    if (fd < 0) return 0;
    char buf[4096];
    ssize_t n = read(fd, buf, sizeof(buf) - 1);
    close(fd);
    if (n <= 0) return 0;
    buf[n] = '\0';
    return strstr(buf, needle) != NULL;
}

static int fail(const char *msg) {
    fprintf(stderr, "FAIL: %s (errno=%d)\n", msg, errno);
    return 1;
}

static int check_fence(void) {
    if (getpid() != 1) return fail("not PID 1");

    int fd = open("/proc/self/uid_map", O_RDONLY);
    if (fd < 0) return fail("open uid_map");
    char ubuf[128] = {0};
    if (read(fd, ubuf, sizeof(ubuf) - 1) <= 0) return fail("read uid_map");
    close(fd);
    if (!strstr(ubuf, "65534")) return fail("uid_map does not map to 65534");

    /* Only FDs 0, 1, 2 open (ignore our own opendir fd by reading /proc/self/fd carefully). */
    DIR *d = opendir("/proc/self/fd");
    if (!d) return fail("opendir /proc/self/fd");
    int dfd = dirfd(d);
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (ent->d_name[0] == '.') continue;
        int f = atoi(ent->d_name);
        if (f > 2 && f != dfd) { closedir(d); return fail("extra open fd leaked"); }
    }
    closedir(d);

    if (access("/sys", F_OK) == 0) return fail("/sys exists");
    if (access("/sys/fs/cgroup", F_OK) == 0) return fail("/sys/fs/cgroup exists");
    if (open("/proc/sys/kernel/core_pattern", O_WRONLY) >= 0) return fail("core_pattern writable");
    if (open("/write-test", O_CREAT | O_WRONLY, 0644) >= 0) return fail("rootfs writable");

    d = opendir("/dev");
    if (!d) return fail("opendir /dev");
    int dev_count = 0;
    while ((ent = readdir(d)) != NULL) {
        if (ent->d_name[0] == '.') continue;
        const char *n = ent->d_name;
        if (strcmp(n, "null") && strcmp(n, "zero") && strcmp(n, "full") &&
            strcmp(n, "random") && strcmp(n, "urandom")) {
            closedir(d);
            return fail("unexpected /dev node");
        }
        dev_count++;
    }
    closedir(d);
    if (dev_count != 5) return fail("expected 5 /dev nodes");

    if (mknod("/tmp/evildev", S_IFCHR | 0666, makedev(1, 3)) == 0) return fail("mknod succeeded");

    if (!status_has("CapEff:\t0000000000000000")) return fail("CapEff not zero");
    if (!status_has("CapBnd:\t0000000000000000")) return fail("CapBnd not zero");
    if (!status_has("NoNewPrivs:\t1")) return fail("NoNewPrivs not 1");

    errno = 0;
    if (unshare(CLONE_NEWUSER) == 0 || errno != EPERM) return fail("unshare not EPERM");
    errno = 0;
    if (mount("none", "/tmp", "tmpfs", 0, NULL) == 0 || errno != EPERM) return fail("mount not EPERM");
    errno = 0;
    if (setns(-1, 0) == 0 || errno != EPERM) return fail("setns not EPERM");
    errno = 0;
    if (ptrace(PTRACE_TRACEME, 0, 0, 0) == 0 || errno != EPERM) return fail("ptrace not EPERM");
    errno = 0;
    if (syscall(SYS_clone, CLONE_NEWUSER | SIGCHLD, 0, 0, 0, 0) >= 0 || errno != EPERM) {
        return fail("clone(CLONE_NEWUSER) not EPERM");
    }

    /* Isolated network namespace has only lo. */
    fd = open("/proc/net/dev", O_RDONLY);
    if (fd < 0) return fail("open /proc/net/dev");
    char nbuf[1024] = {0};
    ssize_t nn = read(fd, nbuf, sizeof(nbuf) - 1);
    close(fd);
    if (nn <= 0) return fail("read /proc/net/dev");
    int ifaces = 0;
    char *line = strtok(nbuf, "\n");
    while (line) {
        if (strchr(line, ':')) {
            if (!strstr(line, "lo:")) return fail("non-lo interface visible");
            ifaces++;
        }
        line = strtok(NULL, "\n");
    }
    if (ifaces != 1) return fail("expected only lo");

    fprintf(stdout, "ALL_CHECKS_OK\n");
    fflush(stdout);
    return 0;
}

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "check";
    if (strcmp(mode, "check") == 0) {
        return check_fence();
    }
    if (strcmp(mode, "oom") == 0) {
        size_t n = 32 * 1024 * 1024;
        volatile char *p = malloc(n);
        if (!p) return 2;
        for (size_t i = 0; i < n; i += 4096) p[i] = 1;
        return p[0] == 2 ? 1 : 0;
    }
    if (strcmp(mode, "forkbomb") == 0) {
        int rejected = 0;
        for (int i = 0; i < 64; i++) {
            pid_t pid = fork();
            if (pid == 0) { sleep(2); _exit(0); }
            if (pid < 0) { rejected = 1; break; }
        }
        while (wait(NULL) > 0) {}
        return rejected ? 0 : 3;
    }
    if (strcmp(mode, "hostmount") == 0) {
        int fd = open("/host-data/secret.txt", O_RDONLY);
        if (fd < 0) return 4;
        char buf[64] = {0};
        ssize_t n = read(fd, buf, sizeof(buf) - 1);
        close(fd);
        return (n > 0 && strstr(buf, "mounted-ok")) ? 0 : 5;
    }
    if (strcmp(mode, "privileged") == 0) {
        if (status_has("CapEff:\t0000000000000000")) return 6;
        if (status_has("NoNewPrivs:\t1")) return 7;
        return 0;
    }
    if (strcmp(mode, "net") == 0) {
        if (!status_has("CapEff:\t0000000000000000")) return fail("net CapEff not zero");
        int rfd = open("/etc/resolv.conf", O_RDONLY);
        if (rfd < 0) return fail("open /etc/resolv.conf");
        char rbuf[256] = {0};
        ssize_t rn = read(rfd, rbuf, sizeof(rbuf) - 1);
        close(rfd);
        if (rn <= 0 || !strstr(rbuf, "nameserver 172.30.1.1")) return fail("bad resolv.conf");
        int nfd = open("/proc/net/dev", O_RDONLY);
        if (nfd < 0) return fail("open /proc/net/dev");
        char nbuf[1024] = {0};
        ssize_t nn = read(nfd, nbuf, sizeof(nbuf) - 1);
        close(nfd);
        if (nn <= 0 || !strstr(nbuf, "eth0:")) return fail("eth0 missing");
        int ps = socket(AF_INET, SOCK_DGRAM, IPPROTO_ICMP);
        if (ps < 0) return fail("ping socket failed");
        struct timeval tv = {2, 0};
        setsockopt(ps, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
        struct sockaddr_in dst = {0};
        dst.sin_family = AF_INET;
        inet_pton(AF_INET, "172.30.1.1", &dst.sin_addr);
        struct icmphdr hdr = {0};
        hdr.type = ICMP_ECHO;
        hdr.un.echo.sequence = htons(1);
        if (sendto(ps, &hdr, sizeof(hdr), 0, (struct sockaddr *)&dst, sizeof(dst)) < 0) {
            close(ps);
            return fail("ping sendto failed");
        }
        char reply[128];
        ssize_t pr = recv(ps, reply, sizeof(reply), 0);
        close(ps);
        if (pr <= 0) return fail("ping reply missing");
        return 0;
    }
    if (strcmp(mode, "sharenet") == 0) {
        if (getuid() != 65534) return fail("sharenet not uid 65534");
        if (!status_has("CapEff:\t0000000000000000")) return fail("sharenet CapEff not zero");
        if (!status_has("NoNewPrivs:\t1")) return fail("sharenet NoNewPrivs not 1");
        errno = 0;
        if (unshare(CLONE_NEWUSER) == 0 || errno != EPERM) return fail("sharenet unshare not EPERM");
        return 0;
    }
    return 9;
}
"#;

fn compile_static_probe(dir: &std::path::Path) -> PathBuf {
    if let Ok(existing) = std::env::var("JAIL_TEST_PROBE") {
        let p = PathBuf::from(existing);
        if p.is_file() {
            return p;
        }
    }
    let src = dir.join("probe.c");
    let bin = dir.join("probe");
    fs::write(&src, PROBE_C).unwrap();
    let status = Command::new("cc")
        .args(["-O2", "-static", "-o"])
        .arg(&bin)
        .arg(&src)
        .status()
        .expect("cc -static failed to run");
    assert!(status.success(), "cc -static compilation failed");
    bin
}

fn install_probe(probe: &std::path::Path, root: &std::path::Path) -> Result<(), String> {
    let dst = root.join("probe");
    fs::copy(probe, &dst).map_err(|e| e.to_string())?;
    fs::set_permissions(&dst, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    Ok(())
}

#[test]
#[ignore = "needs root"]
fn container_closes_all_escapes_and_enforces_limits() {
    let base = std::env::temp_dir().join(format!("dot1os-jail-esc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let probe = compile_static_probe(&base);

    // Hold an extra FD open across spawn to prove CVE-2024-21626 mitigation closes it.
    let _leaked = File::open("/dev/null").unwrap();

    // 1. Default fenced container: all 13 checks + memory measurement.
    let cg = AppCgroup::create("esc-check", 8192, 50, 16).unwrap();
    let setup = ContainerSetup {
        root_dir: base.join("r-check"),
        argv: vec!["/probe".into(), "check".into()],
        ..ContainerSetup::default()
    };
    let code = enter_and_exec(&setup, Some(&cg), |root| install_probe(&probe, root)).unwrap();
    let mem_peak = cg.memory_peak().unwrap_or(0);
    let mem_cur = cg.memory_current().unwrap_or(0);
    cg.remove();
    assert_eq!(code, 0, "escape check failed inside fenced container");
    eprintln!("measured fenced container memory.peak (probe): {mem_peak} bytes (current after exit: {mem_cur})");

    // 2. OOM kill enforcement (8 MiB limit vs 32 MiB allocation).
    let cg_oom = AppCgroup::create("esc-oom", 8192, 50, 16).unwrap();
    let setup_oom = ContainerSetup {
        root_dir: base.join("r-oom"),
        argv: vec!["/probe".into(), "oom".into()],
        ..ContainerSetup::default()
    };
    let code_oom = enter_and_exec(&setup_oom, Some(&cg_oom), |root| install_probe(&probe, root)).unwrap();
    let oom = cg_oom.was_oom_killed();
    cg_oom.remove();
    assert!(oom || code_oom != 0, "expected OOM kill: code={code_oom} oom={oom}");
    assert!(oom, "cgroup memory.events did not record oom/oom_kill");

    // 3. Process limit enforcement (pids.max = 8 vs 64 forks).
    let cg_pids = AppCgroup::create("esc-pids", 8192, 50, 8).unwrap();
    let setup_pids = ContainerSetup {
        root_dir: base.join("r-pids"),
        argv: vec!["/probe".into(), "forkbomb".into()],
        ..ContainerSetup::default()
    };
    let code_pids = enter_and_exec(&setup_pids, Some(&cg_pids), |root| install_probe(&probe, root)).unwrap();
    let pids_hit = cg_pids.pids_rejected();
    cg_pids.remove();
    assert_eq!(code_pids, 0, "forkbomb should have been rejected");
    assert!(pids_hit, "cgroup pids.events did not record max hit");

    // 4. HostObject bind mount works when explicitly configured.
    let host_dir = base.join("host-data");
    fs::create_dir_all(&host_dir).unwrap();
    fs::write(host_dir.join("secret.txt"), "mounted-ok").unwrap();
    let setup_hm = ContainerSetup {
        root_dir: base.join("r-hm"),
        argv: vec!["/probe".into(), "hostmount".into()],
        host_mounts: vec![ContainerMount { source: host_dir, destination: "/host-data".into(), read_only: true }],
        ..ContainerSetup::default()
    };
    let code_hm = enter_and_exec(&setup_hm, None, |root| install_probe(&probe, root)).unwrap();
    assert_eq!(code_hm, 0, "HostObject read-only bind mount failed");

    // 5. Privileged mode lifts capabilities and NoNewPrivs.
    let setup_priv = ContainerSetup {
        root_dir: base.join("r-priv"),
        argv: vec!["/probe".into(), "privileged".into()],
        privileged: true,
        ..ContainerSetup::default()
    };
    let code_priv = enter_and_exec(&setup_priv, None, |root| install_probe(&probe, root)).unwrap();
    assert_eq!(code_priv, 0, "Privileged mode did not lift fence");

    // 6. Isolated veth network configures eth0, resolv.conf, and unprivileged ping socket.
    let setup_net = ContainerSetup {
        root_dir: base.join("r-net"),
        argv: vec!["/probe".into(), "net".into()],
        network: Some(ContainerNetwork {
            host_iface: "app99".into(),
            gw_v4: "172.30.1.1".parse().unwrap(),
            app_v4: "172.30.1.2".parse().unwrap(),
            gw_v6: "fd00:d105:0:99::1".parse().unwrap(),
            app_v6: "fd00:d105:0:99::2".parse().unwrap(),
        }),
        ..ContainerSetup::default()
    };
    let code_net = enter_and_exec(&setup_net, None, |root| install_probe(&probe, root)).unwrap();
    assert_eq!(code_net, 0, "Isolated container veth/ping/resolv failed");

    // 7. ShareParentNetwork drops to non-root UID 65534 with zero caps and seccomp.
    let setup_sn = ContainerSetup {
        root_dir: base.join("r-sn"),
        argv: vec!["/probe".into(), "sharenet".into()],
        share_parent_network: true,
        ..ContainerSetup::default()
    };
    let code_sn = enter_and_exec(&setup_sn, None, |root| install_probe(&probe, root)).unwrap();
    assert_eq!(code_sn, 0, "ShareParentNetwork did not drop to non-root with fence");

    let _ = fs::remove_dir_all(&base);
}
