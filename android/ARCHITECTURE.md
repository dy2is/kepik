# Kepik Android — architecture and file ownership

This is the contract for the parallel agents. The wire protocol is in
`PROTOCOL.md`; read it first.

## Stack

- Kotlin 2.3.20, AGP 9.0.1, Compose BOM 2026.03.01, Material3 1.5.0
  (Expressive APIs), Navigation3, OkHttp 5.5.1, kotlinx.serialization.
- minSdk 26, compileSdk/targetSdk 37, JDK 21.
- Package root: `dev.kepik.mobile`.

## Package layout and ownership

| Path | Owner | Contents |
|---|---|---|
| `data/Protocol.kt` | data agent | wire models and JSON helpers |
| `data/KepikClient.kt` | data agent | WebSocket client, request correlation, reconnect, typed methods |
| `data/SettingsStore.kt` | data agent | DataStore: server URL, theme mode, seed, notifications |
| `data/FakeKepikClient.kt` | data agent | deterministic fake for previews and UI tests |
| `ui/theme/*` | theme agent | color schemes, typography, shapes, motion, `KepikTheme` |
| `ui/components/*` | theme agent | shared components: connection pill, section header, empty state, code block, avatar/monogram |
| `ui/sessions/*` | sessions agent | sessions list, grouping, search, onboarding/pairing, settings sheet |
| `ui/session/*` | session agent | transcript, streaming, tool cards, gate cards, composer |
| `service/*` | service agent | notifications for a finished turn and for a waiting approval or question (no foreground service) |
| `Navigation.kt`, `MainActivity.kt` | sessions agent | app shell and routes |
| `app/build.gradle.kts`, manifest | orchestrator | dependencies, permissions, service declaration |

No agent edits another agent's files. If a shared change is needed, edit
`ARCHITECTURE.md` in the same commit and state why.

## Data contract

```kotlin
enum class ConnectionState { Idle, Connecting, Connected, Reconnecting, Failed }

data class SessionSummary(
    val sessionId: String,
    val cwd: String,
    val title: String,
    val model: String,
    val running: Boolean,
    val lastEventN: Long,
)

data class PendingGate(
    val gateId: String,
    val sessionId: String,
    val kind: GateKind,          // Approval | Ask
    val description: String,
    val preview: String?,
    val options: List<String>,
    val multiple: Boolean,
)

data class SessionSnapshot(
    val session: SessionSummary,
    val recoveryRequired: Boolean,
    val replay: List<WireEvent>,
    val liveTail: List<WireEvent>,
    val pendingGates: List<PendingGate>,
    val attachedClients: Int,
)

data class WireEvent(
    val session: String,
    val event: String,
    val eventN: Long?,
    val journalN: Long?,
    val turnId: String?,
    val payload: JsonObject,     // the whole flat object
)
```

`KepikClient` API (suspend + Flow):

```kotlin
class KepikClient(private val scope: CoroutineScope) {
    val state: StateFlow<ConnectionState>
    val events: SharedFlow<WireEvent>          // replay = 0, buffer 256
    suspend fun connect(url: String)
    fun disconnect()
    suspend fun version(): JsonObject
    suspend fun sessions(): List<SessionSummary>
    suspend fun attach(sessionId: String, sinceEventN: Long? = null): SessionSnapshot
    suspend fun history(sessionId: String, start: Long? = null, limit: Int? = null): JsonObject
    suspend fun queue(sessionId: String, text: String)
    suspend fun interrupt(sessionId: String)
    suspend fun approve(sessionId: String, gateId: String, decision: String)
    suspend fun answer(sessionId: String, gateId: String, answer: String)
    suspend fun setModel(sessionId: String, model: String)
}
```

Rules:
- One request at a time per `req_id`; correlate by exact `req_id`, never order.
- Reconnect with exponential backoff (1s, 2s, 4s, 8s, max 30s), re-attach with
  `since_event_n` = last seen `eventN`.
- A malformed frame is logged and skipped; it never closes the socket loop.
- `events` emits every event after the attach snapshot; the UI dedupes by
  `eventN`/`journalN`.

## UI state contract

```kotlin
sealed interface TranscriptItem {
    data class User(val id: String, val text: String) : TranscriptItem
    data class Assistant(val id: String, val text: String, val streaming: Boolean) : TranscriptItem
    data class Thinking(val id: String, val text: String) : TranscriptItem
    data class Tool(val id: String, val callId: String, val name: String,
                    val target: String?, val status: String, val output: String?) : TranscriptItem
    data class Gate(val gate: PendingGate) : TranscriptItem
    data class Notice(val id: String, val text: String, val error: Boolean) : TranscriptItem
}
```

Screens own their ViewModel; ViewModels own the client call and map wire events
to `TranscriptItem`. The client is a singleton provided by `KepikApp`.

## Design direction (theme agent leads, others follow)

- Material 3 **Expressive**, not a generic chat app: large shapes, tonal
  surfaces, springy motion, emphasized type.
- The transcript is the hero. Chrome is quiet: a compact top bar, a connection
  pill, a floating composer, a scroll-to-bottom FAB.
- No purple gradients, no glassmorphism, no stock "AI" imagery, no emoji as UI.
- Dynamic color from the phone by default; a seed color fallback (Kepik teal
  `#00668A`); dark and light; the settings screen exposes `Dynamic / Seed`.
- Code and tool output use `FontFamily.Monospace`, 13sp, 1.45 line height.
- Touch targets ≥48dp; the composer respects IME insets; edge-to-edge with
  `enableEdgeToEdge()`.
- **Full-bleed, no colored system bars.** The app paints its own background
  behind the status bar and the navigation bar. Status bar and navigation bar
  are transparent (`SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT)`),
  with icon appearance following the theme. Never set a solid
  `statusBarColor`/`navigationBarColor`, and never draw a separate colored
  strip at the top or bottom. Top bars are transparent or surface-colored and
  let content scroll under them; the composer sits above the IME and the
  gesture bar with `imePadding()` + `navigationBarsPadding()`. Use
  `WindowInsets.safeDrawing` at the screen root, not a global colored bar.
- Gate cards are unmistakable: approve = filled primary, deny = outlined,
  ask options = selectable chips with the recommended default first.
- Running state: a subtle pulsing dot and elapsed time, never a fake percent.
- Empty states say what to do next, in one sentence.

## Build and test loop

```powershell
$env:JAVA_HOME = "C:\Program Files\Eclipse Adoptium\jdk-21.0.13.10002-hotspot"
$env:ANDROID_HOME = "C:\Users\Dysis\Android\Sdk"
cd C:\Users\Dysis\Documents\Projects\kepik-android\android
.\gradlew.bat assembleDebug
adb install -r app\build\outputs\apk\debug\app-debug.apk
adb shell am start -n dev.kepik.mobile/.MainActivity
cmd /c "adb exec-out screencap -p > C:\Users\Dysis\AppData\Local\Temp\opencode\screen.png"
```

The PC daemon runs on `127.0.0.1:8791`; Tailscale Serve exposes it as
`wss://<machine>.<tailnet>.ts.net/`. The real URL is machine-specific and is
read from `local.properties` (`kepik.serverUrl`) into `BuildConfig`; never
commit it. Onboarding shows the placeholder from `BuildConfig` and saves what
the user enters.

## Evidence rules

- Every agent reports the exact `gradlew` output tail and the screenshot path.
- A UI claim without a screenshot on the phone is not evidence.
- No agent commits or pushes; the orchestrator integrates.
