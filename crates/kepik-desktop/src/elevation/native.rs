//! Ask Windows to open a separate Desktop process. No project, chat,
//! command, or caller-supplied argument crosses the elevation boundary.
use std::io;
use std::path::{Component, Path, Prefix};
use windows::core::{w, Error, Owned, HSTRING, PCWSTR};
use windows::Win32::{
    Foundation::{HANDLE, WIN32_ERROR},
    Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY},
    System::{
        Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
    UI::{
        Shell::{
            ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_UNICODE,
            SHELLEXECUTEINFOW,
        },
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

fn os_error(error: Error) -> io::Error {
    // Preserve the Win32 code (especially ERROR_CANCELLED) rather than the
    // HRESULT that windows-rs would otherwise pass to from_raw_os_error.
    match WIN32_ERROR::from_error(&error) {
        Some(code) => io::Error::from_raw_os_error(code.0 as i32),
        None => io::Error::other(error),
    }
}

pub(super) fn elevated() -> io::Result<bool> {
    let mut handle = HANDLE::default();
    // SAFETY: Query only this process's token. Success transfers ownership.
    let token = unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle).map_err(os_error)?;
        Owned::new(handle)
    };
    let mut info = TOKEN_ELEVATION::default();
    let size = size_of::<TOKEN_ELEVATION>() as u32;
    let mut written = 0;
    // SAFETY: The buffer is the fixed-size structure for TokenElevation,
    // and both output pointers remain valid for the duration of the call.
    unsafe {
        GetTokenInformation(
            *token,
            TokenElevation,
            Some(std::ptr::from_mut(&mut info).cast()),
            size,
            &mut written,
        )
        .map_err(os_error)?;
    }
    token_status(info, written)
}

fn token_status(info: TOKEN_ELEVATION, written: u32) -> io::Result<bool> {
    if written != size_of::<TOKEN_ELEVATION>() as u32 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(info.TokenIsElevated != 0)
}

struct DesktopImage {
    file: HSTRING,
    directory: HSTRING,
}

impl DesktopImage {
    fn new(path: &Path) -> io::Result<Self> {
        if !path.is_absolute()
            || !matches!(path.components().next(), Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || !path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("kepik-desktop.exe"))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Self {
            file: path.into(),
            directory: parent.into(),
        })
    }

    fn request(&self) -> SHELLEXECUTEINFOW {
        SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            // This worker has no message pump. Wait for launch and report
            // errors in Desktop. Windows still owns the UAC consent UI.
            fMask: SEE_MASK_NOASYNC | SEE_MASK_UNICODE | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(self.file.as_ptr()),
            lpParameters: w!("--kepik-admin-window"),
            lpDirectory: PCWSTR(self.directory.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        }
    }
}

pub(super) fn launch() -> io::Result<()> {
    if elevated()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let image = DesktopImage::new(&std::env::current_exe()?)?;
    let mut request = image.request();
    // SAFETY: Use an STA on the calling worker. Both S_OK and S_FALSE
    // require a matching CoUninitialize on this same thread.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(os_error)?;
        // The image and fixed UTF-16 literals live through the synchronous
        // call. We never request a handle to the elevated process.
        let result = ShellExecuteExW(&mut request).map_err(os_error);
        CoUninitialize();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_CANCELLED};

    #[test]
    fn uac_requires_a_complete_token_query_and_an_elevated_flag() {
        elevated().expect("query the real process token without launching anything");
        let size = size_of::<TOKEN_ELEVATION>() as u32;
        let mut info = TOKEN_ELEVATION::default();
        assert!(!token_status(info, size).unwrap());
        info.TokenIsElevated = 1;
        assert!(token_status(info, size).unwrap());
        assert!(token_status(info, size - 1).is_err());
    }

    #[test]
    fn uac_request_only_opens_desktop_with_its_fixed_marker() {
        let file = r"C:\Applications été\Kepik\kepik-desktop.exe";
        let image = DesktopImage::new(Path::new(file)).unwrap();
        let SHELLEXECUTEINFOW {
            lpVerb: verb,
            lpFile: exe,
            lpDirectory: directory,
            lpParameters: args,
            fMask: flags,
            ..
        } = image.request();
        // SAFETY: All strings belong to the still-live image or static literals.
        unsafe {
            assert_eq!(verb.to_string().unwrap(), "runas");
            assert_eq!(exe.to_string().unwrap(), file);
            assert_eq!(directory.to_string().unwrap(), r"C:\Applications été\Kepik");
            assert_eq!(args.to_string().unwrap(), "--kepik-admin-window");
        }
        assert_eq!(
            flags,
            SEE_MASK_NOASYNC | SEE_MASK_UNICODE | SEE_MASK_FLAG_NO_UI
        );
        for invalid in [
            "kepik-desktop.exe",
            r"C:relative\kepik-desktop.exe",
            r"C:\App\kepik-daemon.exe",
            r"\\server\share\kepik-desktop.exe",
            r"\\?\UNC\server\share\kepik-desktop.exe",
        ] {
            assert!(DesktopImage::new(Path::new(invalid)).is_err());
        }
    }

    #[test]
    fn uac_cancellation_is_distinct_from_access_denied() {
        for code in [ERROR_CANCELLED, ERROR_ACCESS_DENIED] {
            let error = os_error(Error::from(code.to_hresult()));
            assert_eq!(error.raw_os_error(), Some(code.0 as i32));
        }
    }
}
