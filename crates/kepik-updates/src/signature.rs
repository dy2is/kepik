//! Verify the Windows Authenticode signature and pin the publisher's DER certificate.
//! The leaf is read from the same WinTrust state that approved the file.
use sha2::{Digest, Sha256};
use std::fs::OpenOptions;
use std::io::{self, Error, ErrorKind};
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Security::WinTrust::*;

pub fn verify(path: &Path, pin: &str) -> io::Result<()> {
    if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::new(ErrorKind::InvalidInput, "Invalid publisher pin"));
    }
    let digest = trusted_leaf(path)?;
    if !digest.eq_ignore_ascii_case(pin) {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "Authenticode signature mismatch: unexpected signing certificate",
        ));
    }
    Ok(())
}

fn trusted_leaf(path: &Path) -> io::Result<String> {
    let path = std::path::absolute(path)?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // Hold the exact file open without write or delete sharing during verification.
    let file = OpenOptions::new().read(true).share_mode(1).open(&path)?;
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        hFile: HANDLE(file.as_raw_handle()),
        ..Default::default()
    };
    let mut primary = WINTRUST_SIGNATURE_SETTINGS {
        cbStruct: size_of::<WINTRUST_SIGNATURE_SETTINGS>() as u32,
        dwFlags: WSS_VERIFY_SPECIFIC,
        dwIndex: 0,
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL
            | WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
            | WTD_DISABLE_MD2_MD4,
        pSignatureSettings: &mut primary,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: All inputs and the file handle stay alive through the paired CLOSE
    // call. WinVerifyTrust returns a LONG, with zero the only success code.
    let status = unsafe { WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast()) };
    let digest =
        if status == 0 && primary.dwVerifiedSigIndex == 0 && !data.hWVTStateData.is_invalid() {
            // SAFETY: The provider owns the signer and certificate until CLOSE.
            unsafe { leaf_digest(data.hWVTStateData) }
        } else {
            None
        };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: Release the provider state on both successful and failed verification.
    unsafe { WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast()) };
    digest.ok_or_else(|| {
        Error::new(
            ErrorKind::PermissionDenied,
            format!("Authenticode publisher could not be verified (0x{status:08X})"),
        )
    })
}

/// Requires live provider state from a successful primary-signature verification.
unsafe fn leaf_digest(state: HANDLE) -> Option<String> {
    // SAFETY: The provider owns these arrays and the encoded certificate for
    // the lifetime of state. Index zero selects the signer, never a timestamp.
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        if provider.as_ref()?.csSigners != 1 {
            return None;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        if signer.as_ref()?.dwError != 0 || (*signer).csCertChain == 0 {
            return None;
        }
        let leaf = WTHelperGetProvCertFromChain(signer, 0).as_ref()?;
        let cert = leaf.pCert.as_ref()?;
        if leaf.dwError != 0 || cert.pbCertEncoded.is_null() || cert.cbCertEncoded == 0 {
            return None;
        }
        let len = isize::try_from(cert.cbCertEncoded).ok()?;
        let der = std::slice::from_raw_parts(cert.pbCertEncoded, len as usize);
        Some(format!("{:x}", Sha256::digest(der)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unsigned_executables_and_missing_pins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unsigned.exe");
        std::fs::write(&path, b"MZ unsigned fixture").unwrap();
        for malformed in ["", "0123", &"G".repeat(64)] {
            assert_eq!(
                verify(&path, malformed).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
        }
        assert_eq!(
            verify(&path, &"0".repeat(64)).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert!(trusted_leaf(&path).is_err());
    }
}
