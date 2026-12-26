//! Windows Shell, Registry, PATH, and DWM integration.
use std::{
    io,
    path::{Path, PathBuf},
};

#[cfg(any(windows, test))]
mod path_logic {
    use super::Path;

    fn strip_outer_quotes(s: &str) -> &str {
        s.strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap_or(s)
    }

    fn trim_trailing_sep(s: &str) -> &str {
        let mut out = s;
        while out.ends_with(['\\', '/']) {
            // Keep a Windows drive root such as `C:\` intact.
            if out.len() == 3 && out.as_bytes()[1] == b':' {
                break;
            }
            out = &out[..out.len() - 1];
        }
        out
    }

    fn strip_verbatim_drive(s: &str) -> &str {
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && bytes[2] == b'\\'
            {
                return rest;
            }
        }
        s
    }

    pub(crate) fn clean_path_dir(dir: &Path) -> Option<String> {
        let raw = dir.to_str()?.trim();
        if raw.is_empty() {
            return None;
        }
        let normalized = raw.replace('/', "\\");
        let stripped = strip_verbatim_drive(&normalized);
        let trimmed = trim_trailing_sep(stripped);
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    fn normalize_path_key(entry: &str) -> String {
        let inner = strip_outer_quotes(entry.trim()).trim();
        let slashes = inner.replace('/', "\\");
        let stripped = strip_verbatim_drive(&slashes);
        trim_trailing_sep(stripped).to_lowercase()
    }

    /// Returns `Some(updated)` if `dir` was not yet present in `current`, or `None`
    /// if `dir` is empty or already present (case- and trailing-slash-insensitively).
    pub(crate) fn add_to_path(current: &str, dir: &str) -> Option<String> {
        let target = normalize_path_key(dir);
        if target.is_empty() {
            return None;
        }
        let clean_dir = clean_path_dir(Path::new(strip_outer_quotes(dir.trim())))?;
        let mut entries = Vec::new();
        for seg in current.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            if normalize_path_key(seg) == target {
                return None;
            }
            entries.push(seg);
        }
        entries.push(&clean_dir);
        Some(entries.join(";"))
    }

    /// Returns `Some(updated)` with all entries matching `dir` removed (possibly `""`
    /// if `dir` was the sole entry), or `None` if `dir` was not present.
    pub(crate) fn remove_from_path(current: &str, dir: &str) -> Option<String> {
        let target = normalize_path_key(dir);
        if target.is_empty() {
            return None;
        }
        let mut removed = false;
        let mut kept = Vec::new();
        for seg in current.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            if normalize_path_key(seg) == target {
                removed = true;
            } else {
                kept.push(seg);
            }
        }
        removed.then(|| kept.join(";"))
    }

    pub(crate) fn image_matches_target_file(
        image_path: &Path,
        target_dir: &Path,
        file_name: &str,
    ) -> bool {
        let Some(image_raw) = image_path.to_str() else {
            return false;
        };
        let Some(target_raw) = target_dir.to_str() else {
            return false;
        };
        let file_clean = file_name.trim();
        if file_clean.is_empty() || file_clean.contains(['\\', '/']) {
            return false;
        }
        let image_trimmed = image_raw.trim();
        if image_trimmed.ends_with(['\\', '/']) {
            return false;
        }
        let target_key = normalize_path_key(target_raw);
        if target_key.is_empty() {
            return false;
        }
        let image_key = normalize_path_key(image_trimmed);
        let expected = if target_key.ends_with('\\') {
            format!("{target_key}{}", file_clean.to_lowercase())
        } else {
            format!("{target_key}\\{}", file_clean.to_lowercase())
        };
        image_key == expected
    }
}

#[cfg(windows)]
use path_logic::{add_to_path, clean_path_dir, image_matches_target_file, remove_from_path};
#[cfg(all(not(windows), test))]
use path_logic::{add_to_path, image_matches_target_file, remove_from_path};

pub fn uninstaller_path(local: &Path) -> PathBuf {
    local.join("Kepik/Setup/KepikSetup.exe")
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        ffi::{c_void, OsString},
        fs,
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            process::CommandExt,
        },
        process::Command,
    };
    use windows::{
        core::{Interface, GUID, PCWSTR},
        Win32::{
            System::Com::*,
            UI::{Shell::*, WindowsAndMessaging::*},
        },
    };

    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const KEY_SET_VALUE: u32 = 0x0002;
    const KEY_READ: u32 = 0x0002_0019;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const REG_DWORD: u32 = 4;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_FILE_NOT_FOUND: i32 = 2;

    const HWND_BROADCAST_RAW: isize = 0xffff;
    const WM_SETTINGCHANGE_RAW: u32 = 0x001A;
    const SMTO_ABORTIFHUNG_RAW: u32 = 0x0002;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const ENV_SUBKEY: &str = "Environment";
    const UNINSTALL_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Kepik";

    #[link(name = "user32")]
    extern "system" {
        fn SendMessageTimeoutW(
            hwnd: isize,
            msg: u32,
            w_param: usize,
            l_param: isize,
            fu_flags: u32,
            u_timeout: u32,
            lpdw_result: *mut usize,
        ) -> isize;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> i32;
        fn RegCreateKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            reserved: u32,
            lp_class: *const u16,
            dw_options: u32,
            sam_desired: u32,
            lp_security_attributes: *const c_void,
            phk_result: *mut isize,
            lpdw_disposition: *mut u32,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            lp_reserved: *const u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegDeleteValueW(hkey: isize, lp_value_name: *const u16) -> i32;
        fn RegDeleteKeyW(hkey: isize, lp_sub_key: *const u16) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    struct RegKey(isize);
    impl Drop for RegKey {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: `self.0` is an open registry key handle returned by advapi32.
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }

    fn wide_str(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    fn reg_error(code: i32) -> io::Error {
        io::Error::from_raw_os_error(code)
    }

    fn open_hkcu(subkey: &str, access: u32) -> io::Result<Option<RegKey>> {
        let subkey_w = wide_str(subkey);
        let mut handle = 0isize;
        // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `handle` is stack-allocated.
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, access, &mut handle) };
        match status {
            ERROR_SUCCESS => Ok(Some(RegKey(handle))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            code => Err(reg_error(code)),
        }
    }

    fn create_hkcu(subkey: &str, access: u32) -> io::Result<RegKey> {
        let subkey_w = wide_str(subkey);
        let mut handle = 0isize;
        // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `handle` is stack-allocated.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                std::ptr::null(),
                0,
                access,
                std::ptr::null(),
                &mut handle,
                std::ptr::null_mut(),
            )
        };
        if status == ERROR_SUCCESS {
            Ok(RegKey(handle))
        } else {
            Err(reg_error(status))
        }
    }

    fn query_string(key: &RegKey, name: &str) -> io::Result<Option<(u32, String)>> {
        let name_w = wide_str(name);
        let mut reg_type = 0u32;
        let mut byte_len = 0u32;
        // SAFETY: Querying size with null data buffer.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut reg_type,
                std::ptr::null_mut(),
                &mut byte_len,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status != ERROR_SUCCESS {
            return Err(reg_error(status));
        }
        if reg_type != REG_SZ && reg_type != REG_EXPAND_SZ {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unexpected registry value type",
            ));
        }
        let u16_len = (byte_len as usize).div_ceil(2).max(1);
        let mut buf = vec![0u16; u16_len];
        let mut actual_bytes = (buf.len() * 2) as u32;
        // SAFETY: `buf` is sized for `actual_bytes`.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name_w.as_ptr(),
                std::ptr::null(),
                &mut reg_type,
                buf.as_mut_ptr().cast::<u8>(),
                &mut actual_bytes,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(reg_error(status));
        }
        let units = (actual_bytes as usize / 2).min(buf.len());
        let slice = &buf[..units];
        let end = slice.iter().position(|&u| u == 0).unwrap_or(slice.len());
        Ok(Some((reg_type, String::from_utf16_lossy(&slice[..end]))))
    }

    fn set_string(key: &RegKey, name: &str, reg_type: u32, value: &str) -> io::Result<()> {
        let name_w = wide_str(name);
        let value_w = wide_str(value);
        let bytes = (value_w.len() * 2) as u32;
        // SAFETY: `name_w` and `value_w` are NUL-terminated UTF-16 slices.
        let status = unsafe {
            RegSetValueExW(
                key.0,
                name_w.as_ptr(),
                0,
                reg_type,
                value_w.as_ptr().cast::<u8>(),
                bytes,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(reg_error(status))
        }
    }

    fn set_dword(key: &RegKey, name: &str, value: u32) -> io::Result<()> {
        let name_w = wide_str(name);
        let bytes = value.to_le_bytes();
        // SAFETY: `name_w` is NUL-terminated and `bytes` is 4 bytes for REG_DWORD.
        let status = unsafe {
            RegSetValueExW(
                key.0,
                name_w.as_ptr(),
                0,
                REG_DWORD,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(reg_error(status))
        }
    }

    fn delete_value(key: &RegKey, name: &str) -> io::Result<()> {
        let name_w = wide_str(name);
        // SAFETY: `name_w` is NUL-terminated UTF-16.
        let status = unsafe { RegDeleteValueW(key.0, name_w.as_ptr()) };
        match status {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            code => Err(reg_error(code)),
        }
    }

    fn broadcast_environment_change() {
        let env = wide_str(ENV_SUBKEY);
        let mut result = 0usize;
        // SAFETY: `env` stays alive for the synchronous timeout broadcast.
        unsafe {
            let _ = SendMessageTimeoutW(
                HWND_BROADCAST_RAW,
                WM_SETTINGCHANGE_RAW,
                0,
                env.as_ptr() as isize,
                SMTO_ABORTIFHUNG_RAW,
                5000,
                &mut result,
            );
        }
    }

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
                    && stored == Path::new(&OsString::from_wide(&buf[..count]))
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
        fs::write(&target, b"fixture").unwrap();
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
        let previous = fs::read(&link).unwrap();
        assert_eq!(
            create_link(&temp.path().join("other.txt"), &link)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&link).unwrap(), previous);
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

    pub fn remove_shortcuts() -> io::Result<()> {
        // SAFETY: Each application task runs on its own newly spawned thread.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED)
                .ok()
                .map_err(io::Error::other)?;
        }
        let _apartment = Apartment;
        for id in [&FOLDERID_Programs, &FOLDERID_Desktop] {
            let link = folder(id)?.join("Kepik.lnk");
            match fs::remove_file(link) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

    pub fn register_path(dir: &Path) -> io::Result<()> {
        let dir_str = clean_path_dir(dir).ok_or(io::ErrorKind::InvalidInput)?;
        let key = create_hkcu(ENV_SUBKEY, KEY_QUERY_VALUE | KEY_SET_VALUE)?;
        let existing = query_string(&key, "Path")?;
        let (reg_type, current) = existing.unwrap_or((REG_EXPAND_SZ, String::new()));
        if let Some(updated) = add_to_path(&current, &dir_str) {
            set_string(&key, "Path", reg_type, &updated)?;
            broadcast_environment_change();
        }
        Ok(())
    }

    pub fn unregister_path(dir: &Path) -> io::Result<()> {
        let dir_str = clean_path_dir(dir).ok_or(io::ErrorKind::InvalidInput)?;
        let Some(key) = open_hkcu(ENV_SUBKEY, KEY_QUERY_VALUE | KEY_SET_VALUE)? else {
            return Ok(());
        };
        let Some((reg_type, current)) = query_string(&key, "Path")? else {
            return Ok(());
        };
        if let Some(updated) = remove_from_path(&current, &dir_str) {
            if updated.is_empty() {
                delete_value(&key, "Path")?;
            } else {
                set_string(&key, "Path", reg_type, &updated)?;
            }
            broadcast_environment_change();
        }
        Ok(())
    }

    fn same_path(a: &Path, b: &Path) -> bool {
        if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
            return ca == cb;
        }
        match (clean_path_dir(a), clean_path_dir(b)) {
            (Some(sa), Some(sb)) => sa.eq_ignore_ascii_case(&sb),
            _ => false,
        }
    }

    pub fn register_uninstall(
        target: &Path,
        current_exe: &Path,
        version: &str,
        estimated_kb: u32,
    ) -> io::Result<()> {
        let (_, local) = location()?;
        let dest_exe = uninstaller_path(&local);
        let setup_dir = dest_exe.parent().ok_or(io::ErrorKind::InvalidInput)?;
        crate::install::check_directory(setup_dir)?;
        fs::create_dir_all(setup_dir)?;
        crate::install::check_directory(setup_dir)?;
        if !same_path(current_exe, &dest_exe) {
            let mut src = fs::File::open(current_exe)?;
            let mut tmp = tempfile::NamedTempFile::new_in(setup_dir)?;
            io::copy(&mut src, &mut tmp)?;
            tmp.as_file().sync_all()?;
            tmp.persist(&dest_exe).map_err(|e| e.error)?;
        }
        let install_loc = clean_path_dir(target).ok_or(io::ErrorKind::InvalidInput)?;
        let exe_str = clean_path_dir(&dest_exe).ok_or(io::ErrorKind::InvalidInput)?;
        let display_icon = format!("{install_loc}\\{},0", crate::NAMES[0]);
        let uninstall_string = format!("\"{exe_str}\" --uninstall \"{install_loc}\"");

        let key = create_hkcu(UNINSTALL_SUBKEY, KEY_SET_VALUE)?;
        set_string(&key, "DisplayName", REG_SZ, "Kepik")?;
        set_string(&key, "DisplayVersion", REG_SZ, version)?;
        set_string(&key, "Publisher", REG_SZ, "dy2is")?;
        set_string(&key, "InstallLocation", REG_SZ, &install_loc)?;
        set_string(&key, "DisplayIcon", REG_SZ, &display_icon)?;
        set_string(&key, "UninstallString", REG_SZ, &uninstall_string)?;
        set_dword(&key, "NoModify", 1)?;
        set_dword(&key, "NoRepair", 1)?;
        set_dword(&key, "EstimatedSize", estimated_kb.max(1))?;
        Ok(())
    }

    pub fn unregister_uninstall() -> io::Result<()> {
        let subkey_w = wide_str(UNINSTALL_SUBKEY);
        // SAFETY: `subkey_w` is NUL-terminated UTF-16.
        let status = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr()) };
        match status {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            code => Err(reg_error(code)),
        }
    }

    pub fn installed_location_from_registry() -> Option<PathBuf> {
        let key = open_hkcu(UNINSTALL_SUBKEY, KEY_READ).ok()??;
        let (_, loc) = query_string(&key, "InstallLocation").ok()??;
        (!loc.trim().is_empty()).then(|| PathBuf::from(loc))
    }

    pub fn schedule_uninstaller_self_cleanup(exe: &Path) {
        let Some(setup_dir) = exe.parent() else {
            return;
        };
        let Some(root_dir) = setup_dir.parent() else {
            return;
        };
        let (Some(exe_s), Some(setup_s), Some(root_s)) = (
            clean_path_dir(exe),
            clean_path_dir(setup_dir),
            clean_path_dir(root_dir),
        ) else {
            return;
        };
        let _ = Command::new("cmd.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .env("KEPIK_CLEAN_EXE", exe_s)
            .env("KEPIK_CLEAN_SETUP", setup_s)
            .env("KEPIK_CLEAN_ROOT", root_s)
            .args([
                "/v:on",
                "/c",
                "ping -n 2 127.0.0.1 >nul & del /f /q \"!KEPIK_CLEAN_EXE!\" & rmdir \"!KEPIK_CLEAN_SETUP!\" & rmdir \"!KEPIK_CLEAN_ROOT!\"",
            ])
            .spawn();
    }

    pub fn schedule_staging_dir_cleanup(staging_dir: &Path) {
        let Some(dir_s) = clean_path_dir(staging_dir) else {
            return;
        };
        let _ = Command::new("cmd.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .env("KEPIK_CLEAN_STAGE", dir_s)
            .args([
                "/v:on",
                "/c",
                "ping -n 2 127.0.0.1 >nul & rmdir /s /q \"!KEPIK_CLEAN_STAGE!\"",
            ])
            .spawn();
    }

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    #[allow(dead_code)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
        fn Process32FirstW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
        fn QueryFullProcessImageNameW(
            h_process: isize,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
        fn TerminateProcess(h_process: isize, u_exit_code: u32) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    struct KernelHandle(isize);
    impl KernelHandle {
        fn open_snapshot() -> Option<Self> {
            // SAFETY: Creating a system process snapshot takes no pointers.
            let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
            (handle != 0 && handle != INVALID_HANDLE_VALUE).then_some(Self(handle))
        }

        fn open_process(access: u32, pid: u32) -> Option<Self> {
            // SAFETY: Pure kernel handle lookup for `pid`.
            let handle = unsafe { OpenProcess(access, 0, pid) };
            (handle != 0 && handle != INVALID_HANDLE_VALUE).then_some(Self(handle))
        }
    }
    impl Drop for KernelHandle {
        fn drop(&mut self) {
            if self.0 != 0 && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: `self.0` is an owned handle from kernel32.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn query_process_image_path(handle: &KernelHandle, buf: &mut [u16]) -> Option<PathBuf> {
        let mut len = buf.len() as u32;
        // SAFETY: `handle.0` is a valid process handle and `buf` has `len` elements.
        let ok = unsafe { QueryFullProcessImageNameW(handle.0, 0, buf.as_mut_ptr(), &mut len) };
        if ok == 0 || len == 0 {
            return None;
        }
        let slice = &buf[..(len as usize).min(buf.len())];
        Some(PathBuf::from(OsString::from_wide(slice)))
    }

    fn enumerate_process_images() -> Vec<(u32, PathBuf)> {
        let Some(snapshot) = KernelHandle::open_snapshot() else {
            return Vec::new();
        };
        let self_pid = std::process::id();
        let mut entry = ProcessEntry32W {
            dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; 260],
        };
        let mut buf = vec![0u16; 32768];
        let mut results = Vec::new();
        // SAFETY: `snapshot.0` is a valid snapshot handle and `entry.dw_size` is initialized.
        let mut has_next = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
        while has_next {
            let pid = entry.th32_process_id;
            if pid != 0 && pid != self_pid {
                if let Some(proc_handle) =
                    KernelHandle::open_process(PROCESS_QUERY_LIMITED_INFORMATION, pid)
                {
                    if let Some(path) = query_process_image_path(&proc_handle, &mut buf) {
                        results.push((pid, path));
                    }
                }
            }
            // SAFETY: `snapshot.0` is a valid snapshot handle and `entry.dw_size` remains set.
            has_next = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
        }
        results
    }

    /// Terminates orphaned `kepik-daemon.exe` processes inside `target`, but only if
    /// `kepik-desktop.exe` inside `target` is no longer running.
    pub fn terminate_orphaned_target_daemons(target: &Path) {
        let canonical_target = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        let matches = |image: &Path, name: &str| {
            image_matches_target_file(image, &canonical_target, name)
                || image_matches_target_file(image, target, name)
                || same_path(image, &canonical_target.join(name))
        };
        let processes = enumerate_process_images();
        if processes
            .iter()
            .any(|(_, path)| matches(path, crate::NAMES[0]))
        {
            return;
        }
        let mut verify_buf = vec![0u16; 32768];
        for (pid, path) in processes {
            if matches(&path, crate::NAMES[1]) {
                if let Some(proc_handle) = KernelHandle::open_process(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    pid,
                ) {
                    // Re-verify the image path on the live handle to eliminate PID-reuse races.
                    if query_process_image_path(&proc_handle, &mut verify_buf)
                        .is_some_and(|live_path| matches(&live_path, crate::NAMES[1]))
                    {
                        // SAFETY: `proc_handle.0` is opened with `PROCESS_TERMINATE` for a verified
                        // orphaned target daemon after confirming desktop in `target` is not running.
                        unsafe {
                            let _ = TerminateProcess(proc_handle.0, 1);
                        }
                    }
                }
            }
        }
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
#[cfg(not(windows))]
pub fn remove_shortcuts() -> io::Result<()> {
    Ok(())
}
#[cfg(not(windows))]
pub fn register_path(_: &Path) -> io::Result<()> {
    Ok(())
}
#[cfg(not(windows))]
pub fn unregister_path(_: &Path) -> io::Result<()> {
    Ok(())
}
#[cfg(not(windows))]
pub fn register_uninstall(_: &Path, _: &Path, _: &str, _: u32) -> io::Result<()> {
    Ok(())
}
#[cfg(not(windows))]
pub fn unregister_uninstall() -> io::Result<()> {
    Ok(())
}
#[cfg(not(windows))]
pub fn installed_location_from_registry() -> Option<PathBuf> {
    None
}
#[cfg(not(windows))]
pub fn schedule_uninstaller_self_cleanup(_: &Path) {}
#[cfg(not(windows))]
pub fn schedule_staging_dir_cleanup(_: &Path) {}
#[cfg(not(windows))]
pub fn terminate_orphaned_target_daemons(_: &Path) {}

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

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn add_to_path_handles_empty_single_and_multi_preserving_order() {
        assert_eq!(
            add_to_path("", r"C:\Users\Alice\Kepik"),
            Some(r"C:\Users\Alice\Kepik".into())
        );
        assert_eq!(
            add_to_path(r"C:\Windows\System32", r"C:\Users\Alice\Kepik"),
            Some(r"C:\Windows\System32;C:\Users\Alice\Kepik".into())
        );
        assert_eq!(
            add_to_path(
                r"C:\Tools;D:\Apps\Bin",
                r"C:\Users\Alice\AppData\Local\Programs\Kepik"
            ),
            Some(r"C:\Tools;D:\Apps\Bin;C:\Users\Alice\AppData\Local\Programs\Kepik".into())
        );
    }

    #[test]
    fn add_to_path_is_idempotent_across_case_and_trailing_slashes() {
        assert_eq!(
            add_to_path(r"C:\Tools;C:\Users\Alice\Kepik", r"C:\Users\Alice\Kepik"),
            None
        );
        assert_eq!(
            add_to_path(r"C:\Tools;c:\users\alice\kepik\", r"C:\Users\Alice\Kepik"),
            None
        );
        assert_eq!(
            add_to_path(r"C:\Users\Alice\Kepik", r"C:/Users/Alice/Kepik/"),
            None
        );
        assert_eq!(
            add_to_path(r#""C:\Users\Alice\Kepik\""#, r"c:\users\alice\kepik"),
            None
        );
    }

    #[test]
    fn add_to_path_avoids_double_semicolons_and_empty_inputs() {
        assert_eq!(
            add_to_path(r";C:\Windows;;C:\Tools;", r"C:\Kepik\"),
            Some(r"C:\Windows;C:\Tools;C:\Kepik".into())
        );
        assert_eq!(add_to_path(";;", r"C:\Kepik"), Some(r"C:\Kepik".into()));
        assert_eq!(add_to_path(r"C:\Tools", ""), None);
        assert_eq!(add_to_path(r"C:\Tools", "   "), None);
    }

    #[test]
    fn remove_from_path_removes_only_matching_entries_and_preserves_order() {
        assert_eq!(
            remove_from_path(r"C:\Kepik", r"C:\Kepik"),
            Some(String::new())
        );
        assert_eq!(
            remove_from_path(r"C:\Tools;c:\kepik\;D:\Bin", r"C:\Kepik"),
            Some(r"C:\Tools;D:\Bin".into())
        );
        assert_eq!(
            remove_from_path(r"C:\Kepik;C:\Tools;C:/Kepik/;D:\Bin", r"c:\kepik"),
            Some(r"C:\Tools;D:\Bin".into())
        );
        assert_eq!(remove_from_path(r"C:\Tools;D:\Bin", r"C:\Kepik"), None);
        assert_eq!(remove_from_path("", r"C:\Kepik"), None);
    }

    #[test]
    fn image_matches_target_file_matches_exact_dir_and_rejects_other_dirs() {
        let target = Path::new(r"C:\Users\Dysis\.local\bin");
        assert!(image_matches_target_file(
            Path::new(r"C:\Users\Dysis\.local\bin\kepik-daemon.exe"),
            target,
            "kepik-daemon.exe",
        ));
        assert!(image_matches_target_file(
            Path::new(r"c:/users/dysis/.local/bin/Kepik-Daemon.EXE"),
            Path::new(r"C:\Users\Dysis\.local\bin\"),
            "kepik-daemon.exe",
        ));
        assert!(image_matches_target_file(
            Path::new(r"\\?\C:\Users\Dysis\.local\bin\kepik-daemon.exe"),
            target,
            "kepik-daemon.exe",
        ));
        assert!(image_matches_target_file(
            Path::new(r"C:\Users\Dysis\.local\bin\kepik-daemon.exe"),
            Path::new(r"\\?\C:\Users\Dysis\.local\bin\"),
            "kepik-daemon.exe",
        ));

        assert!(!image_matches_target_file(
            Path::new(r"C:\Users\Dysis\kepik-bin\kepik-daemon.exe"),
            target,
            "kepik-daemon.exe",
        ));
        assert!(!image_matches_target_file(
            Path::new(r"C:\Users\Dysis\.local\bin\kepik-desktop.exe"),
            target,
            "kepik-daemon.exe",
        ));
        assert!(!image_matches_target_file(
            Path::new(r"C:\Users\Dysis\.local\bin\nested\kepik-daemon.exe"),
            target,
            "kepik-daemon.exe",
        ));
    }
}
