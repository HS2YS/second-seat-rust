use windows::core::PCWSTR;
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN,
    CRYPT_INTEGER_BLOB,
};

use crate::handle::LocalAllocGuard;
use crate::{IntoWinResult, WinError};

/// Encrypts `plaintext` with machine-scoped DPAPI (`CRYPTPROTECT_LOCAL_MACHINE`).
pub fn protect_machine(plaintext: &[u8]) -> Result<Vec<u8>, WinError> {
    let mut dummy = 0u8;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(plaintext.len())
            .map_err(|_| WinError::msg("DPAPI plaintext exceeds u32 length"))?,
        pbData: if plaintext.is_empty() {
            &raw mut dummy
        } else {
            plaintext.as_ptr().cast_mut()
        },
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let flags = CRYPTPROTECT_LOCAL_MACHINE | CRYPTPROTECT_UI_FORBIDDEN;

    // SAFETY: `in_blob` points to `plaintext` for the duration of the call; `out_blob` receives
    // LocalAlloc-owned output freed via `LocalAllocGuard`.
    unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR::null(),
            None,
            None,
            None,
            flags,
            &mut out_blob,
        )
        .into_win_result()
        .map_err(|e| WinError::api("CryptProtectData", e))?;
    }

    // SAFETY: `out_blob.pbData` was allocated via `LocalAlloc` by `CryptProtectData`.
    let _guard = unsafe { LocalAllocGuard::from_raw(out_blob.pbData.cast()) };
    if out_blob.cbData == 0 || out_blob.pbData.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: `out_blob.pbData` is valid for `out_blob.cbData` bytes until `_guard` drops.
    let bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    Ok(bytes.to_vec())
}

/// Decrypts `ciphertext` encrypted with machine-scoped DPAPI.
pub fn unprotect_machine(ciphertext: &[u8]) -> Result<Vec<u8>, WinError> {
    let mut dummy = 0u8;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(ciphertext.len())
            .map_err(|_| WinError::msg("DPAPI ciphertext exceeds u32 length"))?,
        pbData: if ciphertext.is_empty() {
            &raw mut dummy
        } else {
            ciphertext.as_ptr().cast_mut()
        },
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    // SAFETY: `in_blob` points to `ciphertext` for the duration of the call; `out_blob` receives
    // LocalAlloc-owned output freed via `LocalAllocGuard`.
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .into_win_result()
        .map_err(|e| WinError::api("CryptUnprotectData", e))?;
    }

    // SAFETY: `out_blob.pbData` was allocated via `LocalAlloc` by `CryptUnprotectData`.
    let _guard = unsafe { LocalAllocGuard::from_raw(out_blob.pbData.cast()) };
    if out_blob.cbData == 0 || out_blob.pbData.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: `out_blob.pbData` is valid for `out_blob.cbData` bytes until `_guard` drops.
    let bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    Ok(bytes.to_vec())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_and_invalid() {
        let secret = b"second-seat-secret-password-!@#";
        let encrypted = protect_machine(secret).expect("protect_machine");
        assert_ne!(encrypted, secret);
        let decrypted = unprotect_machine(&encrypted).expect("unprotect_machine");
        assert_eq!(decrypted, secret);

        let empty_enc = protect_machine(&[]).expect("protect empty");
        assert_eq!(unprotect_machine(&empty_enc).expect("unprotect empty"), b"");

        assert!(unprotect_machine(b"not-valid-dpapi-blob").is_err());
    }
}
