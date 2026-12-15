//! Compile `netr.rc` (application icon + version metadata) into the Windows
//! executable without adding a build dependency. Works with GNU windres and
//! the MSVC resource compiler found in the Windows SDK.

use std::path::{Path, PathBuf};
use std::process::Command;

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_rc() -> Option<PathBuf> {
    if let Some(rc) = std::env::var_os("RC") {
        let rc = PathBuf::from(rc);
        if rc.is_file() {
            return Some(rc);
        }
    }
    if let Some(rc) = find_in_path(&["rc.exe", "rc"]) {
        return Some(rc);
    }
    // Windows SDK: <ProgramFiles(x86)>\Windows Kits\10\bin\<version>\x64\rc.exe
    let pf86 = std::env::var_os("ProgramFiles(x86)")
        .or_else(|| std::env::var_os("ProgramFiles"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
    let kits = pf86.join("Windows Kits").join("10").join("bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(&kits)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    versions.reverse();
    for version in versions {
        for arch in ["x64", "x86", "arm64"] {
            let rc = version.join(arch).join("rc.exe");
            if rc.is_file() {
                return Some(rc);
            }
        }
    }
    None
}

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=netr.rc");
    println!("cargo:rerun-if-changed=../assets/netr.ico");

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let rc = Path::new("netr.rc");
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target = std::env::var("TARGET").unwrap_or_default();

    if target_env == "msvc" {
        let res = out_dir.join("netr.res");
        let compiler = find_rc().expect("rc.exe not found; install the Windows SDK");
        let status = Command::new(&compiler)
            .arg("/nologo")
            .arg("/fo")
            .arg(&res)
            .arg(rc)
            .status()
            .unwrap_or_else(|e| panic!("failed to run {}: {e}", compiler.display()));
        assert!(status.success(), "rc.exe failed to compile netr.rc");
        println!("cargo:rustc-link-arg={}", res.display());
    } else {
        let obj = out_dir.join("netr.res.o");
        let candidates = [
            format!("{target}-windres"),
            "x86_64-w64-mingw32-windres".to_string(),
            "windres".to_string(),
        ];
        let compiler = std::env::var_os("WINDRES")
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .or_else(|| find_in_path(&candidates.iter().map(String::as_str).collect::<Vec<_>>()))
            .expect("windres not found; install binutils-mingw-w64");
        let status = Command::new(&compiler)
            .args(["-O", "coff", "-i"])
            .arg(rc)
            .arg("-o")
            .arg(&obj)
            .status()
            .unwrap_or_else(|e| panic!("failed to run {}: {e}", compiler.display()));
        assert!(status.success(), "windres failed to compile netr.rc");
        println!("cargo:rustc-link-arg={}", obj.display());
    }
}
