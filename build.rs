//! Builds SkeeptoEngine (git submodule `engine/`) and the C ABI shim.
//!
//! 1. Applies `patches/*.patch` to the engine (idempotent).
//! 2. Runs the engine's own CMake superbuild for the core libraries plus its
//!    pugixml / libzip third-party builds.
//! 3. Compiles `shim/sk33p_engine.cpp` and the SkExcel sources (xlsx import and
//!    export, minus its CLI main) with the `cc` crate and links it all statically.
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run(cmd: &mut Command) {
    let status = cmd.status().unwrap_or_else(|e| panic!("failed to run {cmd:?}: {e}"));
    assert!(status.success(), "command failed: {cmd:?}");
}

/// Cargo's NUM_JOBS is the CPU count, but an engine translation unit can take
/// 1-2 GB in cc1plus, so 32 at once gets OOM-killed ("Terminated signal
/// terminated program cc1plus", the SIGTERM coming from earlyoom). Each job is
/// only ~350 MB, but on a shared box other services spike, so stay well clear:
/// one job per 4 GB of MemAvailable, at most 4.
fn default_jobs() -> usize {
    let cpus: usize = env::var("NUM_JOBS").ok().and_then(|v| v.parse().ok()).unwrap_or(4);
    let avail_kb: Option<usize> = std::fs::read_to_string("/proc/meminfo").ok().and_then(|m| {
        m.lines()
            .find(|l| l.starts_with("MemAvailable:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
    });
    let jobs = match avail_kb {
        Some(kb) => cpus.min(4).min(kb / (4 * 1024 * 1024)).max(1),
        None => cpus.min(4),
    };
    println!("cargo:warning=sk33p: building engine with {jobs} jobs (set SK33P_JOBS to override)");
    jobs
}

fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let engine = root.join("engine");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=shim");
    println!("cargo:rerun-if-changed=patches");
    println!("cargo:rerun-if-env-changed=SK33P_JOBS");
    println!("cargo:rerun-if-env-changed=SK33P_SKIP_NATIVE");
    // `SK33P_SKIP_NATIVE=1 cargo check` type-checks the Rust without the C++ build.
    if env::var("SK33P_SKIP_NATIVE").is_ok() {
        return;
    }

    if !engine.join("CMakeLists.txt").exists() {
        panic!("engine/ is empty: run `git submodule update --init`");
    }

    // 1. patches
    let mut patches: Vec<_> = std::fs::read_dir(root.join("patches"))
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default();
    patches.sort();
    for p in patches.iter().filter(|p| p.extension().is_some_and(|e| e == "patch")) {
        let applied = Command::new("git")
            .args(["apply", "--reverse", "--check"])
            .arg(p)
            .current_dir(&engine)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !applied {
            run(Command::new("git").arg("apply").arg(p).current_dir(&engine));
        }
    }

    // 2. engine superbuild. GCC 15 no longer pulls <algorithm> in transitively,
    // and the engine uses the 4-argument std::lower_bound without including it.
    let jobs = env::var("SK33P_JOBS").unwrap_or_else(|_| default_jobs().to_string());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let force = if msvc { "/FIalgorithm" } else { "-include algorithm" };
    let build_dir = out.join("engine-build");
    run(Command::new("cmake")
        .arg("-S").arg(&engine)
        .arg("-B").arg(&build_dir)
        .args(["-DSK_BUILD_TESTS=OFF", "-DCMAKE_BUILD_TYPE=Release", "-DSK_PLATFORM=unix"])
        .env("CXXFLAGS", force));
    for target in ["SkSpreadSheet", "pugixml", "libzip_tp"] {
        let has = Command::new("cmake")
            .arg("--build").arg(&build_dir).args(["--target", "help"])
            .output().map(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("... {target}")))
            .unwrap_or(false);
        if has || target == "SkSpreadSheet" {
            run(Command::new("cmake")
                .arg("--build").arg(&build_dir)
                .args(["--target", target, "--parallel", &jobs])
                .env("CXXFLAGS", force));
        }
    }

    // 3. shim + SkExcel
    let tp = engine.join("third-party");
    let libzip = tp.join("libzip/host-install");
    let mut cc = cc::Build::new();
    cc.cpp(true)
        .std("c++20")
        .warnings(false)
        .define("SK_RELEASE", None)
        .define("NDEBUG", None)
        .opt_level(2);
    if msvc {
        cc.flag("/FIalgorithm");
    } else {
        cc.flag("-include").flag("algorithm");
    }
    for inc in [
        engine.join("Libraries/SkRoot/include"),
        engine.join("Libraries/SkFormat/include"),
        engine.join("Libraries/SkSpreadSheet/include"),
        engine.join("SkExcel/include"),
        tp.join("rapidjson/include"),
        tp.join("rapidxml"),
        tp.join("pugixml/src"),
        libzip.join("include"),
        root.join("shim"),
    ] {
        cc.include(inc);
    }
    if Path::new("/opt/homebrew/include").exists() {
        cc.include("/opt/homebrew/include");
    }
    cc.file(root.join("shim/sk33p_engine.cpp"));
    for entry in std::fs::read_dir(engine.join("SkExcel/source")).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().is_some_and(|e| e == "cpp") && p.file_name().unwrap() != "main.cpp" {
            cc.file(p);
        }
    }
    cc.compile("sk33p_engine");

    let lib = engine.join("unix/lib");
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-search=native={}", libzip.join("lib").display());
    println!("cargo:rustc-link-search=native={}", libzip.join("lib64").display());
    println!("cargo:rustc-link-search=native={}", tp.join("pugixml/build").display());
    // The engine skips its own static libzip / pugixml when Homebrew or the
    // distro already has one, so fall back to those directories.
    for dir in [
        "/opt/homebrew/opt/libzip/lib",
        "/usr/local/opt/libzip/lib",
        "/opt/homebrew/lib",
        "/usr/local/lib",
    ] {
        if Path::new(dir).exists() {
            println!("cargo:rustc-link-search=native={dir}");
        }
    }
    for l in ["SkSpreadSheet", "SkFormat", "SkRoot"] {
        println!("cargo:rustc-link-lib=static={l}");
    }
    // Static when the bundled archive exists, else whatever the system provides.
    let bundled_zip = libzip.join("lib/libzip.a").exists();
    println!("cargo:rustc-link-lib={}zip", if bundled_zip { "static=" } else { "" });
    let bundled_pugi = tp.join("pugixml/build/libpugixml.a").exists();
    println!("cargo:rustc-link-lib={}pugixml", if bundled_pugi { "static=" } else { "" });
    println!("cargo:rustc-link-lib=dylib=z");
    let target = env::var("TARGET").unwrap();
    if target.contains("apple") {
        println!("cargo:rustc-link-lib=dylib=c++");
    } else {
        println!("cargo:rustc-link-lib=dylib=stdc++");
    }
}
