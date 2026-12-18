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
mod ui;
include!("files.rs");
include!(concat!(env!("OUT_DIR"), "/package.rs"));

use egui::{Context, ViewportBuilder, ViewportCommand};
use install::Mode;
use std::{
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
    Finished,
    Incomplete,
    Error,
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
    pub nightly: bool,
    pub online: Online,
    pub installed: Option<String>,
    pub theme: design::Theme,
    pub fr: bool,
    pub desktop: bool,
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
    Launch,
    Location,
}
impl Problem {
    fn describe(self, fr: bool) -> &'static str {
        let (en,french)=match self {
            Self::Recovery=>("Recovery needed. Keep the .kepik-setup- folder and restore its previous files before retrying.", "Restauration incomplète. Conservez le dossier .kepik-setup- et récupérez les fichiers de previous."),
            Self::Download=>("Could not verify the download. Your installation is unchanged.","Téléchargement non vérifié. Votre installation reste inchangée."),
            Self::Package=>("Files are missing or could not be verified. Extract Kepik-windows-x64.zip in a new folder. Keep app next to KepikSetup.exe.",
            "Fichiers absents ou non vérifiés. Extrayez Kepik-windows-x64.zip dans un nouveau dossier. Gardez app à côté de KepikSetup.exe."),
            Self::Folder=>("Select a writable local folder without links.","Choisissez un dossier local accessible en écriture, sans lien."),
            Self::Newer=>("A newer version is installed. Use a more recent installer.","Une version plus récente est installée. Utilisez un installeur plus récent."),
            Self::Locked=>("Close Kepik and any other installer, then try again.","Fermez Kepik et tout autre installeur, puis réessayez."),
            Self::Space=>("Free up space on this drive and retry.","Libérez de l’espace sur ce disque et réessayez."),
            Self::Failed=>("Installation interrupted. Check the folder and Windows Security before trying again.","Installation interrompue. Vérifiez le dossier et Sécurité Windows avant de réessayer."),
            Self::Shortcut=>("Kepik is installed. A shortcut could not be created.","Kepik est installé. Un raccourci n’a pas pu être créé."),
            Self::Location=>("Kepik is installed. Select this folder again for future updates.","Kepik est installé. Resélectionnez ce dossier lors des mises à jour."),
            Self::Launch=>("Windows could not open Kepik. Check Windows Security.","Windows n’a pas pu ouvrir Kepik. Consultez Sécurité Windows."),
        };
        if fr {
            french
        } else {
            en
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
}

fn known(path: &Path) -> bool {
    install::check_directory(path).is_ok()
        && (path.join(".kepik-version").is_file() || NAMES.iter().any(|n| path.join(n).is_file()))
}

fn location_file(local: &Path) -> PathBuf {
    local.join("Kepik/Setup/location.txt")
}
fn discover(profile: &Path, local: &Path) -> PathBuf {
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

enum Event {
    Ready(Mode, Option<String>),
    Progress(f32),
    Finished(Option<Problem>),
    Opened,
    Failed(Problem),
}
enum Task {
    Download(kepik_updates::Release),
    Upgrade(String),
    Check,
    Apply(Mode, bool),
    Launch,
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
            Ok(Event::Opened)
        }
        Task::Upgrade(previous) => {
            install::verify_source(&source).map_err(|_| Problem::Package)?;
            install::check_directory(target).map_err(Problem::from_io)?;
            kepik_updates::validate_upgrade(target, &previous).map_err(|_| Problem::Download)?;
            if install::inspect(target).map_err(Problem::from_io)? != Mode::Update {
                return Err(Problem::Folder);
            }
            // Allow the previous window and its paired daemon to finish closing.
            for attempt in 0..=16 {
                match install::apply(&source, target, Mode::Update, &mut progress) {
                    Ok(()) => return Ok(Event::Finished(None)),
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock && attempt < 16 => {
                        std::thread::sleep(std::time::Duration::from_millis(250))
                    }
                    Err(err) => return Err(Problem::from_io(err)),
                }
            }
            Err(Problem::Locked)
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
            Ok(Event::Finished(warning))
        }
        Task::Launch => {
            if install::inspect(target).map_err(Problem::from_io)? != Mode::Current {
                return Err(Problem::Launch);
            }
            std::process::Command::new(target.join(NAMES[0]))
                .current_dir(target)
                .spawn()
                .map_err(|_| Problem::Launch)?;
            Ok(Event::Opened)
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
        let path = native::location()
            .map(|(profile, local)| discover(&profile, &local))
            .unwrap_or_default();
        let mut args = std::env::args_os().skip(1);
        let (path, task) = match (args.next(), args.next(), args.next()) {
            (Some(command), Some(folder), Some(old))
                if command == "--update-existing" && kepik_updates::trusted_build() =>
            {
                (
                    PathBuf::from(folder),
                    Task::Upgrade(old.to_string_lossy().into_owned()),
                )
            }
            (Some(command), Some(folder), _) if command == "--destination" => {
                (PathBuf::from(folder), Task::Check)
            }
            _ => (path, Task::Check),
        };
        let mut app = Self {
            releases: Default::default(),
            view: View {
                nightly: kepik_updates::is_nightly(),
                online: Online::Checking,
                installed: None,
                theme,
                fr: sys_locale::get_locale().is_some_and(|s| s.starts_with("fr")),
                desktop: false,
                path,
                stage: Stage::Checking,
                size_mb: PACKAGE.iter().map(|(len, _)| *len).sum::<u64>() as f32 / 1_000_000.,
                info: String::new(),
            },
            appearance: Default::default(),
            rx: None,
            mode: None,
            problem: None,
        };
        app.begin(ctx, task);
        app
    }

    fn begin(&mut self, ctx: &Context, task: Task) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.problem = None;
        self.mode = None;
        self.view.stage = match task {
            Task::Apply(..) | Task::Upgrade(_) => Stage::Working(0.),
            Task::Download(_) => Stage::Downloading(0.),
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

    fn poll(&mut self, ctx: &Context) {
        while let Some(rx) = &self.rx {
            let event = match rx.try_recv() {
                Ok(e) => e,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => Event::Failed(Problem::Failed),
            };
            match event {
                Event::Progress(p) => {
                    self.view.stage = if matches!(self.view.stage, Stage::Downloading(_)) {
                        Stage::Downloading(p)
                    } else {
                        Stage::Working(p)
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
                Event::Finished(warning) => {
                    self.problem = warning;
                    self.view.stage = Stage::Finished;
                }
                Event::Opened => ctx.send_viewport_cmd(ViewportCommand::Close),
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
        self.poll(ctx);
        let busy = matches!(self.view.stage, Stage::Working(_) | Stage::Downloading(_));
        if !busy {
            self.releases.refresh(ctx, &mut self.view);
        }
        if busy && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        let info = self.problem.map_or("", |p| p.describe(self.view.fr));
        if self.view.info != info {
            self.view.info = info.to_owned();
        }
        let nightly = self.view.nightly;
        let fr = self.view.fr;
        let action = ui::show(ctx, &mut self.view);
        if nightly != self.view.nightly {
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
                    if kepik_updates::trusted_build() && release.ordering().is_gt() {
                        self.begin(ctx, Task::Download(release))
                    } else if release.open().is_err() {
                        self.problem = Some(Problem::Download);
                        self.view.stage = Stage::Error;
                    }
                }
            }
            Some(Action::Browse) => {
                if let Some(folder) = rfd::FileDialog::new()
                    .set_title(if self.view.fr {
                        "Dossier d’installation"
                    } else {
                        "Installation folder"
                    })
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
            Some(Action::Launch) => self.begin(ctx, Task::Launch),
            Some(Action::Retry) => {
                self.releases = Default::default();
                self.begin(ctx, Task::Check)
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
        Box::new(|cc| Ok(Box::new(Setup::new(&cc.egui_ctx)))),
    )
}

#[cfg(test)]
mod discovery_tests;
