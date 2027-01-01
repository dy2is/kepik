//! Slash-command parsing and classification.

/// Slash commands are intentionally a small, bounded registry. Commands that
/// have a safe attached-session implementation dispatch through the same paths
/// as their keyboard shortcuts; unsupported daemon operations remain explicit.
pub(crate) fn commands() -> &'static [(&'static str, &'static str)] {
    &[
        ("/help", "show this command help"),
        (
            "/clear",
            "clear the visible transcript (local; daemon history unchanged)",
        ),
        ("/focus", "toggle the bounded summary view (local)"),
        ("/details", "toggle successful activity details (local)"),
        ("/thinking", "expand or collapse all reasoning cards"),
        (
            "/theme reload",
            "reload local system colors (no daemon RPC)",
        ),
        ("/theme dark", "select local dark scheme (no daemon RPC)"),
        ("/theme light", "select local light scheme (no daemon RPC)"),
        ("/find", "search the transcript (local)"),
        ("/tasks", "show daemon-projected tasks (local; no RPC)"),
        ("/queue", "show daemon-projected queue (local; no RPC)"),
        (
            "/review",
            "show daemon-projected completion review (local; no RPC)",
        ),
        ("/info", "show bounded local UI diagnostics (no RPC)"),
        ("/quit", "quit the TUI (local)"),
        ("/detach", "detach from the session (local)"),
        ("/new", "create a session and attach to it (daemon-backed)"),
        ("/sessions", "switch sessions or create one (daemon-backed)"),
        ("/resume", "resume or switch sessions (daemon-backed)"),
        ("/usage", "show daemon-reported token totals"),
        (
            "/recover",
            "acknowledge interrupted recovery; /recover call=applied|not_applied|unknown [-- reason] for in-doubt writes (daemon-backed; no replay)",
        ),
        ("/model", "choose the session model (daemon-backed)"),
        ("/effort", "choose reasoning effort for this session (daemon-backed)"),
        ("/agent", "show active agent runtime profile (daemon-backed)"),
        ("/undo", "undo the last conversation turn (daemon-backed)"),
        (
            "/rewind",
            "rewind N conversation turns, default 1 (daemon-backed)",
        ),
        (
            "/fork",
            "fork this session into a new session (daemon-backed)",
        ),
        ("/context", "show the daemon context report (read-only)"),
        (
            "/report",
            "draft a GitHub issue report for this session (Ctrl-O)",
        ),
        (
            "/tools",
            "show active daemon tools and effects posture (daemon-backed)",
        ),
        (
            "/history",
            "show recent conversation turns in this session (daemon-backed)",
        ),
        ("/bell", "on|off terminal bell at turn end + gates (local)"),
        ("/verbosity", "quiet|normal|chatty tool-card detail (local)"),
        ("/settings", "appearance, agent limits and accounts (F2)"),
        ("/connect", "choose a provider for a fresh session"),
    ]
}

/// Commands that open the daemon-projected swarm and reasoning views, and
/// steer a live sub-agent.
///
/// They extend the canonical registry instead of replacing it: the help
/// overlay keeps its own mirrored list, so the canonical registry stays
/// stable while the palette gains the swarm commands.
pub(crate) fn swarm_commands() -> &'static [(&'static str, &'static str)] {
    &[
        (
            "/swarm",
            "open the Swarm inspector (local; daemon-projected sub-agents)",
        ),
        (
            "/reasoning",
            "open the Reasoning / Sources inspector (local; daemon-projected)",
        ),
        (
            "/steer-agent",
            "steer a live sub-agent (daemon-backed): /steer-agent <subagent_id> <message>",
        ),
    ]
}

/// The canonical registry followed by the swarm commands, in a stable order.
pub(crate) fn all_commands() -> impl Iterator<Item = (&'static str, &'static str)> {
    commands()
        .iter()
        .copied()
        .chain(swarm_commands().iter().copied())
}

/// Return commands whose name or description contains the query. Matching is
/// case-insensitive and stable, preserving the registry order for a bounded
/// and predictable help notice.
pub(crate) fn filter_commands(query: &str) -> Vec<(&'static str, &'static str)> {
    let query = query.trim().to_ascii_lowercase();
    all_commands()
        .filter(|(name, description)| {
            query.is_empty()
                || name.to_ascii_lowercase().contains(&query)
                || description.to_ascii_lowercase().contains(&query)
        })
        .collect()
}

/// `/help` is consumed locally when exact or followed by whitespace. Keep the
/// token boundary explicit so `/helper` remains an ordinary daemon prompt.
pub(crate) fn is_help_command(input: &str) -> bool {
    input == "/help"
        || input
            .strip_prefix("/help")
            .is_some_and(|rest| rest.chars().next().is_some_and(char::is_whitespace))
}

/// `/clear` intentionally accepts no arguments. Inputs such as `/clear now`
/// remain ordinary daemon prompts rather than being silently truncated.
pub(crate) fn is_clear_command(input: &str) -> bool {
    input == "/clear"
}

/// `/focus` is intentionally exact: arguments remain ordinary daemon prompts.
pub(crate) fn is_focus_command(input: &str) -> bool {
    input == "/focus"
}

/// `/thinking` is intentionally exact: arguments remain ordinary daemon prompts.
pub(crate) fn is_thinking_command(input: &str) -> bool {
    input == "/thinking"
}

/// `/details` is intentionally exact: arguments remain ordinary daemon prompts.
pub(crate) fn is_details_command(input: &str) -> bool {
    input == "/details"
}

/// `/report` runs the same action as Ctrl-O: the daemon builds the draft and
/// this client presents its URL. Like `/help`, the command is consumed when
/// exact or followed by whitespace, so `/reporter` remains an ordinary daemon
/// prompt rather than an alias.
pub(crate) fn is_report_command(input: &str) -> bool {
    input == "/report"
        || input
            .strip_prefix("/report")
            .is_some_and(|rest| rest.chars().next().is_some_and(char::is_whitespace))
}

/// `/swarm` opens the Swarm inspector tab. It is intentionally exact:
/// it takes no arguments.
pub fn is_swarm_command(input: &str) -> bool {
    input == "/swarm"
}

/// `/reasoning` opens the Reasoning / Sources inspector tab. It is
/// intentionally exact: arguments remain ordinary daemon prompts.
pub fn is_reasoning_command(input: &str) -> bool {
    input == "/reasoning"
}

/// Usage line shown when `/steer-agent` is missing its arguments.
pub const STEER_AGENT_USAGE: &str = "usage: /steer-agent <subagent_id> <message>";

/// Parsed action for `/steer-agent`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SteerAgentCommand {
    /// The input is not a `/steer-agent` command at all.
    NotCommand,
    /// The command was recognized but its arguments are unusable. The caller
    /// shows [`STEER_AGENT_USAGE`].
    Usage,
    /// A well-formed steering request for one sub-agent.
    Steer {
        /// The target sub-agent's swarm handle.
        subagent_id: String,
        /// The message to queue for that sub-agent.
        message: String,
    },
}

/// Parse `/steer-agent <subagent_id> <message>`.
///
/// The sub-agent id is the first token; the message is the rest of the line
/// with its surrounding whitespace trimmed and its internal spacing kept. A
/// missing id, a missing message, or a whitespace-only message is a usage
/// error rather than a steer, and a longer command name such as
/// `/steer-agentx` is not this command at all.
pub fn steer_agent_command(input: &str) -> SteerAgentCommand {
    let Some(rest) = input.strip_prefix("/steer-agent") else {
        return SteerAgentCommand::NotCommand;
    };
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return SteerAgentCommand::NotCommand;
    }
    let Some((subagent_id, message)) = rest.trim_start().split_once(char::is_whitespace) else {
        return SteerAgentCommand::Usage;
    };
    let message = message.trim();
    if message.is_empty() {
        return SteerAgentCommand::Usage;
    }
    SteerAgentCommand::Steer {
        subagent_id: subagent_id.to_owned(),
        message: message.to_owned(),
    }
}

/// The command palette's visible command names for `query`, in ranked order.
///
/// This mirrors the palette island exactly, so a caller (or a test) sees the
/// same deterministic view the user sees.
pub fn palette_visible_names(query: &str) -> Vec<&'static str> {
    crate::palette::visible_names(query)
}

/// Parsed action for `/bell`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BellCommand {
    /// Bare `/bell` or `/bell [unrecognized]` reports the current setting.
    Report,
    /// `/bell on|off` sets it.
    Set(bool),
}

/// `/bell` reports or configures the terminal recall bell.
/// Leading token must be exact; whitespace separates arguments.
pub(crate) fn bell_command(input: &str) -> Option<BellCommand> {
    if input == "/bell" {
        return Some(BellCommand::Report);
    }
    let rest = input.strip_prefix("/bell")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let arg = rest.trim();
    if arg.eq_ignore_ascii_case("on") {
        Some(BellCommand::Set(true))
    } else if arg.eq_ignore_ascii_case("off") {
        Some(BellCommand::Set(false))
    } else {
        Some(BellCommand::Report)
    }
}

/// Parsed action for `/verbosity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VerbosityCommand {
    /// Bare `/verbosity` or unrecognized level reports current setting + hint.
    Report,
    /// `/verbosity quiet|normal|chatty` sets the active level.
    Set(crate::prefs::Verbosity),
}

/// `/verbosity` reports or configures the tool card detail dial.
/// Leading token must be exact; whitespace separates arguments.
pub(crate) fn verbosity_command(input: &str) -> Option<VerbosityCommand> {
    if input == "/verbosity" {
        return Some(VerbosityCommand::Report);
    }
    let rest = input.strip_prefix("/verbosity")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let arg = rest.trim();
    if arg.eq_ignore_ascii_case("quiet") {
        Some(VerbosityCommand::Set(crate::prefs::Verbosity::Quiet))
    } else if arg.eq_ignore_ascii_case("normal") {
        Some(VerbosityCommand::Set(crate::prefs::Verbosity::Normal))
    } else if arg.eq_ignore_ascii_case("chatty") {
        Some(VerbosityCommand::Set(crate::prefs::Verbosity::Chatty))
    } else {
        Some(VerbosityCommand::Report)
    }
}

/// Parsed action for `/motion`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MotionCommand {
    /// Bare `/motion` or `/motion [unrecognized]` reports the current setting.
    Report,
    /// `/motion on|off` sets the persisted reduced-motion preference.
    Set(bool),
}

/// `/motion` reports or configures the persisted reduced-motion preference.
/// Leading token must be exact; whitespace separates arguments. The
/// `KEPIK_TUI_REDUCED_MOTION=1` environment gate always wins at launch.
pub(crate) fn motion_command(input: &str) -> Option<MotionCommand> {
    if input == "/motion" {
        return Some(MotionCommand::Report);
    }
    let rest = input.strip_prefix("/motion")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let arg = rest.trim();
    if arg.eq_ignore_ascii_case("on") {
        Some(MotionCommand::Set(true))
    } else if arg.eq_ignore_ascii_case("off") {
        Some(MotionCommand::Set(false))
    } else {
        Some(MotionCommand::Report)
    }
}

/// Parsed action for daemon-backed slash commands (`/undo`, `/rewind`, `/fork`,
/// `/tools`, `/history`, `/agent`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DaemonSlashCommand {
    Undo,
    Rewind { turns: u64 },
    Fork,
    Tools,
    History { limit: u64 },
    Agent,
}

/// Parse daemon-backed slash commands with explicit token boundaries.
pub(crate) fn daemon_slash_command(input: &str) -> Option<DaemonSlashCommand> {
    match input {
        "/undo" => Some(DaemonSlashCommand::Undo),
        "/fork" => Some(DaemonSlashCommand::Fork),
        "/tools" => Some(DaemonSlashCommand::Tools),
        "/agent" => Some(DaemonSlashCommand::Agent),
        "/rewind" => Some(DaemonSlashCommand::Rewind { turns: 1 }),
        "/history" => Some(DaemonSlashCommand::History { limit: 20 }),
        _ => {
            if let Some(rest) = input.strip_prefix("/rewind") {
                if !rest.starts_with(char::is_whitespace) {
                    return None;
                }
                let turns = rest.trim().parse::<u64>().ok().filter(|n| *n >= 1)?;
                return Some(DaemonSlashCommand::Rewind { turns });
            }
            if let Some(rest) = input.strip_prefix("/history") {
                if !rest.starts_with(char::is_whitespace) {
                    return None;
                }
                let limit = rest.trim().parse::<u64>().ok().filter(|n| *n >= 1)?;
                return Some(DaemonSlashCommand::History {
                    limit: limit.min(200),
                });
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::Verbosity;

    #[test]
    fn bell_command_parses_on_off_and_reports() {
        assert_eq!(bell_command("/bell"), Some(BellCommand::Report));
        assert_eq!(bell_command("/bell on"), Some(BellCommand::Set(true)));
        assert_eq!(bell_command("/bell off"), Some(BellCommand::Set(false)));
        assert_eq!(bell_command("/bell ON"), Some(BellCommand::Set(true)));
        assert_eq!(bell_command("/bell OFF"), Some(BellCommand::Set(false)));
        assert_eq!(bell_command("/bell unknown"), Some(BellCommand::Report));
        assert_eq!(bell_command("/bellon"), None);
        assert_eq!(bell_command("/notbell"), None);
    }

    #[test]
    fn verbosity_command_parses_levels_and_reports() {
        assert_eq!(
            verbosity_command("/verbosity"),
            Some(VerbosityCommand::Report)
        );
        assert_eq!(
            verbosity_command("/verbosity quiet"),
            Some(VerbosityCommand::Set(Verbosity::Quiet))
        );
        assert_eq!(
            verbosity_command("/verbosity normal"),
            Some(VerbosityCommand::Set(Verbosity::Normal))
        );
        assert_eq!(
            verbosity_command("/verbosity chatty"),
            Some(VerbosityCommand::Set(Verbosity::Chatty))
        );
        assert_eq!(
            verbosity_command("/verbosity CHATTY"),
            Some(VerbosityCommand::Set(Verbosity::Chatty))
        );
        assert_eq!(
            verbosity_command("/verbosity loud"),
            Some(VerbosityCommand::Report)
        );
        assert_eq!(verbosity_command("/verbosityquiet"), None);
        assert_eq!(verbosity_command("/other"), None);
    }

    #[test]
    fn command_boundaries_reject_empty_and_quoted_arguments() {
        // Exact local aliases stay exact: an empty argument or a quoted token
        // must not silently execute a command whose spelling was not entered.
        assert_eq!(bell_command("/bell "), Some(BellCommand::Report));
        assert_eq!(bell_command("/bell \"on\""), Some(BellCommand::Report));
        assert_eq!(
            verbosity_command("/verbosity "),
            Some(VerbosityCommand::Report)
        );
        assert_eq!(
            verbosity_command("/verbosity \"quiet\""),
            Some(VerbosityCommand::Report)
        );
        assert_eq!(motion_command("/motion "), Some(MotionCommand::Report));
        assert_eq!(
            motion_command("/motion \"off\""),
            Some(MotionCommand::Report)
        );

        // Prefixes remain ordinary prompt text rather than command aliases.
        assert_eq!(bell_command("/bellows on"), None);
        assert_eq!(verbosity_command("/verbosity-now"), None);
        assert_eq!(motion_command("/motionless off"), None);
    }

    #[test]
    fn report_command_is_registered_and_keeps_an_exact_token_boundary() {
        let description = commands()
            .iter()
            .find(|(name, _)| *name == "/report")
            .map(|(_, description)| *description)
            .expect("/report must be registered");
        // The registry names the shortcut it replaces, so help cannot drift
        // from the chord that already exists.
        assert!(
            description.contains("GitHub issue")
                && description.contains(crate::report::REPORT_KEY_LABEL),
            "the description must name the action and its chord: {description}"
        );

        assert!(is_report_command("/report"));
        // `/report` followed by whitespace is the command; the arguments are
        // ignored because the action takes none.
        assert!(is_report_command("/report "));
        assert!(is_report_command("/report now"));

        // Longer tokens remain ordinary daemon prompts, never aliases.
        for prompt in [
            "/reporter",
            "/reports",
            "/reporting",
            "/reportx",
            "/report-now",
        ] {
            assert!(
                !is_report_command(prompt),
                "{prompt} must stay an ordinary daemon prompt"
            );
        }
    }

    #[test]
    fn the_palette_lists_the_report_command_from_the_registry() {
        // The palette is built from `all_commands()`; no special-casing adds
        // `/report`, and the whole-registry query must contain it.
        let names = palette_visible_names("");
        assert!(names.contains(&"/report"), "{names:?}");
        // A prefix query ranks the command first.
        let names = palette_visible_names("report");
        assert_eq!(names.first(), Some(&"/report"), "{names:?}");
    }

    #[test]
    fn command_help_filter_is_stable_for_empty_and_quoted_queries() {
        let all = filter_commands("");
        assert!(all.iter().copied().eq(all_commands()));
        assert_eq!(filter_commands("   "), all);
        assert!(filter_commands("\"help me\"").is_empty());
        assert!(filter_commands("not-a-command").is_empty());
    }

    #[test]
    fn registry_entries_are_bounded_unique_and_display_safe() {
        let entries: Vec<_> = all_commands().collect();
        assert!(!entries.is_empty());
        // The registry is advertised as bounded; keep it small enough that the
        // palette and the text help notice stay readable.
        assert!(
            entries.len() <= 64,
            "registry grew unbounded: {}",
            entries.len()
        );
        let mut seen = std::collections::BTreeSet::new();
        for (name, description) in entries {
            assert!(
                name.starts_with('/'),
                "command must start with '/': {name:?}"
            );
            assert!(
                !name.ends_with(char::is_whitespace),
                "command name has trailing whitespace: {name:?}"
            );
            assert!(
                !name.chars().any(char::is_control),
                "command name has a control character: {name:?}"
            );
            assert!(!description.is_empty(), "empty description for {name}");
            assert!(
                !description.chars().any(char::is_control),
                "control character in the description for {name}"
            );
            assert!(seen.insert(name), "duplicate command name {name}");
        }
    }

    #[test]
    fn parameterized_help_text_names_every_accepted_level() {
        let description = |name: &str| {
            commands()
                .iter()
                .find(|(entry, _)| *entry == name)
                .map(|(_, description)| *description)
                .unwrap_or_else(|| panic!("{name} is not registered"))
        };

        // Each description advertises the levels its parser actually accepts, so
        // help text and dispatch cannot drift apart silently.
        assert!(description("/bell").contains("on|off"));
        assert_eq!(bell_command("/bell on"), Some(BellCommand::Set(true)));
        assert_eq!(bell_command("/bell off"), Some(BellCommand::Set(false)));

        assert!(description("/verbosity").contains("quiet|normal|chatty"));
        for (level, expected) in [
            ("quiet", Verbosity::Quiet),
            ("normal", Verbosity::Normal),
            ("chatty", Verbosity::Chatty),
        ] {
            assert_eq!(
                verbosity_command(&format!("/verbosity {level}")),
                Some(VerbosityCommand::Set(expected))
            );
        }
    }

    #[test]
    fn daemon_slash_commands_parse_exact_and_parameterized_forms() {
        assert_eq!(
            daemon_slash_command("/undo"),
            Some(DaemonSlashCommand::Undo)
        );
        assert_eq!(
            daemon_slash_command("/fork"),
            Some(DaemonSlashCommand::Fork)
        );
        assert_eq!(
            daemon_slash_command("/tools"),
            Some(DaemonSlashCommand::Tools)
        );
        assert_eq!(
            daemon_slash_command("/agent"),
            Some(DaemonSlashCommand::Agent)
        );
        assert_eq!(
            daemon_slash_command("/rewind"),
            Some(DaemonSlashCommand::Rewind { turns: 1 })
        );
        assert_eq!(
            daemon_slash_command("/rewind 3"),
            Some(DaemonSlashCommand::Rewind { turns: 3 })
        );
        assert_eq!(daemon_slash_command("/rewind 0"), None);
        assert_eq!(daemon_slash_command("/rewind abc"), None);
        assert_eq!(daemon_slash_command("/rewinder"), None);
        assert_eq!(
            daemon_slash_command("/history"),
            Some(DaemonSlashCommand::History { limit: 20 })
        );
        assert_eq!(
            daemon_slash_command("/history 10"),
            Some(DaemonSlashCommand::History { limit: 10 })
        );
        assert_eq!(daemon_slash_command("/history 0"), None);
        assert_eq!(daemon_slash_command("/undo now"), None);
        assert_eq!(daemon_slash_command("/agentive"), None);
    }
}
