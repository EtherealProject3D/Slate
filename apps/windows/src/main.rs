#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
fn main() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
    let message: Vec<u16> = format!(
        "{}\n\nValt • Stage 1\nCloud storage is not connected.\nSync will be added later.",
        valt_core::Vault.status()
    )
    .encode_utf16()
    .chain(Some(0))
    .collect();
    let title: Vec<u16> = "Valt".encode_utf16().chain(Some(0)).collect();
    // Both UTF-16 buffers remain alive and terminated for this synchronous call.
    unsafe {
        MessageBoxW(
            core::ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn main() {
    println!("{}", valt_core::Vault.status());
}
