use slate_core::{Result, VaultError};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};
use zeroize::Zeroizing;

pub fn protect(input: &[u8]) -> Result<Vec<u8>> {
    transform(input, true).map(|v| v.to_vec())
}
pub fn unprotect(input: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    transform(input, false)
}
fn transform(input: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>> {
    if input.is_empty() || input.len() > 4096 {
        return Err(VaultError::InvalidFormat);
    }
    let source = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // DPAPI owns output; flags bind to current user, not all users on this machine.
    let success = unsafe {
        if protect {
            CryptProtectData(
                &source,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &source,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if success == 0 {
        return Err(VaultError::Authentication);
    }
    // A successful DPAPI call returns a valid LocalAlloc buffer of cbData bytes.
    let result = unsafe {
        Zeroizing::new(std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec())
    };
    unsafe {
        if !protect {
            std::ptr::write_bytes(output.pbData, 0, output.cbData as usize);
        }
        LocalFree(output.pbData.cast());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    #[test]
    fn device_secret_round_trip_and_tamper() {
        let secret = [0x53; 32];
        let blob = super::protect(&secret).unwrap();
        assert_ne!(blob, secret);
        assert_eq!(&**super::unprotect(&blob).as_ref().unwrap(), &secret);
        let mut damaged = blob;
        let last = damaged.len() - 1;
        damaged[last] ^= 1;
        assert!(super::unprotect(&damaged).is_err());
    }
}
