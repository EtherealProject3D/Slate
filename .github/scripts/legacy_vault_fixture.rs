//! Compiled as an example in the original Stage 2 workspace by CI.
use std::{env, fs, path::PathBuf};
use valt_core::LocalVault;

fn main() {
    let mut args = env::args_os().skip(1);
    let device: [u8; 32] = fs::read(args.next().unwrap()).unwrap().try_into().unwrap();
    let output = PathBuf::from(args.next().unwrap());
    let mut vault = LocalVault::new(&output);
    let recovery = vault
        .create(b"synthetic upgrade passphrase", &device)
        .unwrap();
    vault
        .import("upgrade.png", b"synthetic upgrade photo")
        .unwrap();
    fs::write(output.join("recovery.key"), recovery.as_bytes()).unwrap();
}
