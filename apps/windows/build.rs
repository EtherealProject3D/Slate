use std::{env, path::PathBuf, process::Command};
fn main() {
    println!("cargo:rerun-if-changed=../../assets/slate.ico");
    println!("cargo:rerun-if-changed=Slate.rc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let kit = PathBuf::from(env::var_os("ProgramFiles(x86)").expect("Windows Kits location"))
        .join("Windows Kits/10/bin");
    let mut versions: Vec<_> = std::fs::read_dir(kit)
        .expect("Windows SDK")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    versions.sort();
    let rc = versions
        .into_iter()
        .rev()
        .map(|p| p.join("x64/rc.exe"))
        .find(|p| p.is_file())
        .expect("Windows resource compiler");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("Slate.res");
    assert!(
        Command::new(rc)
            .arg("/nologo")
            .arg(format!("/fo{}", output.display()))
            .arg("Slate.rc")
            .status()
            .expect("compile app icon")
            .success()
    );
    println!("cargo:rustc-link-arg={}", output.display());
}
