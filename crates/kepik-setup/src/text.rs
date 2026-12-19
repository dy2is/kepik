//! Localized English and French copy for Kepik Setup.
use kepik_updates::ReleaseChannel;

pub fn tr(fr: bool, english: &'static str, french: &'static str) -> &'static str {
    if fr {
        french
    } else {
        english
    }
}

pub fn window_minimize(fr: bool) -> &'static str {
    tr(fr, "Minimize", "Réduire")
}

pub fn window_close(fr: bool) -> &'static str {
    tr(fr, "Close", "Fermer")
}

pub fn cancel(fr: bool) -> &'static str {
    tr(fr, "Cancel", "Annuler")
}

pub fn fonts_and_icons(fr: bool) -> &'static str {
    tr(fr, "Fonts and icons", "Polices et icônes")
}

pub fn folder_dialog_title(fr: bool) -> &'static str {
    tr(fr, "Installation folder", "Dossier d’installation")
}

pub fn folder_choose(fr: bool) -> &'static str {
    tr(fr, "Choose a folder", "Choisir un dossier")
}

pub fn desktop_shortcut(fr: bool) -> &'static str {
    tr(
        fr,
        "Create a desktop shortcut",
        "Créer un raccourci sur le Bureau",
    )
}

pub fn github_releases(fr: bool) -> &'static str {
    tr(fr, "GitHub releases", "Versions GitHub")
}

pub fn channel_options(fr: bool) -> [(ReleaseChannel, &'static str, &'static str); 3] {
    [
        (
            ReleaseChannel::Stable,
            "Stable",
            tr(fr, "Stable releases", "Versions stables"),
        ),
        (
            ReleaseChannel::Preview,
            "Preview",
            tr(fr, "Preview builds", "Versions preview"),
        ),
        (
            ReleaseChannel::Nightly,
            "Nightly",
            tr(fr, "Nightly builds", "Versions de développement"),
        ),
    ]
}

pub fn checking_github(fr: bool) -> &'static str {
    tr(fr, "Checking GitHub…", "Recherche sur GitHub…")
}

pub fn offline_github(fr: bool) -> &'static str {
    tr(
        fr,
        "Offline. GitHub is unavailable.",
        "Hors ligne. GitHub est inaccessible.",
    )
}

pub fn unknown_online(fr: bool) -> &'static str {
    tr(
        fr,
        "Couldn’t check the online version.",
        "Impossible de vérifier la version en ligne.",
    )
}

pub fn missing_release(fr: bool) -> &'static str {
    tr(
        fr,
        "No releases in this channel yet.",
        "Aucune version publiée pour ce canal.",
    )
}

pub fn latest_release(fr: bool) -> &'static str {
    tr(fr, "Latest release", "Dernière version")
}

pub fn local_newer_than(fr: bool) -> &'static str {
    tr(
        fr,
        "Local package is newer than",
        "Version locale plus récente que",
    )
}

pub fn get_older_stable(fr: bool) -> &'static str {
    tr(
        fr,
        "Get older stable",
        "Obtenir la version stable antérieure",
    )
}

pub fn get_release(fr: bool) -> &'static str {
    tr(fr, "Get", "Obtenir")
}

pub fn open_older_stable_tip(fr: bool) -> &'static str {
    tr(
        fr,
        "Open this older stable release on GitHub",
        "Voir cette ancienne version stable sur GitHub",
    )
}

pub fn get_release_tip(fr: bool) -> &'static str {
    tr(
        fr,
        "Get this release on GitHub",
        "Obtenir cette version sur GitHub",
    )
}

pub fn preserved_user_data(fr: bool) -> &'static str {
    tr(
        fr,
        "User sessions and settings in ~/.kepik are preserved.",
        "Vos sessions et réglages dans ~/.kepik sont conservés.",
    )
}

pub fn uninstall_badge(fr: bool) -> &'static str {
    tr(fr, "Uninstall Kepik", "Désinstaller Kepik")
}

pub fn uninstall_confirm_heading(fr: bool) -> (&'static str, &'static str) {
    (
        tr(fr, "Uninstall Kepik?", "Désinstaller Kepik ?"),
        tr(
            fr,
            "Remove Kepik’s application files, shortcuts, and PATH entry from your Windows account.",
            "Supprime les fichiers de l’application Kepik, les raccourcis et l’entrée PATH de votre compte Windows.",
        ),
    )
}

pub fn uninstall_working_heading(fr: bool) -> (&'static str, &'static str) {
    (
        tr(fr, "Uninstalling Kepik", "Désinstallation de Kepik"),
        tr(
            fr,
            "Keep this window open until uninstall finishes.",
            "Gardez cette fenêtre ouverte jusqu’à la fin de la désinstallation.",
        ),
    )
}

pub fn uninstall_done_heading(fr: bool) -> (&'static str, &'static str) {
    (
        tr(fr, "Kepik was uninstalled", "Kepik a été désinstallé"),
        tr(
            fr,
            "Application files, shortcuts, and PATH entry were removed. Your sessions and settings in ~/.kepik remain intact.",
            "Les fichiers, raccourcis et l’entrée PATH ont été supprimés. Vos sessions et réglages dans ~/.kepik sont conservés.",
        ),
    )
}

pub fn uninstall_button(fr: bool) -> &'static str {
    tr(fr, "Uninstall", "Désinstaller")
}

pub fn uninstall_progress(fr: bool) -> &'static str {
    tr(
        fr,
        "Uninstall progress",
        "Progression de la désinstallation",
    )
}
