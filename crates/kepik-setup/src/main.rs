#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! Native, per-user setup. Never start the assistant until the user chooses Open.
#[path = "../../kepik-desktop/src/design.rs"]
pub mod design;
#[path = "../../kepik-desktop/src/illustration.rs"]
pub mod illustration;
mod install;
mod native;
mod online;
#[path = "../../kepik-desktop/src/system_theme.rs"]
mod system_theme;
mod text;
mod ui;
#[cfg(windows)]
#[path = "../../kepik-desktop/src/window_corners.rs"]
mod window_corners;
include!("files.rs");
include!(concat!(env!("OUT_DIR"), "/package.rs"));

use egui::{Context, ViewportBuilder, ViewportCommand};
use install::Mode;
use kepik_updates::ReleaseChannel;
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Stage {
    Checking,
    Install,
    Update,
    Repair,
    Current,
    Working(f32),
    Downloading(f32),
    Closing,
    Finished,
    Incomplete,
    Error,
    UninstallConfirm,
    Uninstalling(f32),
    Uninstalled,
}

impl From<Mode> for Stage {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Install => Self::Install,
            Mode::Update => Self::Update,
            Mode::Repair => Self::Repair,
            Mode::Current => Self::Current,
        }
    }
}

pub enum Action {
    Download,
    Browse,
    Apply,
    Uninstall,
    Launch,
    Retry,
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Online {
    Checking,
    Offline,
    Missing,
    Latest(String),
    Newer(String),
    Ahead(String),
    Unknown,
}

pub struct View {
    pub channel: ReleaseChannel,
    pub online: Online,
    pub installed: Option<String>,
    pub theme: design::Theme,
    pub fr: bool,
    pub desktop: bool,
    pub uninstalling: bool,
    pub path: PathBuf,
    pub stage: Stage,
    pub size_mb: f32,
    pub info: String,
}

#[derive(Clone, Copy, Debug)]
enum Problem {
    Download,
    Recovery,
    Package,
    Folder,
    Newer,
    Locked,
    Space,
    Failed,
    Shortcut,
    Location,
    Integration,
    UninstallIntegration,
    UninstallFailed,
    Launch,
}

impl Problem {
    fn describe(self, fr: bool) -> &'static str {
        match self {
            Self::Recovery => text::tr(
                fr,
                "Recovery needed. Keep the .kepik-setup- folder and restore its previous files before retrying.",
                "Restauration incomplète. Conservez le dossier .kepik-setup- et récupérez les fichiers de previous.",
            ),
            Self::Download => text::tr(
                fr,
                "Could not verify the download. Your installation is unchanged.",
                "Téléchargement non vérifié. Votre installation reste inchangée.",
            ),
            Self::Package => text::tr(
                fr,
                "Files are missing or could not be verified. Extract Kepik-windows-x64.zip in a new folder. Keep app next to KepikSetup.exe.",
                "Fichiers absents ou non vérifiés. Extrayez Kepik-windows-x64.zip dans un nouveau dossier. Gardez app à côté de KepikSetup.exe.",
            ),
            Self::Folder => text::tr(
                fr,
                "Select a writable local folder without links.",
                "Choisissez un dossier local accessible en écriture, sans lien.",
            ),
            Self::Newer => text::tr(
                fr,
                "A newer version is installed. Use a more recent installer.",
                "Une version plus récente est installée. Utilisez un installeur plus récent.",
            ),
            Self::Locked => text::tr(
                fr,
                "Close Kepik and any other installer, then try again.",
                "Fermez Kepik et tout autre installeur, puis réessayez.",
            ),
            Self::Space => text::tr(
                fr,
                "Free up space on this drive and retry.",
                "Libérez de l’espace sur ce disque et réessayez.",
            ),
            Self::Failed => text::tr(
                fr,
                "Installation interrupted. Check the folder and Windows Security before trying again.",
                "Installation interrompue. Vérifiez le dossier et Sécurité Windows avant de réessayer.",
            ),
            Self::Shortcut => text::tr(
                fr,
                "Kepik is installed. A shortcut could not be created.",
                "Kepik est installé. Un raccourci n’a pas pu être créé.",
            ),
            Self::Location => text::tr(
                fr,
                "Kepik is installed. Select this folder again for future updates.",
                "Kepik est installé. Resélectionnez ce dossier lors des mises à jour.",
            ),
            Self::Integration => text::tr(
                fr,
                "Kepik is installed, but PATH or uninstall registration could not be updated.",
                "Kepik est installé, mais le PATH ou l’entrée de désinstallation n’a pas pu être mis à jour.",
            ),
            Self::UninstallIntegration => text::tr(
                fr,
                "Kepik files were removed, but some shortcuts or Windows entries could not be cleaned up.",
                "Les fichiers de Kepik ont été supprimés, mais certains raccourcis ou entrées Windows n’ont pas pu être nettoyés.",
            ),
            Self::UninstallFailed => text::tr(
                fr,
                "Uninstall interrupted. Close Kepik and check folder permissions before trying again.",
                "Désinstallation interrompue. Fermez Kepik et vérifiez les permissions du dossier avant de réessayer.",
            ),
            Self::Launch => text::tr(
                fr,
                "Windows could not open Kepik. Check Windows Security.",
                "Windows n’a pas pu ouvrir Kepik. Consultez Sécurité Windows.",
            ),
        }
    }

    fn from_io(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::StorageFull => Self::Space,
            io::ErrorKind::WouldBlock => Self::Locked,
            _ if matches!(err.raw_os_error(), Some(32 | 33)) => Self::Locked,
            _ if install::newer_version(&err) => Self::Newer,
            _ if install::rollback_incomplete(&err) => Self::Recovery,
            io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied => Self::Folder,
            _ => Self::Failed,
        }
    }

    fn from_uninstall_io(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::WouldBlock => Self::Locked,
            _ if matches!(err.raw_os_error(), Some(32 | 33)) => Self::Locked,
            io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied => Self::Folder,
            _ => Self::UninstallFailed,
        }
    }
}

fn known(path: &Path) -> bool {
    install::check_directory(path).is_ok()
        && (path.join(".kepik-version").is_file() || NAMES.iter().any(|n| path.join(n).is_file()))
}

fn location_file(local: &Path) -> PathBuf {
    local.join("Kepik/Setup/location.txt")
}

fn discover(profile: &Path, local: &Path) -> PathBuf {
    discover_with_registry(profile, local, native::installed_location_from_registry)
}

fn discover_with_registry(
    profile: &Path,
    local: &Path,
    registry: impl FnOnce() -> Option<PathBuf>,
) -> PathBuf {
    let default = local.join("Programs/Kepik");
    let remembered = location_file(local);
    if install::check_directory(remembered.parent().unwrap()).is_ok()
        && remembered
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() < 32768)
    {
        if let Ok(value) = fs::read_to_string(remembered) {
            let path = PathBuf::from(value);
            if known(&path) {
                return path;
            }
        }
    }
    if let Some(reg_path) = registry() {
        if known(&reg_path) {
            return reg_path;
        }
    }
    [default.clone(), profile.join(".local/bin")]
        .into_iter()
        .find(|p| known(p))
        .unwrap_or(default)
}

fn remember(target: &Path) -> io::Result<()> {
    use std::io::Write;
    let (_, local) = native::location()?;
    let file = location_file(&local);
    let root = file.parent().unwrap();
    install::check_directory(root)?;
    fs::create_dir_all(root)?;
    install::check_directory(root)?;
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(
        target
            .to_str()
            .ok_or(io::ErrorKind::InvalidInput)?
            .as_bytes(),
    )?;
    tmp.persist(file)?;
    Ok(())
}

fn remove_remembered_location() -> io::Result<()> {
    let (_, local) = native::location()?;
    let file = location_file(&local);
    match fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn choose(folder: PathBuf) -> PathBuf {
    if known(&folder)
        || folder
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("Kepik"))
    {
        folder
    } else {
        folder.join("Kepik")
    }
}

fn default_channel() -> ReleaseChannel {
    if option_env!("KEPIK_PREVIEW_BUILD").is_some() {
        ReleaseChannel::Preview
    } else if kepik_updates::is_nightly() {
        ReleaseChannel::Nightly
    } else {
        ReleaseChannel::Stable
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Startup {
    Check,
    Upgrade { previous: String, relaunch: bool },
    UninstallConfirm,
}

fn parse_args_with(
    args: Vec<OsString>,
    discovered: PathBuf,
    allow_in_app_update: bool,
) -> (PathBuf, Startup) {
    let mut iter = args.into_iter();
    match iter.next() {
        Some(cmd) if cmd == "--update-existing" && allow_in_app_update => {
            if let (Some(folder), Some(old)) = (iter.next(), iter.next()) {
                let relaunch = iter.next().is_some_and(|flag| flag == "--relaunch");
                return (
                    PathBuf::from(folder),
                    Startup::Upgrade {
                        previous: old.to_string_lossy().into_owned(),
                        relaunch,
                    },
                );
            }
            (discovered, Startup::Check)
        }
        Some(cmd) if cmd == "--destination" => {
            if let Some(folder) = iter.next() {
                (PathBuf::from(folder), Startup::Check)
            } else {
                (discovered, Startup::Check)
            }
        }
        Some(cmd) if cmd == "--uninstall" => {
            let target = iter.next().map(PathBuf::from).unwrap_or(discovered);
            (target, Startup::UninstallConfirm)
        }
        _ => (discovered, Startup::Check),
    }
}

fn staging_root(exe: &Path) -> Option<&Path> {
    let parent = exe.parent()?;
    let name = parent.file_name()?.to_str()?;
    name.starts_with("KepikUpdate-").then_some(parent)
}

fn cleanup_upgrade_staging(exe: &Path, source: &Path) {
    if let Some(parent) = staging_root(exe) {
        let _ = fs::remove_dir_all(source);
        if let Ok(entries) = fs::read_dir(std::env::temp_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path != parent
                    && path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("KepikUpdate-"))
                {
                    let _ = fs::remove_dir_all(path);
                }
            }
        }
    }
}

#[derive(Clone)]
enum ExitCleanup {
    StagingDir(PathBuf),
    UninstallerExe(PathBuf),
}

enum Event {
    Ready(Mode, Option<String>),
    Progress(f32),
    Finished(Option<Problem>, Option<ExitCleanup>),
    Uninstalled(Option<Problem>, Option<ExitCleanup>),
    Opened(Option<ExitCleanup>),
    Failed(Problem),
}

enum Task {
    Download(kepik_updates::Release),
    Upgrade { previous: String, relaunch: bool },
    Check,
    Apply(Mode, bool),
    Uninstall,
    Launch,
}

fn is_lock_error(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::WouldBlock || matches!(err.raw_os_error(), Some(32 | 33))
}

fn run(task: Task, target: &Path, mut progress: impl FnMut(f32)) -> Result<Event, Problem> {
    let exe = std::env::current_exe().map_err(|_| Problem::Package)?;
    let source = exe.parent().ok_or(Problem::Package)?.join("app");
    match task {
        Task::Download(release) => {
            kepik_updates::acquire(&release, |value| {
                progress(value);
                Ok(())
            })
            .and_then(|p| p.start(target, false))
            .map_err(|_| Problem::Download)?;
            Ok(Event::Opened(None))
        }
        Task::Upgrade { previous, relaunch } => {
            install::verify_source(&source).map_err(|_| Problem::Package)?;
            install::check_directory(target).map_err(Problem::from_io)?;
            kepik_updates::validate_upgrade(target, &previous).map_err(|_| Problem::Download)?;
            if install::inspect(target).map_err(Problem::from_io)? != Mode::Update {
                return Err(Problem::Folder);
            }
            // Stage once, then allow up to 10s (200ms poll) for kepik-desktop and
            // kepik-daemon to exit cleanly, terminating orphaned target daemons after 3s.
            install::apply_with_retry(
                &source,
                target,
                Mode::Update,
                progress,
                install::PublishWait {
                    timeout: std::time::Duration::from_secs(10),
                    poll_interval: std::time::Duration::from_millis(200),
                    grace_period: std::time::Duration::from_secs(3),
                    on_grace_elapsed: native::terminate_orphaned_target_daemons,
                },
            )
            .map_err(Problem::from_io)?;
            let _ = remember(target);
            let _ = native::register_path(target);
            let size_kb = install::installed_size_kb(target);
            let _ =
                native::register_uninstall(target, &exe, kepik_updates::build_version(), size_kb);
            cleanup_upgrade_staging(&exe, &source);
            let exit_cleanup = staging_root(&exe).map(|p| ExitCleanup::StagingDir(p.to_path_buf()));
            if relaunch {
                if std::process::Command::new(target.join(NAMES[0]))
                    .current_dir(target)
                    .spawn()
                    .is_ok()
                {
                    return Ok(Event::Opened(exit_cleanup));
                }
                return Ok(Event::Finished(Some(Problem::Launch), exit_cleanup));
            }
            Ok(Event::Finished(None, exit_cleanup))
        }
        Task::Check => {
            install::verify_source(&source).map_err(|_| Problem::Package)?;
            install::check_directory(target).map_err(Problem::from_io)?;
            if EMBEDDED.is_empty()
                && target.try_exists().map_err(Problem::from_io)?
                && fs::canonicalize(target).map_err(Problem::from_io)?
                    == fs::canonicalize(&source).map_err(Problem::from_io)?
            {
                return Err(Problem::Folder);
            }
            let mode = install::inspect(target).map_err(Problem::from_io)?;
            let version = install::installed_version(target)
                .map_err(Problem::from_io)?
                .map(|v| format!("v{v}"));
            Ok(Event::Ready(mode, version))
        }
        Task::Apply(mode, desktop) => {
            if mode != Mode::Current {
                install::apply(&source, target, mode, progress).map_err(Problem::from_io)?;
            }
            if install::inspect(target).map_err(Problem::from_io)? != Mode::Current {
                return Err(Problem::Failed);
            }
            let mut warning = remember(target).err().map(|_| Problem::Location);
            if native::shortcuts(&target.join(NAMES[0]), desktop).is_err() {
                warning = Some(Problem::Shortcut);
            }
            if native::register_path(target).is_err() && warning.is_none() {
                warning = Some(Problem::Integration);
            }
            let size_kb = install::installed_size_kb(target);
            if native::register_uninstall(target, &exe, kepik_updates::build_version(), size_kb)
                .is_err()
                && warning.is_none()
            {
                warning = Some(Problem::Integration);
            }
            let exit_cleanup = staging_root(&exe).map(|p| ExitCleanup::StagingDir(p.to_path_buf()));
            Ok(Event::Finished(warning, exit_cleanup))
        }
        Task::Uninstall => {
            let mut removed = false;
            for attempt in 0..=4 {
                match install::uninstall(target, &mut progress) {
                    Ok(()) => {
                        removed = true;
                        break;
                    }
                    Err(err) if is_lock_error(&err) && attempt < 4 => {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                    }
                    Err(err) => return Err(Problem::from_uninstall_io(err)),
                }
            }
            if !removed {
                return Err(Problem::Locked);
            }
            let mut warning = None;
            if native::remove_shortcuts().is_err() {
                warning = Some(Problem::UninstallIntegration);
            }
            if native::unregister_path(target).is_err() {
                warning = Some(Problem::UninstallIntegration);
            }
            if remove_remembered_location().is_err() {
                warning = Some(Problem::UninstallIntegration);
            }
            if native::unregister_uninstall().is_err() {
                warning = Some(Problem::UninstallIntegration);
            }
            let exit_cleanup = native::location().ok().and_then(|(_, local)| {
                let installed_uninstaller = native::uninstaller_path(&local);
                let running_here = fs::canonicalize(&exe)
                    .ok()
                    .zip(fs::canonicalize(&installed_uninstaller).ok())
                    .is_some_and(|(a, b)| a == b);
                if running_here {
                    Some(ExitCleanup::UninstallerExe(installed_uninstaller))
                } else {
                    if let Ok(()) = fs::remove_file(&installed_uninstaller) {
                        if let Some(setup_dir) = installed_uninstaller.parent() {
                            let _ = fs::remove_dir(setup_dir);
                            if let Some(root_dir) = setup_dir.parent() {
                                let _ = fs::remove_dir(root_dir);
                            }
                        }
                    }
                    None
                }
            });
            Ok(Event::Uninstalled(warning, exit_cleanup))
        }
        Task::Launch => {
            if install::inspect(target).map_err(Problem::from_io)? != Mode::Current {
                return Err(Problem::Launch);
            }
            std::process::Command::new(target.join(NAMES[0]))
                .current_dir(target)
                .spawn()
                .map_err(|_| Problem::Launch)?;
            Ok(Event::Opened(None))
        }
    }
}

struct Setup {
    view: View,
    appearance: system_theme::SystemTheme,
    rx: Option<Receiver<Event>>,
    mode: Option<Mode>,
    problem: Option<Problem>,
    releases: online::Lookup,
    exit_cleanup: Option<ExitCleanup>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        if let Some(cleanup) = self.exit_cleanup.take() {
            match cleanup {
                ExitCleanup::StagingDir(dir) => native::schedule_staging_dir_cleanup(&dir),
                ExitCleanup::UninstallerExe(exe) => native::schedule_uninstaller_self_cleanup(&exe),
            }
        }
    }
}

impl Setup {
    fn new(ctx: &Context) -> Self {
        design::fonts(ctx);
        let theme = design::Theme::new(
            design::hex("#53725C"),
            ctx.system_theme() == Some(egui::Theme::Dark),
            native::motion(),
        );
        theme.apply(ctx);
        let discovered = native::location()
            .map(|(profile, local)| discover(&profile, &local))
            .unwrap_or_default();
        let args: Vec<OsString> = std::env::args_os().skip(1).collect();
        let (path, startup) = parse_args_with(args, discovered, kepik_updates::can_in_app_update());
        let uninstalling = matches!(startup, Startup::UninstallConfirm);
        let installed = if uninstalling {
            install::installed_version(&path)
                .ok()
                .flatten()
                .map(|v| format!("v{v}"))
        } else {
            None
        };
        let mut app = Self {
            releases: Default::default(),
            view: View {
                channel: default_channel(),
                online: Online::Checking,
                installed,
                theme,
                fr: sys_locale::get_locale().is_some_and(|s| s.starts_with("fr")),
                desktop: false,
                uninstalling,
                path,
                stage: if uninstalling {
                    Stage::UninstallConfirm
                } else {
                    Stage::Checking
                },
                size_mb: PACKAGE.iter().map(|(len, _)| *len).sum::<u64>() as f32 / 1_000_000.,
                info: String::new(),
            },
            appearance: Default::default(),
            rx: None,
            mode: None,
            problem: None,
            exit_cleanup: None,
        };
        match startup {
            Startup::Check => app.begin(ctx, Task::Check),
            Startup::Upgrade { previous, relaunch } => {
                app.begin(ctx, Task::Upgrade { previous, relaunch });
            }
            Startup::UninstallConfirm => {}
        }
        app
    }

    fn begin(&mut self, ctx: &Context, task: Task) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.problem = None;
        self.mode = None;
        self.view.stage = match task {
            Task::Apply(..) | Task::Upgrade { .. } => Stage::Working(0.),
            Task::Download(_) => Stage::Downloading(0.),
            Task::Uninstall => Stage::Uninstalling(0.),
            _ => Stage::Checking,
        };
        let path = self.view.path.clone();
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let send = |e| {
                let _ = tx.send(e);
                wake.request_repaint();
            };
            let result =
                run(task, &path, |p| send(Event::Progress(p))).unwrap_or_else(Event::Failed);
            send(result);
        });
    }

    fn poll(&mut self) {
        while let Some(rx) = &self.rx {
            let event = match rx.try_recv() {
                Ok(e) => e,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => Event::Failed(if self.view.uninstalling {
                    Problem::UninstallFailed
                } else {
                    Problem::Failed
                }),
            };
            match event {
                Event::Progress(p) => {
                    self.view.stage = match self.view.stage {
                        Stage::Downloading(_) => Stage::Downloading(p),
                        Stage::Uninstalling(_) => Stage::Uninstalling(p),
                        _ => Stage::Working(p),
                    };
                    continue;
                }
                Event::Ready(mode, version) => {
                    self.view.installed = version;
                    self.mode = Some(mode);
                    self.view.stage = mode.into();
                }
                Event::Failed(problem) => {
                    self.problem = Some(problem);
                    self.view.stage = if matches!(problem, Problem::Package) {
                        Stage::Incomplete
                    } else {
                        Stage::Error
                    };
                }
                Event::Finished(warning, cleanup) => {
                    self.problem = warning;
                    if cleanup.is_some() {
                        self.exit_cleanup = cleanup;
                    }
                    self.view.stage = Stage::Finished;
                }
                Event::Uninstalled(warning, cleanup) => {
                    self.problem = warning;
                    if cleanup.is_some() {
                        self.exit_cleanup = cleanup;
                    }
                    self.view.stage = Stage::Uninstalled;
                }
                Event::Opened(cleanup) => {
                    if cleanup.is_some() {
                        self.exit_cleanup = cleanup;
                    }
                    self.view.stage = Stage::Closing;
                }
            }
            self.rx = None;
        }
    }
}

impl eframe::App for Setup {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        if let Some((accent, dark)) = self.appearance.poll(ctx) {
            let motion = self.appearance.animations().unwrap_or_else(native::motion);
            self.view.theme = design::Theme::new(accent, dark, motion);
            self.view.theme.apply(ctx);
        }
        self.poll();
        // eframe delivers Close on a later frame. Leave the busy state
        // before requesting it so setup never cancels its own handoff.
        if self.view.stage == Stage::Closing {
            if !ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            return;
        }
        let busy = matches!(
            self.view.stage,
            Stage::Working(_) | Stage::Downloading(_) | Stage::Uninstalling(_)
        );
        if !busy && !self.view.uninstalling {
            self.releases.refresh(ctx, &mut self.view);
        }
        if busy && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        let info = self.problem.map_or("", |p| p.describe(self.view.fr));
        if self.view.info != info {
            self.view.info = info.to_owned();
        }
        let channel = self.view.channel;
        let fr = self.view.fr;
        let action = ui::show(ctx, &mut self.view);
        if !self.view.uninstalling && channel != self.view.channel {
            self.releases.refresh(ctx, &mut self.view);
        }
        if fr != self.view.fr {
            ctx.request_repaint();
        }
        if !busy
            && (matches!(action, Some(Action::Close))
                || ctx.input(|i| i.key_pressed(egui::Key::Escape)))
        {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if self.rx.is_some() {
            return;
        }
        match action {
            Some(Action::Download) => {
                if let Some(release) = self.releases.release() {
                    if kepik_updates::can_in_app_update() && release.is_newer() {
                        self.begin(ctx, Task::Download(release))
                    } else if release.open().is_err() {
                        self.problem = Some(Problem::Download);
                        self.view.stage = Stage::Error;
                    }
                }
            }
            Some(Action::Browse) => {
                if let Some(folder) = rfd::FileDialog::new()
                    .set_title(text::folder_dialog_title(self.view.fr))
                    .pick_folder()
                {
                    self.view.path = choose(folder);
                    self.begin(ctx, Task::Check);
                }
            }
            Some(Action::Apply) => {
                if let Some(mode) = self.mode {
                    self.begin(ctx, Task::Apply(mode, self.view.desktop))
                }
            }
            Some(Action::Uninstall) => self.begin(ctx, Task::Uninstall),
            Some(Action::Launch) => self.begin(ctx, Task::Launch),
            Some(Action::Retry) => {
                if self.view.uninstalling {
                    self.begin(ctx, Task::Uninstall);
                } else {
                    self.releases = Default::default();
                    self.begin(ctx, Task::Check);
                }
            }
            _ => {}
        }
    }
}

fn main() -> eframe::Result {
    let icon = egui::IconData {
        rgba: include_bytes!(concat!(env!("OUT_DIR"), "/mark.rgba")).to_vec(),
        width: 128,
        height: 128,
    };
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_app_id("Kepik.Setup")
            .with_decorations(false)
            .with_resizable(false)
            .with_inner_size([860., 600.])
            .with_icon(icon),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "Kepik Setup",
        options,
        Box::new(|cc| {
            #[cfg(windows)]
            window_corners::apply(cc);
            Ok(Box::new(Setup::new(&cc.egui_ctx)))
        }),
    )
}

#[cfg(test)]
mod discovery_tests;
