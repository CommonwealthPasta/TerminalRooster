//! Stops a dictation build early, saying what to do, when this computer can't build
//! whisper.cpp yet. Left alone, the build fails inside `whisper-rs-sys`'s build script,
//! with an error that doesn't mention `cargo xtask setup`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(feature = "dictation")]
    dictation::check();
}

/// Looks for each tool the way the build will: CMake as the `cmake` crate does, libclang
/// with clang-sys as bindgen does, the ALSA headers with pkg-config as `alsa-sys` does.
/// It only stops a build that would fail anyway.
#[cfg(feature = "dictation")]
mod dictation {
    use std::env;

    pub fn check() {
        let target = env::var("TARGET").unwrap_or_default();
        let mut missing = Vec::new();
        if !has_cmake(&target) {
            missing.push("CMake");
        }
        if clang_sys::load().is_err() {
            missing.push("libclang");
        }
        if env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "linux") {
            if env::var_os("CXX").is_none() && !["c++", "g++", "clang++"].iter().any(|c| on_path(c)) {
                missing.push("a C++ compiler");
            }
            let alsa = pkg_config::Config::new().cargo_metadata(false).env_metadata(false).probe("alsa");
            if alsa.is_err() {
                missing.push("the ALSA headers");
            }
        }
        if !missing.is_empty() {
            eprintln!(
                "\nBuilding dictation (whisper.cpp) needs {}, which this build can't find.\n\
                 Run `cargo xtask setup` once: it finds or installs them.\n",
                missing.join(", ")
            );
            std::process::exit(1);
        }
    }

    /// A `CMAKE` variable, `cmake` on PATH, or (on Windows) the CMake that comes with
    /// Visual Studio.
    fn has_cmake(target: &str) -> bool {
        let host = env::var("HOST").unwrap_or_default();
        let kind = if host == target { "HOST" } else { "TARGET" };
        let variables = [
            format!("CMAKE_{target}"),
            format!("CMAKE_{}", target.replace('-', "_")),
            format!("{kind}_CMAKE"),
            "CMAKE".into(),
        ];
        if variables.iter().any(|v| env::var_os(v).is_some()) {
            return true;
        }
        if on_path(if cfg!(windows) { "cmake.exe" } else { "cmake" }) {
            return true;
        }
        cfg!(windows)
            && cc::windows_registry::find_tool(target, "devenv").is_some_and(|devenv| {
                devenv.path().join(r"..\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe").canonicalize().is_ok()
            })
    }

    fn on_path(program: &str) -> bool {
        env::var_os("PATH").is_some_and(|path| env::split_paths(&path).any(|dir| dir.join(program).is_file()))
    }
}
