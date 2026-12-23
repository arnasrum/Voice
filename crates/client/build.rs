use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=Info.plist");
    let macos = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    if macos {
        let manifest =
            env::var("CARGO_MANIFEST_DIR").expect("Cargo provides the manifest directory");
        println!(
            "cargo:rustc-link-arg-bin=voice-client=-Wl,-sectcreate,__TEXT,__info_plist,{manifest}/Info.plist"
        );
    }
    for key in [
        "PKG_CONFIG",
        "PKG_CONFIG_PATH",
        "PKG_CONFIG_LIBDIR",
        "PKG_CONFIG_SYSROOT_DIR",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    // The bindings link dynamically; private dependencies in mpv.pc are not needed.
    let output = Command::new(env::var_os("PKG_CONFIG").unwrap_or_else(|| "pkg-config".into()))
        .args(["--variable=libdir", "mpv >= 2.0"])
        .output()
        .expect("pkg-config is required; see docs/local-development.md");
    assert!(
        output.status.success() && !output.stdout.is_empty(),
        "libmpv 2.x development files are required; see docs/local-development.md"
    );
    let dir = String::from_utf8(output.stdout).expect("invalid libmpv library directory");
    let dir = dir.trim();
    let suffix = if macos { "dylib" } else { "so" };
    println!("cargo:rerun-if-changed={dir}/libmpv.{suffix}");
    println!("cargo:rustc-link-search=native={dir}");
}
