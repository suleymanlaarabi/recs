//! Compiles the C++ bridge to LLVM.
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=llvm.cpp");
    println!("cargo:rerun-if-changed=twins.h");
    println!("cargo:rerun-if-env-changed=LLVM_SYS_231_PREFIX");
    let config = env::var_os("LLVM_SYS_231_PREFIX")
        .map(|root| PathBuf::from(root).join("bin/llvm-config"))
        .unwrap_or_else(|| PathBuf::from("llvm-config"));
    let flags = Command::new(config)
        .arg("--cxxflags")
        .output()
        .expect("LLVM development headers");
    assert!(flags.status.success());
    let bridge = out.join("llvm.o");
    assert!(
        Command::new("clang++")
            .args(String::from_utf8_lossy(&flags.stdout).split_whitespace())
            // The bridge reports LLVM errors through exceptions of its own.
            .args(["-fexceptions", "-fPIC", "-O2", "-c", "llvm.cpp", "-o"])
            .arg(&bridge)
            .status()
            .unwrap()
            .success()
    );
    let library = out.join("librecs_llvm.a");
    let _ = fs::remove_file(&library);
    assert!(
        Command::new("llvm-ar")
            .arg("rcsD")
            .arg(&library)
            .arg(&bridge)
            .status()
            .expect("cannot start llvm-ar")
            .success()
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=recs_llvm");
    println!("cargo:rustc-link-lib=stdc++");
}
