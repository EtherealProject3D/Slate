//! Minimal platform ABI; no media, secrets, or pointer ownership crosses it yet.

#[unsafe(no_mangle)]
pub extern "C" fn valt_abi_version() -> u32 {
    valt_core::ABI_VERSION
}

// JNI primitive-only signature: JNIEnv* and jclass are opaque and never dereferenced.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_etherealproject3d_valt_CoreBridge_abiVersion(
    _env: *mut core::ffi::c_void,
    _class: *mut core::ffi::c_void,
) -> i32 {
    valt_abi_version() as i32
}

#[cfg(test)]
mod tests {
    #[test]
    fn bridge_matches_core() {
        assert_eq!(super::valt_abi_version(), valt_core::ABI_VERSION);
    }
}
