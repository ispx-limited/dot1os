//! hostapd in the same file as dot1os (decision 0032). It is still a process of its own, with the user and the
//! rights of the Wi-Fi manager, and shares nothing with the others but the bytes on flash and the pages they are in.

use std::io;

/// Is hostapd from here on, with these arguments, and ends as it does.
#[cfg(feature = "linked")]
#[allow(unsafe_code)]
pub fn run(arguments: impl Iterator<Item = String>) -> io::Result<()> {
    use std::ffi::{CString, c_char, c_int};
    unsafe extern "C" {
        fn hostapd_main(count: c_int, arguments: *const *const c_char) -> c_int;
    }
    let texts =
        std::iter::once("hostapd".to_string()).chain(arguments).map(CString::new).collect::<Result<Vec<_>, _>>()?;
    let mut pointers = texts.iter().map(|text| text.as_ptr()).collect::<Vec<_>>();
    // C has a null after the last one.
    pointers.push(std::ptr::null());
    // SAFETY: this is the `main` of hostapd under another name. It gets what the C library would give it: so many texts
    // that end with a zero, and a null after them, all of which outlive the call. No other thread runs yet.
    let code = unsafe { hostapd_main(texts.len() as c_int, pointers.as_ptr()) };
    std::process::exit(code)
}

#[cfg(not(feature = "linked"))]
pub fn run(_: impl Iterator<Item = String>) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "there is no hostapd in this program"))
}

/// Is wpa_supplicant from here on, with these arguments, and ends as it does.
#[cfg(all(feature = "linked", have_wpasupplicant))]
#[allow(unsafe_code)]
pub fn run_client(arguments: impl Iterator<Item = String>) -> io::Result<()> {
    use std::ffi::{CString, c_char, c_int};
    unsafe extern "C" {
        fn wpa_supplicant_main(count: c_int, arguments: *const *const c_char) -> c_int;
    }
    let texts = std::iter::once("wpa_supplicant".to_string())
        .chain(arguments)
        .map(CString::new)
        .collect::<Result<Vec<_>, _>>()?;
    let mut pointers = texts.iter().map(|text| text.as_ptr()).collect::<Vec<_>>();
    pointers.push(std::ptr::null());
    // SAFETY: `wpa_supplicant_main` is the renamed `main` of wpa_supplicant in a symbol-localized archive.
    let code = unsafe { wpa_supplicant_main(texts.len() as c_int, pointers.as_ptr()) };
    std::process::exit(code)
}

#[cfg(not(all(feature = "linked", have_wpasupplicant)))]
pub fn run_client(_: impl Iterator<Item = String>) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "there is no wpa_supplicant in this program"))
}
