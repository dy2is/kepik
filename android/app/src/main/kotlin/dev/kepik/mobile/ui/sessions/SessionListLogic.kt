package dev.kepik.mobile.ui.sessions

import dev.kepik.mobile.data.SessionSummary
import dev.kepik.mobile.ui.session.sessionLocalized

/**
 * Pure list-shaping logic for the sessions screen.
 *
 * Everything here is deterministic and free of Android/Compose dependencies so it can be
 * covered by JVM unit tests. The wire carries no timestamps, so ordering is by
 * [SessionSummary.lastEventN] and activity is described by the event count, never by an
 * invented clock.
 */

/** One project (a distinct `cwd`) with its sessions, newest first. */
data class ProjectGroup(
    val project: String,
    val cwd: String,
    val sessions: List<SessionSummary>,
) {
    val latestEventN: Long
        get() = sessions.maxOfOrNull { it.lastEventN } ?: 0L
}

private val Hex32 = Regex("^[0-9a-f]{32}$", RegexOption.IGNORE_CASE)

/**
 * True when [cwd] is a private managed conversation space allocated by Kepik
 * Desktop (`.../Kepik/Conversations/<32hex>`) or Daemon (`.../conversations/<32hex>`).
 */
fun isManagedConversationPath(cwd: String?): Boolean {
    val trimmed = cwd?.trim()?.trimEnd('/', '\\').orEmpty()
    if (trimmed.isEmpty()) return true
    val parts = trimmed.replace('\\', '/').split('/').filter { it.isNotEmpty() }
    if (parts.size < 2) return false
    val leaf = parts.last()
    val parent = parts[parts.size - 2]
    return parent.equals("conversations", ignoreCase = true) && Hex32.matches(leaf)
}

/**
 * The project name is the last path segment of `cwd`. Handles POSIX and Windows separators
 * and trailing separators. Managed conversation spaces and blank paths return an empty or
 * clean label depending on caller.
 */
fun projectName(cwd: String): String {
    val trimmed = cwd.trim().trimEnd('/', '\\')
    if (trimmed.isEmpty()) return ""
    if (isManagedConversationPath(trimmed)) return ""
    val segment = trimmed.substringAfterLast('/').substringAfterLast('\\')
    return segment.trim()
}

/**
 * Groups sessions by `cwd`, pinned sessions first and newest activity first inside each
 * group and between groups. The full path stays on [ProjectGroup.cwd] so the UI can show it
 * as the subtitle.
 */
fun groupSessionsByProject(
    sessions: List<SessionSummary>,
    pinnedIds: Set<String> = emptySet(),
): List<ProjectGroup> {
    val itemComparator =
        compareByDescending<SessionSummary> { it.sessionId in pinnedIds }
            .then(sessionRecencyComparator)
    return sessions
        .groupBy { it.cwd }
        .map { (cwd, group) ->
            ProjectGroup(
                project = projectName(cwd),
                cwd = cwd,
                sessions = group.sortedWith(itemComparator),
            )
        }
        .sortedWith(
            compareByDescending<ProjectGroup> { group ->
                group.sessions.any { it.sessionId in pinnedIds }
            }
                .thenByDescending { it.latestEventN }
                .thenBy { it.project.lowercase() }
                .thenBy { it.cwd },
        )
}

/** Sorts [sessions] with pinned items first, preserving recency within each bucket. */
fun sortWithPinnedFirst(
    sessions: List<SessionSummary>,
    pinnedIds: Set<String>,
): List<SessionSummary> =
    sessions.sortedWith(
        compareByDescending<SessionSummary> { it.sessionId in pinnedIds }
            .then(sessionRecencyComparator),
    )

/** Distinct non-blank explicit project `cwd`s (excluding private managed spaces) sorted by most recent activity. */
fun knownProjects(sessions: List<SessionSummary>): List<String> =
    sessions
        .filter { !it.managedSpace && it.cwd.isNotBlank() && !isManagedConversationPath(it.cwd) }
        .groupBy { it.cwd }
        .entries
        .sortedWith(
            compareByDescending<Map.Entry<String, List<SessionSummary>>> { entry ->
                entry.value.maxOfOrNull { it.lastEventN } ?: 0L
            }
                .thenBy { projectName(it.key).lowercase() }
                .thenBy { it.key },
        )
        .map { it.key }

/** Applies optional project `cwd` filter, `runningOnly` filter, and search query together. */
fun applySessionFilters(
    sessions: List<SessionSummary>,
    query: String = "",
    projectCwd: String? = null,
    runningOnly: Boolean = false,
): List<SessionSummary> {
    val byProject =
        if (projectCwd.isNullOrBlank()) sessions
        else sessions.filter { it.cwd == projectCwd }
    val byRunning =
        if (!runningOnly) byProject
        else byProject.filter { it.running }
    return filterSessions(byRunning, query)
}

/** Newest activity first; the title breaks ties so the order is stable. */
val sessionRecencyComparator: Comparator<SessionSummary> =
    compareByDescending<SessionSummary> { it.lastEventN }
        .thenByDescending { it.title.lowercase() }
        .thenBy { it.sessionId }

/** Case-insensitive search over the displayed title, project name, and model. */
fun filterSessions(sessions: List<SessionSummary>, query: String): List<SessionSummary> {
    val needle = query.trim()
    if (needle.isEmpty()) return sessions
    return sessions.filter { session ->
        sessionDisplayTitle(session).contains(needle, ignoreCase = true) ||
            projectName(session.cwd).contains(needle, ignoreCase = true) ||
            session.model.contains(needle, ignoreCase = true)
    }
}

/** The daemon uses the session id as the title until it can derive one from the first message. */
private val SessionIdTitle = Regex("^s(ess)?_[0-9a-f]{16,}$", RegexOption.IGNORE_CASE)

fun isSessionIdTitle(title: String): Boolean = SessionIdTitle.matches(title.trim())

private fun isUntitled(session: SessionSummary): Boolean =
    session.title.isBlank() || isSessionIdTitle(session.title)

private fun untitledLabel(): String = sessionLocalized("Untitled session", "Conversation sans titre")

/** The session title, or a readable placeholder when the daemon only has an id. */
fun sessionDisplayTitle(session: SessionSummary): String =
    if (isUntitled(session)) untitledLabel() else session.title.trim()

/**
 * The row's second line. A titled session shows its model; an untitled one also names the
 * project so two placeholders remain scannable. When [disambiguate] is true (or the row is
 * untitled) a compact `#<first 6 of the id>` is appended; the full hex is never shown.
 */
fun sessionSecondaryLine(
    session: SessionSummary,
    project: String = projectName(session.cwd),
    disambiguate: Boolean = false,
): String {
    val model = session.model.trim().ifBlank { sessionLocalized("unknown model", "modèle inconnu") }
    val untitled = isUntitled(session)
    val base =
        if (untitled) {
            listOf(project.trim(), model).filter { it.isNotEmpty() }.joinToString(" · ")
        } else {
            model
        }
    return if (untitled || disambiguate) {
        "$base · #${shortSessionId(session.sessionId).take(6)}"
    } else {
        base
    }
}

/** Session ids whose displayed title collides with at least one other session. */
fun duplicateTitleSessionIds(sessions: List<SessionSummary>): Set<String> =
    sessions
        .groupBy { sessionDisplayTitle(it).lowercase() }
        .values
        .filter { it.size > 1 }
        .flatten()
        .mapTo(mutableSetOf()) { it.sessionId }

/** Last 8 characters of the id (without the `s_` prefix) for compact fallbacks. */
fun shortSessionId(sessionId: String): String {
    val id = sessionId.trim()
    if (id.isEmpty()) return untitledLabel()
    val tail = id.removePrefix("sess_").removePrefix("s_")
    if (tail.isBlank()) return untitledLabel()
    return if (tail.length <= 8) tail else tail.take(8)
}

/**
 * A path with a middle omission, preserving the two distinguishing segments.
 * `\\?\C:\Users\Alex\Documents\Projects\relay-hub` becomes `…\Projects\relay-hub`.
 * The full path stays available through the row's accessibility label.
 */
fun compactPath(cwd: String): String {
    val cleaned = cwd.trim().removePrefix("\\\\?\\")
    if (cleaned.isEmpty()) return ""
    val separator = if (cleaned.contains('\\')) '\\' else '/'
    val segments = cleaned.split(separator).filter { it.isNotEmpty() }
    if (segments.size <= 3) return cleaned
    val tail = segments.takeLast(2).joinToString(separator.toString())
    return "…$separator$tail"
}

/**
 * Human label for the last activity. There is no timestamp on the wire, so this reports the
 * event count rather than a fabricated relative time.
 */
fun lastActivityLabel(lastEventN: Long): String =
    when {
        lastEventN <= 0L -> sessionLocalized("no activity", "aucune activité")
        lastEventN == 1L -> sessionLocalized("1 event", "1 événement")
        else -> sessionLocalized("$lastEventN events", "$lastEventN événements")
    }
