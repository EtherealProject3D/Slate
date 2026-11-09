#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#[cfg(windows)]
mod dpapi;
#[cfg(windows)]
mod native;
fn main() {
    #[cfg(windows)]
    native::run();
    #[cfg(not(windows))]
    println!("Slate desktop UI requires Windows.");
}
