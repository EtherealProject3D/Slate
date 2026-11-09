//! Platform ABI. Android holds one Rust-owned session behind a mutex.

#[cfg(target_os = "android")]
mod android;

#[unsafe(no_mangle)]
pub extern "C" fn valt_abi_version() -> u32 {
    slate_core::ABI_VERSION
}

#[cfg(test)]
mod tests {
    #[test]
    fn bridge_matches_core() {
        assert_eq!(super::valt_abi_version(), slate_core::ABI_VERSION);
    }
}
