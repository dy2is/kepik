//! Observe Windows personalization without I/O on egui's paint thread.
//! The listener is independent of the app's selected appearance, so choosing
//! "System" again picks up any changes made while an override was active.
use egui::{Color32, Context, Theme};
use std::sync::mpsc::{self, Receiver};

type Sample = (Color32, bool);
const FALLBACK: Color32 = Color32::from_rgb(112, 76, 185);

#[derive(Default)]
pub struct SystemTheme {
    started: bool,
    updates: Option<Receiver<Option<Sample>>>,
    native: Option<Sample>,
    last: Option<Sample>,
    #[cfg(windows)]
    signals: Option<mpsc::Sender<Signal>>,
}

impl SystemTheme {
    /// Returns only the first resolved appearance and subsequent changes.
    pub fn poll(&mut self, ctx: &Context) -> Option<Sample> {
        if !self.started {
            self.started = true;
            self.listen(ctx.clone());
        }
        if let Some(rx) = &self.updates {
            loop {
                match rx.try_recv() {
                    Ok(Some(value)) => self.native = Some(value),
                    Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                        self.updates = None;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) if self.native.is_none() => return None,
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
        }
        let current = self
            .native
            .unwrap_or_else(|| (FALLBACK, ctx.system_theme() != Some(Theme::Light)));
        (self.last.replace(current) != Some(current)).then_some(current)
    }

    fn listen(&mut self, ctx: Context) {
        let (tx, rx) = mpsc::channel();
        #[cfg(windows)]
        let (signals, wake) = mpsc::channel();
        #[cfg(windows)]
        {
            self.signals = Some(signals.clone());
        }
        let worker = std::thread::Builder::new()
            .name("kepik-colors".into())
            .spawn(move || {
                let publish = |sample| {
                    if tx.send(sample).is_ok() {
                        ctx.request_repaint();
                    }
                };
                #[cfg(windows)]
                windows_colors(publish, signals, wake);
                #[cfg(not(windows))]
                publish(wsl_colors());
            });
        if worker.is_ok() {
            self.updates = Some(rx);
        }
    }
}

// Microsoft recommends measuring the foreground because both foreground
// and background may be tinted by a user's theme.
// https://learn.microsoft.com/windows/apps/desktop/modernize/ui/apply-windows-themes
#[cfg(any(windows, target_os = "linux", test))]
fn appearance([r, g, b, fr, fg, fb]: [u8; 6]) -> Sample {
    let light_ink = 2 * u16::from(fr) + 5 * u16::from(fg) + u16::from(fb) > 8 * 128;
    (Color32::from_rgb(r, g, b), light_ink)
}

#[cfg(windows)]
enum Signal {
    Changed,
    Stop,
}

#[cfg(windows)]
impl Drop for SystemTheme {
    fn drop(&mut self) {
        if let Some(tx) = self.signals.take() {
            let _ = tx.send(Signal::Stop);
        }
    }
}

#[cfg(windows)]
fn windows_colors(
    publish: impl Fn(Option<Sample>),
    signals: mpsc::Sender<Signal>,
    wake: Receiver<Signal>,
) {
    use windows::core::IInspectable;
    use windows::Foundation::TypedEventHandler;
    use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
    use windows::UI::ViewManagement::{UIColorType, UISettings};

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: constructed once on this thread after successful
            // initialization. All WinRT objects drop before this guard.
            unsafe { RoUninitialize() };
        }
    }
    // SAFETY: this is a dedicated worker with no prior COM apartment.
    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
        publish(None);
        return;
    }
    let _apartment = Apartment;
    let Ok(settings) = UISettings::new() else {
        publish(None);
        return;
    };
    let read = || {
        let a = settings.GetColorValue(UIColorType::Accent).ok()?;
        let f = settings.GetColorValue(UIColorType::Foreground).ok()?;
        Some(appearance([a.R, a.G, a.B, f.R, f.G, f.B]))
    };
    // Subscribe before sampling. The callback never invokes GUI code or
    // captures UISettings, even if Windows signals from another apartment.
    let callback = TypedEventHandler::<UISettings, IInspectable>::new(move |_, _| {
        let _ = signals.send(Signal::Changed);
        Ok(())
    });
    let subscription = settings.ColorValuesChanged(&callback);
    let mut previous = read();
    publish(previous);
    let Ok(cookie) = subscription else { return };
    if previous.is_some() {
        while let Ok(Signal::Changed) = wake.recv() {
            let current = read();
            if current.is_some() && current != previous {
                previous = current;
                publish(current);
            }
        }
    }
    let _ = settings.RemoveColorValuesChanged(cookie);
}

#[cfg(target_os = "linux")]
fn wsl_colors() -> Option<Sample> {
    use std::process::{Command, Stdio};
    // Only WSL with Windows interop. One read for the whole application,
    // with no per-frame registry reads, shell polling or user profile.
    if !std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()?
        .to_ascii_lowercase()
        .contains("microsoft")
    {
        return None;
    }
    let script = r#"$ErrorActionPreference = 'Stop'
$null = [Windows.UI.ViewManagement.UISettings,Windows.UI.ViewManagement,ContentType=WindowsRuntime]
$null = [Windows.UI.ViewManagement.UIColorType,Windows.UI.ViewManagement,ContentType=WindowsRuntime]
$settings = [Windows.UI.ViewManagement.UISettings]::new()
$accent = $settings.GetColorValue([Windows.UI.ViewManagement.UIColorType]::Accent)
$foreground = $settings.GetColorValue([Windows.UI.ViewManagement.UIColorType]::Foreground)
[Console]::WriteLine(('{0},{1},{2},{3},{4},{5}' -f $accent.R,$accent.G,$accent.B,$foreground.R,$foreground.G,$foreground.B))"#;
    let output = Command::new("/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_colors(std::str::from_utf8(&output.stdout).ok()?)
}

#[cfg(any(target_os = "linux", test))]
fn parse_colors(raw: &str) -> Option<Sample> {
    let channels = raw
        .trim()
        .split(',')
        .map(str::parse::<u8>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    Some(appearance(channels.try_into().ok()?))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn wsl_colors() -> Option<Sample> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_theme_uses_foreground_and_preserves_accent_channels() {
        let seed = Color32::from_rgb(23, 100, 189);
        assert_eq!(
            parse_colors("23,100,189,233,238,240\r\n"),
            Some((seed, true))
        );
        assert_eq!(parse_colors("23,100,189,12,24,52"), Some((seed, false)));
        assert_eq!(parse_colors("23,100,189,128,128,128"), Some((seed, false)));
        assert_eq!(parse_colors("23,100,189,0,255,0"), Some((seed, true)));
        assert!(parse_colors("23,100,189,0,0").is_none());
        assert!(parse_colors("23,256,189,0,0,0").is_none());
        assert!(parse_colors("23,100,189,0,0,0,0").is_none());
    }

    fn mock() -> (SystemTheme, mpsc::Sender<Option<Sample>>) {
        let mut source = SystemTheme::default();
        let (tx, rx) = mpsc::channel();
        source.updates = Some(rx);
        source.started = true;
        (source, tx)
    }

    #[test]
    fn system_theme_emits_only_resolved_changes() {
        let ctx = Context::default();
        let (mut source, tx) = mock();
        assert_eq!(source.poll(&ctx), None);
        let first = (Color32::RED, true);
        let next = (Color32::RED, false);
        tx.send(Some(first)).unwrap();
        assert_eq!(source.poll(&ctx), Some(first));
        tx.send(Some(first)).unwrap();
        assert_eq!(source.poll(&ctx), None);
        tx.send(Some(next)).unwrap();
        drop(tx);
        assert_eq!(source.poll(&ctx), Some(next));
        assert_eq!(source.poll(&ctx), None);
    }

    #[test]
    fn system_theme_uses_window_fallback_on_failure() {
        let ctx = Context::default();
        let (mut source, tx) = mock();
        tx.send(None).unwrap();
        assert_eq!(source.poll(&ctx), Some((FALLBACK, true)));
        let input = egui::RawInput {
            system_theme: Some(Theme::Light),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            assert_eq!(source.poll(ctx), Some((FALLBACK, false)));
        });
        assert_eq!(source.poll(&ctx), None);
    }
}
