//! Same user-bound DPAPI bytes as ProtectedData.CurrentUser. No helper
//! process, child environment, shell or interactive prompt on Windows.
use super::{io, unavailable};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};
use zeroize::Zeroize;

pub(super) fn transform(entropy: &[u8], data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    fn input(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
        Ok(CRYPT_INTEGER_BLOB {
            cbData: bytes.len().try_into().map_err(|_| unavailable())?,
            // Both DPAPI calls take these blobs as read-only inputs.
            pbData: bytes.as_ptr().cast_mut(),
        })
    }

    let data = input(data)?;
    let entropy = input(entropy)?;
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the two slices outlive this synchronous call, lengths are
    // checked, optional inputs are null and output is exclusively writable.
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &data,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &data,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 || output.pbData.is_null() {
        return Err(unavailable());
    }
    // SAFETY: successful DPAPI calls transfer one LocalAlloc buffer. Copy
    // its reported bytes, clear the buffer before release and free it once.
    unsafe {
        let len = output.cbData as usize;
        let result = if len == 0 || len > isize::MAX as usize {
            Err(unavailable())
        } else {
            let bytes = std::slice::from_raw_parts_mut(output.pbData, len);
            let result = bytes.to_vec();
            bytes.zeroize();
            Ok(result)
        };
        LocalFree(output.pbData.cast());
        result
    }
}
