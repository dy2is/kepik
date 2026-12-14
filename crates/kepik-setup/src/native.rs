//! Windows Shell integration runs on the installer worker thread.
use std::{
    io,
    path::{Path, PathBuf},
};

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        ffi::OsString,
        os::windows::ffi::{OsStrExt, OsStringExt},
    };
    use windows::{
        core::{Interface, GUID, PCWSTR},
        Win32::{
            System::Com::*,
            UI::{Shell::*, WindowsAndMessaging::*},
        },
    };

    pub fn motion() -> bool {
        let mut enabled = 1i32;
        // SAFETY: SPI_GETCLIENTAREAANIMATION writes a single BOOL.
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&mut enabled as *mut i32).cast()),
                Default::default(),
            );
        }
        enabled != 0
    }

    fn folder(id: &GUID) -> io::Result<PathBuf> {
        // SAFETY: Windows allocates the returned UTF-16 string with CoTaskMemAlloc.
        unsafe {
            let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(io::Error::other)?;
            let copy = OsString::from_wide(path.as_wide());
            CoTaskMemFree(Some(path.0.cast()));
            Ok(copy.into())
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: The guard is created only after successful initialization on this worker.
            unsafe { CoUninitialize() }
        }
    }

    fn create_link(destination: &Path, link: &Path) -> io::Result<()> {
        let file = wide(link);
        let target = wide(destination);
        // SAFETY: All Shell objects live on the current COM thread. Buffers remain
        // live through the synchronous calls. Never resolve or execute a link.
        unsafe {
            let shortcut: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(io::Error::other)?;
            let persist: IPersistFile = shortcut.cast().map_err(io::Error::other)?;
            let exists = match link.symlink_metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    shortcut
                        .SetPath(PCWSTR(target.as_ptr()))
                        .map_err(io::Error::other)?;
                    return persist
                        .Save(PCWSTR(file.as_ptr()), true)
                        .map_err(io::Error::other);
                }
                Err(error) => return Err(error),
            };
            {
                if !exists.is_file() {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                persist
                    .Load(PCWSTR(file.as_ptr()), STGM_READ)
                    .map_err(io::Error::other)?;
                let mut buf = vec![0u16; 32768];
                shortcut
                    .GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
                    .map_err(io::Error::other)?;
                let end = buf.iter().position(|&n| n == 0).unwrap_or(buf.len());
                let stored = PathBuf::from(OsString::from_wide(&buf[..end]));
                if stored == destination {
                    return Ok(());
                }
                // Shell may expand an 8.3 component (e.g. RUNNER~1). Only
                // expand our known local target. Never follow a stored path.
                let count = windows::Win32::Storage::FileSystem::GetLongPathNameW(
                    PCWSTR(target.as_ptr()),
                    Some(&mut buf),
                ) as usize;
                if count > 0
                    && count < buf.len()
                    && stored == PathBuf::from(OsString::from_wide(&buf[..count]))
                {
                    return Ok(());
                }
                Err(io::ErrorKind::AlreadyExists.into())
            }
        }
    }

    #[test]
    fn shortcut_creation_is_repeatable_and_keeps_other_links() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("Képik test.txt");
        std::fs::write(&target, b"fixture").unwrap();
        let link = temp.path().join("Kepik.lnk");
        // SAFETY: this test runs in its own thread and balances initialization.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let _apartment = Apartment;
        create_link(&target, &link).unwrap();
        create_link(&target, &link).unwrap();
        // Exercise an alias on volumes where short names are enabled.
        let mut alias = vec![0u16; 32768];
        let input = wide(&target);
        // SAFETY: input and output buffers remain live for this call.
        let n = unsafe {
            windows::Win32::Storage::FileSystem::GetShortPathNameW(
                PCWSTR(input.as_ptr()),
                Some(&mut alias),
            )
        } as usize;
        if n > 0 && n < alias.len() {
            create_link(&PathBuf::from(OsString::from_wide(&alias[..n])), &link).unwrap();
        }
        let previous = std::fs::read(&link).unwrap();
        assert_eq!(
            create_link(&temp.path().join("other.txt"), &link)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&link).unwrap(), previous);
    }

    pub fn shortcuts(exe: &Path, desktop: bool) -> io::Result<()> {
        // SAFETY: Each application task runs on its own newly spawned thread.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED)
                .ok()
                .map_err(io::Error::other)?;
        }
        let _apartment = Apartment;
        create_link(exe, &folder(&FOLDERID_Programs)?.join("Kepik.lnk"))?;
        if desktop {
            create_link(exe, &folder(&FOLDERID_Desktop)?.join("Kepik.lnk"))?;
        }
        Ok(())
    }
}
#[cfg(windows)]
pub use platform::*;

#[cfg(not(windows))]
pub fn motion() -> bool {
    true
}
#[cfg(not(windows))]
pub fn shortcuts(_: &Path, _: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn location() -> io::Result<(PathBuf, PathBuf)> {
    let profile = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or(io::ErrorKind::NotFound)?;
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| profile.join("AppData/Local"));
    Ok((profile, local))
}
