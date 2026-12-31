//! Says where hostapd is, which `image/tools` built: `make arm` puts it in `HOSTAPD_PARTS`.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(have_wpasupplicant)");
    println!("cargo:rerun-if-env-changed=HOSTAPD_PARTS");
    if std::env::var_os("CARGO_FEATURE_LINKED").is_none() {
        return;
    }
    let parts = std::env::var("HOSTAPD_PARTS").expect("HOSTAPD_PARTS says where hostapd is, see `make arm`");
    println!("cargo:rerun-if-changed={parts}/lib/libhostapd.a");
    println!("cargo:rustc-link-search=native={parts}/lib");
    for library in ["hostapd", "nl-route-3", "nl-genl-3", "nl-3"] {
        println!("cargo:rustc-link-lib=static={library}");
    }
    if std::path::Path::new(&format!("{parts}/lib/libwpasupplicant.a")).exists() {
        println!("cargo:rerun-if-changed={parts}/lib/libwpasupplicant.a");
        println!("cargo:rustc-link-lib=static=wpasupplicant");
        println!("cargo:rustc-cfg=have_wpasupplicant");
    }
    // OpenSSL is the one that the `openssl` crate brings, and both use it.
}
