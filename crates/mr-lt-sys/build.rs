use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=shim");
    let library = pkg_config::Config::new()
        .atleast_version("2.0.10")
        .probe("libtorrent-rasterbar")
        .expect("libtorrent-rasterbar 2.0.10 or newer is required");
    if !library.version.starts_with("2.0.") {
        println!("cargo::rustc-cfg=lt_2_1");
    }

    let mut build = cxx_build::bridge("src/lib.rs");
    build.files(["shim/alerts.cpp", "shim/crash.cpp", "shim/disk_io.cpp", "shim/session.cpp", "shim/torrent.cpp"]);
    build.std("c++20").flag("-Wall").flag("-Wextra");
    // Our own builds must not use what libtorrent is about to remove. A release may meet a newer libtorrent.
    if std::env::var("PROFILE").is_ok_and(|profile| profile == "debug") {
        build.flag("-Werror=deprecated-declarations");
    }
    // Naming the default directory again would break the compiler's own search order.
    let paths = library.include_paths.iter().filter(|path| *path != Path::new("/usr/include"));
    for path in paths {
        build.flag("-isystem").flag(path);
    }
    // These select libtorrent's ABI, so they must match the library's own build.
    for (name, value) in &library.defines {
        build.define(name, value.as_deref());
    }
    // For the fuzzer. The final link needs the same flag, see containers/fuzz.
    println!("cargo::rerun-if-env-changed=MR_SANITIZE");
    if let Ok(sanitizers) = std::env::var("MR_SANITIZE") {
        build.flag(format!("-fsanitize={sanitizers}")).flag("-fno-sanitize-recover=all");
    }
    build.compile("mr-lt-shim");
}
