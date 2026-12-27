//! Linux x86_64 SDK library version probe; never creates an API or reads credentials.
//! Build: rustc --edition=2024 tools/ctp-sdk-version.rs -o target/ctp-sdk-version
//! Loading a library runs its native initializers; inspect and pin its source/hash first.

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
compile_error!("This ABI probe currently supports Linux x86_64 only");

use std::{
    env,
    ffi::{CStr, CString, c_char, c_int, c_void},
    process,
};

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn dlclose(handle: *mut c_void) -> c_int;
}

struct Library(*mut c_void);

impl Drop for Library {
    fn drop(&mut self) {
        // The version string is copied before this handle is closed.
        unsafe {
            dlclose(self.0);
        }
    }
}

fn loader_error() -> String {
    let ptr = unsafe { dlerror() };
    if ptr.is_null() {
        "unknown loader error".into()
    } else {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

fn version(path: &str, symbol: &CStr) -> Result<String, String> {
    let path = CString::new(path).map_err(|_| "library path contains NUL".to_owned())?;
    // RTLD_NOW | RTLD_LOCAL. This loads native code, but does not call CreateFtdc*Api.
    let handle = unsafe { dlopen(path.as_ptr(), 2) };
    if handle.is_null() {
        return Err(loader_error());
    }
    let library = Library(handle);
    unsafe {
        dlerror();
    }
    let address = unsafe { dlsym(library.0, symbol.as_ptr()) };
    let error = unsafe { dlerror() };
    if !error.is_null() {
        return Err(unsafe { CStr::from_ptr(error) }
            .to_string_lossy()
            .into_owned());
    }
    if address.is_null() {
        return Err("GetApiVersion has a null address".into());
    }
    // Itanium ABI static C++ GetApiVersion(): const char*(), no this pointer.
    // Only use a library whose header and exported symbol have been inspected.
    let get_version: unsafe extern "C" fn() -> *const c_char =
        unsafe { std::mem::transmute(address) };
    let value = unsafe { get_version() };
    if value.is_null() {
        return Err("GetApiVersion returned null".into());
    }
    unsafe { CStr::from_ptr(value) }
        .to_str()
        .map(str::to_owned)
        .map_err(|_| "GetApiVersion is not UTF-8".into())
}

fn matches_version(value: &str, expected: &str) -> bool {
    value
        .strip_prefix('v')
        .and_then(|version| version.strip_prefix(expected))
        .is_some_and(|suffix| {
            suffix.is_empty() || suffix.starts_with('_') || suffix.starts_with(' ')
        })
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() != 3 || args.iter().any(|a| a.starts_with('-')) {
        return Err(
            "usage: ctp-sdk-version <md-library> <trader-library> <expected-version>".into(),
        );
    }
    let expected = &args[2];
    if expected.split('.').count() != 3
        || expected
            .split('.')
            .any(|p| p.is_empty() || !p.bytes().all(|c| c.is_ascii_digit()))
    {
        return Err("expected version must have three numeric components, e.g. 6.7.13".into());
    }
    for (kind, path, symbol) in [
        ("MD", &args[0], c"_ZN15CThostFtdcMdApi13GetApiVersionEv"),
        (
            "Trader",
            &args[1],
            c"_ZN19CThostFtdcTraderApi13GetApiVersionEv",
        ),
    ] {
        let actual = version(path, symbol).map_err(|e| format!("{kind}: {e}"))?;
        println!("{kind}: {actual}");
        if !matches_version(&actual, expected) {
            return Err(format!("{kind}: expected version {expected}, got {actual}"));
        }
    }
    println!(
        "Version probe passed; API construction, ABI layouts, connectivity and authentication remain unverified."
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::matches_version;

    #[test]
    fn requires_official_prefix_and_exact_version_boundary() {
        assert!(matches_version("v6.7.13", "6.7.13"));
        assert!(matches_version("v6.7.13_20260225 14:16:30.12079", "6.7.13"));
        assert!(matches_version("v6.7.13 build", "6.7.13"));
        assert!(!matches_version("v6.7.130", "6.7.13"));
        assert!(!matches_version("v6.7.13.0", "6.7.13"));
        assert!(!matches_version("v6.7.12", "6.7.13"));
        assert!(!matches_version("v6.7.13beta", "6.7.13"));
        assert!(!matches_version("6.7.13", "6.7.13"));
        assert!(!matches_version("third-party v6.7.13", "6.7.13"));
    }
}
