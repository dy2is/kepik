use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

static FRENCH: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Language {
    Auto,
    French,
    English,
}

impl Language {
    fn is_french(self, locale: &str) -> bool {
        match self {
            Self::Auto => locale
                .split(['-', '_', '.'])
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("fr")),
            Self::French => true,
            Self::English => false,
        }
    }

    pub(super) fn activate(self) {
        let locale = sys_locale::get_locale().unwrap_or_default();
        FRENCH.store(self.is_french(&locale), Ordering::Relaxed);
    }
}

pub(super) fn translate(label: &'static str) -> &'static str {
    if FRENCH.load(Ordering::Relaxed) {
        french(label)
    } else {
        label
    }
}

fn french(label: &'static str) -> &'static str {
    match label {
        "A decision is pending. Resolve it in the terminal or stop this turn." => "Une décision est en attente. Répondez dans le terminal ou arrêtez la réponse en cours.",
        "A step may call several tools. Applies to new turns until the project closes." => "Une étape peut mobiliser plusieurs outils. La limite s’applique aux prochaines réponses jusqu’à la fermeture du projet.",
        "API key" => "Clé API",
        "Accounts & models" => "Comptes et modèles",
        "Add key" => "Ajouter une clé",
        "All models" => "Tous les modèles",
        "Anthropic API" => "API Anthropic",
        "Appearance" => "Apparence",
        "Apply" => "Appliquer",
        "Ask a question or describe a change…" => "Posez une question ou décrivez une modification…",
        "Authorize a key with your OpenRouter credits" => "Autoriser une clé à utiliser vos crédits OpenRouter",
        "Back" => "Retour",
        "Cached" => "En cache",
        "Can edit files" => "Modification autorisée",
        "Change key" => "Changer de clé",
        "Change model" => "Changer de modèle",
        "ChatGPT plan" => "Abonnement ChatGPT",
        "Check your browser for consent. Waiting for the provider…" => "Confirmez dans le navigateur. En attente du fournisseur…",
        "Choose a connection" => "Choisir une connexion",
        "Choose a model before sending your first message." => "Choisissez un modèle avant d’envoyer votre premier message.",
        "Choose a model" => "Choisir un modèle",
        "Close Kepik?" => "Fermer Kepik ?",
        "Close" => "Fermer",
        "Closing stops active work and discards unsent drafts. Saved conversations stay on this device." => "Fermer Kepik arrête le travail en cours et supprime les brouillons. Les conversations enregistrées restent sur cet appareil.",
        "Coding subscription key" => "Clé d’abonnement pour le code",
        "Collapse sidebar" => "Replier le volet latéral",
        "Compatible API" => "API compatible",
        "Configure a connection in Settings to use a model." => "Configurez une connexion dans les paramètres pour utiliser un modèle.",
        "Configured Chat Completions server" => "Serveur Chat Completions configuré",
        "Connected   ·   View models" => "Connecté   ·   Voir les modèles",
        "Connected   ·   View plan models" => "Connecté   ·   Voir les modèles inclus",
        "Connecting" => "Connexion",
        "Connecting…" => "Connexion…",
        "Connection details" => "Détails de connexion",
        "Conversations" => "Conversations",
        "Copied" => "Copié",
        "Copy" => "Copier",
        "Could not save your desktop preferences." => "Impossible d’enregistrer vos préférences.",
        "Ctrl + Enter to send" => "Envoyer avec Ctrl + Entrée",
        "Ctrl + Enter" => "Ctrl + Entrée",
        "Dark" => "Sombre",
        "Default connection" => "Connexion par défaut",
        "Default" => "Par défaut",
        "Did not receive a new session." => "Aucune nouvelle session reçue.",
        "Disconnect OpenRouter" => "Déconnecter OpenRouter",
        "Disconnected" => "Déconnecté",
        "Dismiss" => "Masquer",
        "Draft" => "Brouillon",
        "Enter a model ID" => "Saisir un identifiant de modèle",
        "Enter" => "Entrée",
        "Exact model ID" => "Identifiant exact du modèle",
        "Failed" => "Échec",
        "File editing is unavailable." => "Modification des fichiers indisponible.",
        "Finish the current turn and clear drafts before changing folders." => "Terminez la réponse en cours et videz les brouillons avant de changer de dossier.",
        "Finish this turn before switching." => "Terminez la réponse en cours avant de changer.",
        "Font unavailable. Using DM Sans." => "Police indisponible. Kepik utilise DM Sans.",
        "Forget local access. Revoke the key in OpenRouter." => "Supprimez l’accès local, puis révoquez la clé dans OpenRouter.",
        "Forget saved key" => "Supprimer la clé enregistrée",
        "Gemini API (text)" => "API Gemini (texte)",
        "Gemini API" => "API Gemini",
        "Incomplete session snapshot." => "Les données de la session sont incomplètes.",
        "Insert a file reference from this project" => "Insérer une référence à un fichier du projet",
        "Keep open" => "Garder ouvert",
        "Keeps your accounts, conversations and step limit." => "Vos comptes, conversations et limite d’étapes seront conservés.",
        "Kepik can read and change files inside this folder without asking for each edit." => "Kepik peut lire et modifier les fichiers de ce dossier sans demander votre accord à chaque modification.",
        "Keyboard shortcuts" => "Raccourcis clavier",
        "Language" => "Langue",
        "Latest" => "Dernier message",
        "Light" => "Clair",
        "Manage ChatGPT usage" => "Gérer l’utilisation de ChatGPT",
        "Maximize" => "Agrandir",
        "Expand editor" => "Agrandir la zone de saisie",
        "Collapse editor" => "Réduire la zone de saisie",
        "Esc" => "Échap",
        "Message…" => "Message…",
        "Minimize" => "Réduire",
        "New conversation" => "Nouvelle conversation",
        "New line" => "Saut de ligne",
        "No conversations match." => "Aucune conversation correspondante.",
        "No matches. Try a shorter name." => "Aucun résultat. Essayez un nom plus court.",
        "No models available." => "Aucun modèle disponible.",
        "No output was supplied." => "Aucune sortie fournie.",
        "No saved conversations in this folder." => "Aucune conversation enregistrée dans ce dossier.",
        "Not executed" => "Non exécuté",
        "Open a folder for Kepik" => "Ouvrir un dossier dans Kepik",
        "Open another folder" => "Ouvrir un autre dossier",
        "Open folder" => "Ouvrir un dossier",
        "Open settings" => "Ouvrir les paramètres",
        "Open your plan in the browser" => "Ouvrir votre abonnement dans le navigateur",
        "OpenAI API" => "API OpenAI",
        "Project access" => "Accès au projet",
        "Project unavailable." => "Projet indisponible.",
        "Project" => "Projet",
        "Receipt" => "Compte rendu",
        "Recent" => "Récents",
        "Reconnect to the project before managing accounts." => "Reconnectez-vous au projet pour gérer vos comptes.",
        "Reconnect" => "Se reconnecter",
        "Reduce motion" => "Réduire les animations",
        "Reference a project file" => "Référencer un fichier du projet",
        "Refused" => "Refusé",
        "Reload" => "Actualiser",
        "Remove access on this device" => "Supprimer l’accès sur cet appareil",
        "Reset preferences" => "Réinitialiser les préférences",
        "Reset zoom" => "Réinitialiser le zoom",
        "Restore" => "Restaurer",
        "Review project access" => "Vérifier les accès au projet",
        "Running" => "En cours",
        "Save key" => "Enregistrer la clé",
        "Saved conversations stay on this device." => "Les conversations enregistrées restent sur cet appareil.",
        "Search conversations" => "Rechercher une conversation",
        "Search models" => "Rechercher un modèle",
        "Search providers" => "Rechercher un fournisseur",
        "Select a file inside the open folder." => "Sélectionnez un fichier dans le dossier ouvert.",
        "Select model" => "Choisir le modèle",
        "Send message   Enter" => "Envoyer le message   Entrée",
        "Send message" => "Envoyer le message",
        "Separate API billing" => "Facturation API distincte",
        "Session was not created." => "La session n’a pas été créée.",
        "Settings" => "Paramètres",
        "Shift + Enter for a new line" => "Maj + Entrée pour aller à la ligne",
        "Shift + Enter" => "Maj + Entrée",
        "Show conversations" => "Afficher les conversations",
        "Sign in with an eligible ChatGPT plan" => "Se connecter avec un abonnement ChatGPT éligible",
        "Sign out of ChatGPT" => "Se déconnecter de ChatGPT",
        "Starts a new conversation and keeps your draft." => "Démarre une nouvelle conversation et conserve votre brouillon.",
        "Steps per turn" => "Étapes par réponse",
        "Stop this turn" => "Arrêter la réponse",
        "Stopped" => "Arrêté",
        "Stopping…" => "Arrêt…",
        "Sub-agent" => "Sous-agent",
        "Succeeded" => "Réussi",
        "System accent" => "Couleur d’accent du système",
        "System" => "Système",
        "Text font" => "Police du texte",
        "Text only" => "Texte uniquement",
        "The daemon reported an error." => "Le service a signalé une erreur.",
        "The selected connection only supports text." => "Cette connexion accepte uniquement du texte.",
        "This session is view-only. Start a new conversation to send a message." => "Cette session est en lecture seule. Démarrez une nouvelle conversation pour envoyer un message.",
        "This session needs review. Open it in the terminal and run /recover before continuing." => "Cette session nécessite une vérification. Ouvrez-la dans le terminal et lancez /recover avant de continuer.",
        "Timed out" => "Délai dépassé",
        "Tools reported by the daemon" => "Outils signalés par le service",
        "Tool" => "Outil",
        "Turn ended without a reason" => "Réponse interrompue sans motif",
        "Turn ended" => "Réponse terminée",
        "Turn limit reached" => "Limite d’étapes atteinte",
        "Untitled conversation" => "Conversation sans titre",
        "Unverified" => "Non vérifié",
        "Updates were lost. Reconnect to load the latest session state." => "Des mises à jour ont été perdues. Reconnectez-vous pour récupérer le dernier état de la session.",
        "Using ChatGPT plan" => "Abonnement ChatGPT actif",
        "Waiting for Kepik" => "En attente de Kepik",
        "Waiting for Kepik…" => "En attente de Kepik…",
        "Waiting for a result" => "En attente du résultat",
        "Working in" => "Dossier de travail",
        "Working" => "En cours",
        "Working…" => "En cours…",
        "Write your next message…" => "Écrivez votre prochain message…",
        "Your Windows profile protects saved keys. If encryption is unavailable, the key stays in memory for this session." => "Votre profil Windows protège les clés enregistrées. Si le chiffrement est indisponible, la clé reste en mémoire pour cette session uniquement.",
        "Zoom in" => "Agrandir",
        "Zoom out" => "Réduire",
        _ => label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_override_wins_over_the_os() {
        for locale in ["fr", "fr-CA", "FR_BE.UTF-8"] {
            assert!(Language::Auto.is_french(locale));
        }
        for locale in ["", "en-FR", "frp"] {
            assert!(!Language::Auto.is_french(locale));
        }
        assert!(!Language::English.is_french("fr-FR"));
        assert!(Language::French.is_french("en-GB"));
        assert_eq!(french("Settings"), "Paramètres");
        assert_eq!(french("Kepik"), "Kepik");
    }
}
