package dev.kepik.mobile.ui.sessions

import dev.kepik.mobile.data.SessionSummary
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionListLogicTest {

  private fun session(
    id: String,
    cwd: String = "/home/alex/code/kepik",
    title: String = "Fix the daemon",
    model: String = "gpt-5.2-codex",
    running: Boolean = false,
    lastEventN: Long = 1L,
  ) = SessionSummary(
    sessionId = id,
    cwd = cwd,
    title = title,
    model = model,
    running = running,
    lastEventN = lastEventN,
  )

  @Test
  fun `project name is the last posix segment`() {
    assertEquals("kepik", projectName("/home/alex/code/kepik"))
    assertEquals("kepik", projectName("/home/alex/code/kepik/"))
    assertEquals("crates", projectName("/home/alex/code/kepik/crates"))
  }

  @Test
  fun `project name is the last windows segment`() {
    assertEquals("kepik", projectName("C:\\Users\\Alex\\Documents\\Projects\\kepik"))
    assertEquals("kepik", projectName("C:\\Users\\Alex\\Documents\\Projects\\kepik\\"))
    assertEquals("kepik-android", projectName("C:/Users/Alex/Projects/kepik-android"))
  }

  @Test
  fun `project name falls back for blank paths`() {
    assertEquals("Unknown project", projectName(""))
    assertEquals("Unknown project", projectName("   "))
    assertEquals("Unknown project", projectName("/"))
  }

  @Test
  fun `groups sessions by cwd and sorts by most recent activity`() {
    val groups =
      groupSessionsByProject(
        listOf(
          session("s_1", cwd = "/code/kepik", title = "Older", lastEventN = 10),
          session("s_2", cwd = "/code/kepik", title = "Newest", lastEventN = 90),
          session("s_3", cwd = "/code/other", title = "Other", lastEventN = 50),
        )
      )

    assertEquals(listOf("kepik", "other"), groups.map { it.project })
    assertEquals(listOf("Newest", "Older"), groups.first().sessions.map { it.title })
    assertEquals(90L, groups.first().latestEventN)
  }

  @Test
  fun `same project name in different paths stays separate`() {
    val groups =
      groupSessionsByProject(
        listOf(
          session("s_1", cwd = "/work/kepik", lastEventN = 1),
          session("s_2", cwd = "/play/kepik", lastEventN = 2),
        )
      )

    assertEquals(2, groups.size)
    assertEquals(listOf("/play/kepik", "/work/kepik"), groups.map { it.cwd })
    assertEquals(listOf("kepik", "kepik"), groups.map { it.project })
  }

  @Test
  fun `search matches title project and model ignoring case`() {
    val sessions =
      listOf(
        session("s_1", cwd = "/code/kepik", title = "Wire the composer", model = "claude-sonnet"),
        session("s_2", cwd = "/code/kepik-android", title = "Theme pass", model = "gpt-5.2-codex"),
        session("s_3", cwd = "/code/notes", title = "Unrelated", model = "o4-mini"),
      )

    assertEquals(listOf("s_1"), filterSessions(sessions, "COMPOSER").map { it.sessionId })
    assertEquals(listOf("s_2"), filterSessions(sessions, "android").map { it.sessionId })
    assertEquals(listOf("s_2"), filterSessions(sessions, "GPT").map { it.sessionId })
    assertEquals(3, filterSessions(sessions, "  ").size)
  }

  @Test
  fun `search finds the readable placeholder for untitled sessions`() {
    val sessions =
      listOf(
        session("s_afd0f8a194034f66857e226701d3fd10", title = "s_afd0f8a194034f66857e226701d3fd10"),
        session("s_2", title = "Theme pass"),
      )

    assertEquals(
      listOf("s_afd0f8a194034f66857e226701d3fd10"),
      filterSessions(sessions, "untitled").map { it.sessionId },
    )
  }

  @Test
  fun `search never mutates or reorders the input`() {
    val sessions =
      listOf(
        session("s_1", title = "Alpha", lastEventN = 1),
        session("s_2", title = "Alpha too", lastEventN = 9),
      )

    assertEquals(listOf("s_1", "s_2"), filterSessions(sessions, "alpha").map { it.sessionId })
  }

  @Test
  fun `display title uses a readable placeholder for an id-shaped title`() {
    assertEquals("Fix the daemon", sessionDisplayTitle(session("s_123", title = "Fix the daemon")))
    assertEquals("Untitled session", sessionDisplayTitle(session("s_abcdef123456", title = "  ")))
    assertEquals("Untitled session", sessionDisplayTitle(session("s_", title = "")))
  }

  @Test
  fun `display title does not repeat the raw session id`() {
    assertEquals(
      "Untitled session",
      sessionDisplayTitle(
        session("s_afd0f8a194034f66857e226701d3fd10", title = "s_afd0f8a194034f66857e226701d3fd10")
      ),
    )
    assertEquals(
      "Untitled session",
      sessionDisplayTitle(
        session("sess_564642ee8ec1416882a422f61f5c67e6", title = "sess_564642ee8ec1416882a422f61f5c67e6")
      ),
    )
  }

  @Test
  fun `id shaped titles are detected only when they are ids`() {
    assertTrue(isSessionIdTitle("s_afd0f8a194034f66857e226701d3fd10"))
    assertTrue(isSessionIdTitle("sess_564642ee8ec1416882a422f61f5c67e6"))
    assertFalse(isSessionIdTitle("Fix the s_afd0f8a194034f66857e226701d3fd10 title"))
    assertFalse(isSessionIdTitle("Release train"))
    assertFalse(isSessionIdTitle("s_short"))
  }

  @Test
  fun `untitled rows keep the project and a compact id`() {
    val untitled =
      session(
        "s_afd0f8a194034f66857e226701d3fd10",
        cwd = "C:\\Users\\Alex\\Documents\\Projects\\relay-hub",
        title = "s_afd0f8a194034f66857e226701d3fd10",
        model = "deepseek-v4.1-flash",
      )
    val line = sessionSecondaryLine(untitled, project = "relay-hub")
    assertEquals("relay-hub · deepseek-v4.1-flash · #afd0f8", line)
    assertFalse(line.contains(untitled.sessionId))

    val titled = session("s_123", title = "Fix the daemon", model = "gpt-5.2-codex")
    assertEquals("gpt-5.2-codex", sessionSecondaryLine(titled, project = "kepik"))
  }

  @Test
  fun `duplicate titles are disambiguated by the compact id`() {
    val first =
      session(
        "s_5b2a6afba79b4f5785d3aaaaaaaaaaaa",
        title = "Continue my MiniMax Code session mvs_5b2a6afba79b4f5785d3",
        model = "deepseek-v4.1-flash",
      )
    val second =
      session(
        "s_9c1d4e7a2b3c4d5e6f708192a3b4c5d6",
        title = "Continue my MiniMax Code session mvs_5b2a6afba79b4f5785d3",
        model = "gpt-6.3-astra",
      )
    val unique = session("s_unique1", title = "Wire protocol review", model = "claude-sonnet-4.5")
    val all = listOf(first, second, unique)

    assertEquals(setOf(first.sessionId, second.sessionId), duplicateTitleSessionIds(all))
    assertEquals(
      "deepseek-v4.1-flash · #5b2a6a",
      sessionSecondaryLine(first, project = "relay-hub", disambiguate = true),
    )
    assertEquals(
      "gpt-6.3-astra · #9c1d4e",
      sessionSecondaryLine(second, project = "relay-hub", disambiguate = true),
    )
    assertEquals(
      "claude-sonnet-4.5",
      sessionSecondaryLine(unique, project = "relay-hub", disambiguate = false),
    )
    assertFalse(sessionSecondaryLine(first, disambiguate = true).contains(first.sessionId))
  }

  @Test
  fun `short ids are trimmed and compact`() {
    assertEquals("abc123", shortSessionId("s_abc123"))
    assertEquals("abcdefgh", shortSessionId("s_abcdefghijkl"))
    assertEquals("Untitled session", shortSessionId(""))
  }

  @Test
  fun `compact paths keep the two distinguishing segments`() {
    assertEquals(
      "…\\Projects\\relay-hub",
      compactPath("\\\\?\\C:\\Users\\Alex\\Documents\\Projects\\relay-hub"),
    )
    assertEquals("…/code/kepik", compactPath("/home/alex/code/kepik"))
    assertEquals("C:\\kepik", compactPath("C:\\kepik"))
    assertEquals("", compactPath("  "))
  }

  @Test
  fun `activity labels use event counts instead of timestamps`() {
    assertEquals("no activity", lastActivityLabel(0))
    assertEquals("1 event", lastActivityLabel(1))
    assertEquals("412 events", lastActivityLabel(412))
  }

  @Test
  fun `grouping keeps every session exactly once`() {
    val sessions = (1..10).map { session("s_$it", lastEventN = it.toLong()) }
    val flattened = groupSessionsByProject(sessions).flatMap { it.sessions }

    assertEquals(sessions.map { it.sessionId }.toSet(), flattened.map { it.sessionId }.toSet())
    assertTrue(flattened.size == sessions.size)
  }

  @Test
  fun `pinned sessions sort first within and across groups`() {
    val sessions =
      listOf(
        session("s_old", cwd = "/code/alpha", title = "Old pinned", lastEventN = 2),
        session("s_new", cwd = "/code/beta", title = "Newest unpinned", lastEventN = 99),
        session("s_mid", cwd = "/code/alpha", title = "Unpinned in alpha", lastEventN = 50),
      )

    val groups = groupSessionsByProject(sessions, pinnedIds = setOf("s_old"))
    assertEquals(listOf("alpha", "beta"), groups.map { it.project })
    assertEquals(listOf("s_old", "s_mid"), groups.first().sessions.map { it.sessionId })

    val flat = sortWithPinnedFirst(sessions, pinnedIds = setOf("s_old"))
    assertEquals(listOf("s_old", "s_new", "s_mid"), flat.map { it.sessionId })
  }

  @Test
  fun `knownProjects returns distinct non-blank cwds sorted by recency`() {
    val projects =
      knownProjects(
        listOf(
          session("s_1", cwd = "/work/old", lastEventN = 5),
          session("s_2", cwd = "/work/hot", lastEventN = 80),
          session("s_3", cwd = "/work/hot", lastEventN = 10),
          session("s_4", cwd = "  ", lastEventN = 99),
        )
      )

    assertEquals(listOf("/work/hot", "/work/old"), projects)
  }

  @Test
  fun `applySessionFilters combines project runningOnly and query`() {
    val sessions =
      listOf(
        session("s_1", cwd = "/work/a", title = "Build fix", running = true),
        session("s_2", cwd = "/work/a", title = "Build old", running = false),
        session("s_3", cwd = "/work/b", title = "Build other", running = true),
      )

    val filtered =
      applySessionFilters(
        sessions = sessions,
        query = "build",
        projectCwd = "/work/a",
        runningOnly = true,
      )
    assertEquals(listOf("s_1"), filtered.map { it.sessionId })
  }

  @Test
  fun `managed conversation spaces are hidden from project badges and known projects`() {
    val managedDaemon = "/home/alex/.kepik/conversations/0123456789abcdef0123456789abcdef"
    val managedDesktop = "C:\\Users\\Alex\\AppData\\Local\\Kepik\\Conversations\\abcdef0123456789abcdef0123456789"
    assertTrue(isManagedConversationPath(managedDaemon))
    assertTrue(isManagedConversationPath(managedDesktop))
    assertTrue(isManagedConversationPath(null))
    assertFalse(isManagedConversationPath("C:\\Users\\Alex\\Documents\\Projects\\kepik"))
    assertEquals("", projectName(managedDaemon))
    assertEquals("", projectName(managedDesktop))
    val projects =
      knownProjects(
        listOf(
          session("s_1", cwd = managedDaemon, lastEventN = 99),
          session("s_2", cwd = managedDesktop, lastEventN = 98),
          session("s_3", cwd = "/work/kepik", lastEventN = 5),
          session("s_4", cwd = "/private/opaque", lastEventN = 100).copy(managedSpace = true),
        )
      )
    assertEquals(listOf("/work/kepik"), projects)
  }
}
