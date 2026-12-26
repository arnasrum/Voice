use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=Info.plist");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let macos = target_os == "macos";
    let linux = target_os == "linux";
    let windows = target_os == "windows";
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
    if windows {
        println!("cargo:rerun-if-changed=voice.rc");
        println!("cargo:rerun-if-changed=assets/app-icon.ico");
        embed_resource::compile("voice.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("compile Windows icon resource");
        println!("cargo:rerun-if-env-changed=MPV_LIB_DIR");
        if let Ok(dir) = env::var("MPV_LIB_DIR")
            && !dir.is_empty()
        {
            println!("cargo:rustc-link-search=native={dir}");
        }
        println!("cargo:rerun-if-env-changed=VPX_INCLUDE_DIR");
        println!("cargo:rerun-if-env-changed=VPX_LIB_DIR");
        let include = env::var("VPX_INCLUDE_DIR")
            .ok()
            .filter(|dir| !dir.is_empty())
            .expect(
                "Set VPX_INCLUDE_DIR to the libvpx include directory for Windows screen sharing (see docs/local-development.md)",
            );
        let libdir = env::var("VPX_LIB_DIR")
            .ok()
            .filter(|dir| !dir.is_empty())
            .expect(
                "Set VPX_LIB_DIR to the libvpx library directory for Windows screen sharing (see docs/local-development.md)",
            );
        println!("cargo:rerun-if-changed=src/voice/screen/encode/vpx_wrapper.c");
        cc::Build::new()
            .file("src/voice/screen/encode/vpx_wrapper.c")
            .include(include)
            .compile("voice_vpx");
        println!("cargo:rustc-link-search=native={libdir}");
        println!("cargo:rustc-link-lib=vpx");
        return;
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

    if macos || linux {
        let pkg_config = env::var_os("PKG_CONFIG").unwrap_or_else(|| "pkg-config".into());
        let query = |variable: &str| -> String {
            let output = Command::new(&pkg_config)
                .args(["--variable", variable, "vpx"])
                .output()
                .expect("pkg-config is required; see docs/local-development.md");
            assert!(
                output.status.success() && !output.stdout.is_empty(),
                "libvpx development files are required for screen sharing; install with `brew install libvpx` on macOS or `libvpx-dev` on Linux (see docs/local-development.md)"
            );
            String::from_utf8(output.stdout)
                .expect("invalid libvpx path")
                .trim()
                .to_owned()
        };
        let include = query("includedir");
        let libdir = query("libdir");
        println!("cargo:rerun-if-changed=src/voice/screen/encode/vpx_wrapper.c");
        cc::Build::new()
            .file("src/voice/screen/encode/vpx_wrapper.c")
            .include(&include)
            .compile("voice_vpx");
        println!("cargo:rustc-link-search=native={libdir}");
        if linux {
            // Ubuntu 24.04 ships libvpx.so.9 while 26.04 ships libvpx.so.12;
            // link static libvpx so one release works on both.
            println!("cargo:rustc-link-lib=static=vpx");
            // ALSA writes device-probing diagnostics directly to stderr; cpal
            // still reports real open/configuration failures as errors.
            println!("cargo:rerun-if-changed=src/alsa_quiet.c");
            cc::Build::new()
                .file("src/alsa_quiet.c")
                .compile("voice_alsa_quiet");
        } else {
            println!("cargo:rustc-link-lib=vpx");
        }
    }
}
