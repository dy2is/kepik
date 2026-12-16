# A native document library in Compose

[Guide](README.md) · [Layout](layout.md) · [Lists](components/surfaces.md#lists) · [Actions](components/actions.md) · [Review](review.md)

A lighting technician needs tomorrow's call sheet. They remember the observatory, want to check the meeting point and need to find the sheet again before dawn. Two documents have the same title. A star on the wrong one could send the crew to the wrong gate.

This is a fictional product brief and an **uncompiled teaching example** for Android. The layout budgets, wording and save policy are design choices. The Kotlin excerpts show how those choices fit together. The [state transitions](#handle-the-write-by-document-id) and [acceptance tests](#try-to-open-the-wrong-sheet) also apply to other toolkits.

## Give the reader an actual decision

Use these two synthetic records in both the design and the tests. Set the local test date to 14 May. Both records belong to the same production week. The second record is the intended destination. The initial data is complete.

| ID | Title | Location and date | First line of the document | Favorite |
| --- | --- | --- | --- | --- |
| `A` | Call sheet | Harbor · 14 May | Pier 2, 06:20 | Yes |
| `B` | Call sheet | Observatory · 15 May | South gate, 05:40 | No |

**First sketch.** Two large outlined cards say **Call sheet**. Each has a document icon, a star and an **Open** button. The only other visible fact is a relative edit time. Both cards look finished. Neither tells the technician which location to open. Tapping the star to find out would change saved data.

**Revision.** Use the location and date as the second line of each row. Make the whole row open the document. Show the current favorite as a word alongside the location, with enough room to wrap. Put the only editable star next to the document it changes. Repeat the location and date above the meeting point so the person can verify the destination before saving.

### Draw the same moment at two sizes

These sketches show B open **before** the technician saves it. The check marks the open row. The star belongs to the favorite setting. In a real interface use a paired set of outlined and filled symbols, with a localized text label.

```text
Compact collection                 Compact document
+----------------------------+      +----------------------------+
| Call sheets                |      | Back to call sheets        |
|                            |      |                            |
| Call sheet                 |      | Call sheet                 |
| Harbor · 14 May · Favorite |      | Observatory · 15 May       |
|                            |      |                            |
| Call sheet                 |  ->  | South gate, 05:40          |
| Observatory · 15 May       |      | [ ☆ Favorite ]             |
+----------------------------+      +----------------------------+

Expanded
+----------------------------+    +----------------------------------+
| Call sheets                |    | Call sheet                       |
|                            |    | Observatory · 15 May             |
| Call sheet                 |    |                                  |
| Harbor · 14 May · Favorite |    | South gate, 05:40                |
|                            |    | [ ☆ Favorite ]                   |
| Call sheet               ✓ |    |                                  |
| Observatory · 15 May       |    |                                  |
+----------------------------+    +----------------------------------+
```

The lines indicate available regions. Leave their borders unpainted. Align each location with its title. Let the technician read the meeting point before the action. Remove the duplicate icon, edit time and repeated **Open** labels. Compare the number of incorrect opens on the two designs with the same records.

Use [list–detail](https://developer.android.com/develop/ui/compose/layouts/adaptive/list-detail) for the navigation relationship. A [rail](components/navigation.md#navigation-rail) would imply a set of top-level destinations. These are objects in one collection.

- At **360 dp** of usable width, two outer margins of 16 leave **328 dp**. For a row with two 16 dp insets, a reserved 24 dp marker and 12 dp of separation, **260 dp** remain for text. Measure the actual typeface. Give a translated location another line when necessary.
- At **1,040 dp**, two 24 dp margins, a 360 dp list and a 24 dp gap leave **608 dp** for detail. At **840 dp** the same calculation leaves **408 dp**. A hinge or a large text preference can make the second layout unusable. Check the real pane bounds after the split.
- At **840 × 420 dp**, show the meeting point early. Let the document scroll as a whole so the action remains reachable. In a mirrored layout keep the collection at logical start and the back affordance consistent with the system.

These are fit calculations for a design review. The adaptive scaffold below uses its own [pane directive](https://developer.android.com/reference/kotlin/androidx/compose/material3/adaptive/layout/PaneScaffoldDirective). Measure what it assigns before tuning preferred width or separation. Apply [system insets](https://developer.android.com/develop/ui/compose/system/material-insets) once, separately from visual margins.

## Decide what should change

| Element | Visual treatment | Meaning that must survive without color |
| --- | --- | --- |
| Collection | Quiet surface, heading in `headlineSmall`, [row title](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ListTokens.kt#L94-L98) in `bodyLarge` and [context](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ListTokens.kt#L244-L248) in `bodyMedium` | Each row identifies the location and date. The whole row opens one record. |
| Open row | `secondaryContainer` with `onSecondaryContainer` for both lines and the check | A check in a reserved slot and selected semantics track the visible detail. Keyboard focus can move to another row. |
| Meeting point | `titleLarge` on `surface` with `onSurface`, followed by space before the action | A readable, selectable place and local time. No information lives only in a graphic. |
| Favorite | [ToggleButton](https://developer.android.com/reference/kotlin/androidx/compose/material3/ToggleButton.composable) with a stable label, outlined star when off and filled star when on | The checked state follows the stored value. A press can change shape immediately. |
| Uncertain save | Last confirmed star, disabled editing and a separate explanation with **Check status** | A status read remains available without repeating the write. |

The [toggle implementation](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/ToggleButton.kt#L784-L801) uses [filled button tokens](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/FilledButtonTokens.kt#L60-L112). In this revision its enabled off pair is `surfaceContainer` and `onSurfaceVariant`. Its enabled on pair is `primary` and `onPrimary`. Check the actual release and [composited states](color.md#check-the-result). Give the native component ownership of the press, ripple and shape response. A second animated scale or a full-screen celebration makes the meeting point harder to read.

## Wire the native screen

Use [Compose Material 3 1.5.0](https://developer.android.com/jetpack/androidx/releases/compose-material3) and [Material 3 Adaptive 1.3.0](https://developer.android.com/jetpack/androidx/releases/compose-material3-adaptive) as separate version references. The example uses `androidx.compose.material3:material3` and the `adaptive`, `adaptive-layout` and `adaptive-navigation` artifacts in `androidx.compose.material3.adaptive`. The [navigation scaffold](https://developer.android.com/reference/kotlin/androidx/compose/material3/adaptive/navigation/NavigableListDetailPaneScaffold.composable) still requires [experimental API opt-in](https://developer.android.com/reference/kotlin/androidx/compose/material3/adaptive/ExperimentalMaterial3AdaptiveApi). Check signatures in the resolved dependencies.

The host supplies authorized, fully loaded records, [localized strings and vector drawables](https://developer.android.com/develop/ui/compose/resources), and the write and status handlers. Imports and project setup are omitted. Use a resolved light or dark [color scheme](https://developer.android.com/develop/ui/compose/designsystems/material3#dynamic_color_schemes) with a static fallback. In the [AndroidX theme implementation](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/MaterialTheme.kt#L238-L262), an outer `MaterialExpressiveTheme` with no scheme falls back to `expressiveLightColorScheme()`. Pass the intended scheme explicitly.

### Bind the panes to one identity

Keep the open ID with the [navigator](https://developer.android.com/reference/kotlin/androidx/compose/material3/adaptive/navigation/rememberListDetailPaneScaffoldNavigator.composable). The list and the detail read the same projection. Keep the [list scroll state](https://developer.android.com/develop/ui/compose/state-saving) above the panes. The caller chooses `outerMargin` from the [window classes](layout.md), for example 16 dp on compact and 24 dp on expanded windows. In Adaptive 1.3.0, [`currentWindowAdaptiveInfoV2()`](https://developer.android.com/reference/kotlin/androidx/compose/material3/adaptive/currentWindowAdaptiveInfoV2.composable) includes large and extra-large widths by default.

```kotlin
enum class SavePhase { Ready, Saving, Unchanged, Unconfirmed, Checking }

data class CallSheet(
    val id: String,
    val title: String,
    val placeAndDate: String,
    val meetingPoint: String,
    val favorite: Boolean,
    val phase: SavePhase = SavePhase.Ready,
)

@OptIn(ExperimentalMaterial3AdaptiveApi::class)
@Composable
fun Library(
    scheme: ColorScheme,
    outerMargin: Dp,
    sheets: List<CallSheet>,
    setFavorite: (String, Boolean) -> Unit,
    checkStatus: (String) -> Unit,
) {
    val nav = rememberListDetailPaneScaffoldNavigator<String>()
    val scope = rememberCoroutineScope()
    val listState = rememberLazyListState()
    val openId = nav.currentDestination?.contentKey
    val current = sheets.firstOrNull { it.id == openId }
    val detailScroll = key(openId) { rememberScrollState() }

    MaterialExpressiveTheme(colorScheme = scheme) {
        Scaffold(containerColor = scheme.surface, contentColor = scheme.onSurface) { inner ->
            NavigableListDetailPaneScaffold(
                navigator = nav,
                modifier = Modifier.fillMaxSize().padding(inner)
                    .consumeWindowInsets(inner).padding(horizontal = outerMargin),
                listPane = {
                    AnimatedPane {
                        LazyColumn(state = listState) {
                            item {
                                Text(
                                    stringResource(R.string.call_sheets),
                                    modifier = Modifier.padding(16.dp).semantics { heading() },
                                    style = MaterialTheme.typography.headlineSmall,
                                )
                            }
                            items(sheets, key = { it.id }) { sheet ->
                                SheetRow(sheet, sheet.id == openId) {
                                    scope.launch {
                                        if (sheet.id == openId) detailScroll.scrollTo(0)
                                        else nav.navigateTo(ListDetailPaneScaffoldRole.Detail, sheet.id)
                                    }
                                }
                            }
                        }
                    }
                },
                detailPane = {
                    AnimatedPane {
                        key(openId) {
                            Column(
                                modifier = Modifier.fillMaxSize()
                                    .verticalScroll(detailScroll).padding(vertical = 16.dp),
                                verticalArrangement = Arrangement.spacedBy(12.dp),
                            ) {
                                if (nav.canNavigateBack()) {
                                    TextButton(onClick = { scope.launch { nav.navigateBack() } }) {
                                        Text(stringResource(R.string.back_to_call_sheets))
                                    }
                                }
                                when {
                                    openId == null -> Text(stringResource(R.string.choose_sheet))
                                    current == null -> Text(stringResource(R.string.unavailable))
                                    else -> {
                                        Text(
                                            current.title,
                                            modifier = Modifier.semantics { heading() },
                                            style = MaterialTheme.typography.headlineSmall,
                                        )
                                        Text(current.placeAndDate)
                                        SelectionContainer {
                                            Text(current.meetingPoint, style = MaterialTheme.typography.titleLarge)
                                        }
                                        FavoriteAction(current, setFavorite, checkStatus)
                                    }
                                }
                            }
                        }
                    }
                },
            )
        }
    }
}
```

**Back and resize.** The default [back policy](https://developer.android.com/develop/ui/compose/layouts/adaptive/list-detail) pops until the scaffold value changes. On a single pane, Back from the document returns to the list. When both panes remain visible, changing B to A may leave nothing for this scaffold to pop. The outer navigation then handles Back. If the task requires stepping back through earlier documents, evaluate `PopUntilContentChange` and apply the same policy to [both the system and visible actions](https://developer.android.com/reference/kotlin/androidx/compose/material3/adaptive/navigation/ThreePaneScaffoldNavigator).

**Boundaries of the excerpt.** The meeting point is [selectable](https://developer.android.com/develop/ui/compose/text/user-interactions). Selecting the open row again returns the document to the top. Opening another ID resets its short detail view. For long documents, retain a reading anchor per ID. A production library also needs distinct loading, empty, unavailable and incomplete states. A missing ID on a partially loaded page is insufficient evidence of deletion. With no available records, replace the list and idle detail prompt with one useful empty state.

### Make one row do one job

Use the actionable [ListItem](https://developer.android.com/reference/kotlin/androidx/compose/material3/ListItem.composable) overload. In the [cited implementation](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/ListItem.kt#L423-L455) the single-selection overload supplies a radio-button role. This row opens a document. Give the open row a separate selected property and [color override](https://developer.android.com/reference/kotlin/androidx/compose/material3/ListItemDefaults). Keep the check slot allocated in both states. The supporting resource `favorite_context` formats one complete message such as `%1$s · Favorite`.

```kotlin
@Composable
fun SheetRow(sheet: CallSheet, isOpen: Boolean, open: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    val ink = colors.onSecondaryContainer
    val line = if (sheet.favorite) {
        stringResource(R.string.favorite_context, sheet.placeAndDate)
    } else sheet.placeAndDate
    val context = when (sheet.phase) {
        SavePhase.Saving -> stringResource(R.string.saving_context, line)
        SavePhase.Unconfirmed, SavePhase.Checking -> stringResource(R.string.unconfirmed_context, line)
        SavePhase.Unchanged -> stringResource(R.string.unchanged_context, line)
        SavePhase.Ready -> line
    }

    ListItem(
        onClick = open,
        modifier = Modifier.semantics { selected = isOpen },
        colors = if (isOpen) ListItemDefaults.colors(
            containerColor = colors.secondaryContainer,
            contentColor = ink,
            supportingContentColor = ink,
            trailingContentColor = ink,
        ) else ListItemDefaults.colors(),
        supportingContent = { Text(context) },
        trailingContent = {
            Box(Modifier.size(24.dp)) {
                if (isOpen) Icon(painterResource(R.drawable.check), contentDescription = null)
            }
        },
    ) { Text(sheet.title) }
}
```

Use [stable list keys](https://developer.android.com/develop/ui/compose/lists#item-keys) that survive a reorder. After leaving a single-pane detail, locate the originating row by ID, scroll it into composition if needed and restore keyboard focus once. A [FocusRequester](https://developer.android.com/develop/ui/compose/touch-input/focus/request-focus) must have a mounted target. If B disappeared, use the next surviving row or the collection heading. Test this focus policy separately. Keys alone cannot implement it.

## Handle the write by document ID

The [screen state owner](https://developer.android.com/develop/ui/compose/state-hoisting) accepts a desired value. The repository owns the confirmed favorite and its revision. A suspended navigation operation can end when the screen closes. A save needs an owner that can reconcile its outcome after the technician changes documents or restarts the app.

| Event for B | State exposed to the UI | Allowed next action |
| --- | --- | --- |
| First open | `Ready`, off | Request `setFavorite(B, true)` |
| Request accepted locally | `Saving`, still off, **Saving favorite…** | Continue reading or open A. Reject duplicate writes. |
| Confirmed success | `Ready`, on, filled star and updated list context | Remove from favorites if desired |
| Retryable failure with no change | `Unchanged`, off, **Couldn’t save. Favorite unchanged.** | Try the same control again |
| Response lost | `Unconfirmed`, last known value, **Couldn’t confirm the change.** | **Check status** reads the original operation |
| Status requested | `Checking`, last known value, **Checking status…** | Continue reading. If still unknown, return to `Unconfirmed`. |

Model the reverse operation with the same states, starting from on. Reserve `Unchanged` for a verified, retryable failure. If permission is revoked, remove the write action and refresh the authorized records. Avoid a blind `toggle` request that could reverse a change on replay. The following is service pseudocode. It assumes the service supports operation lookup and revision checks.

```text
accept(documentId, desired)
    serialize decisions for this ID
    require permission, a retryable state and a changed value
    record operation ID, document ID, desired value and base revision
    publish Saving before allowing another input
    submit the recorded request once

resolve(documentId, operationId, outcome)
    locate the matching operation even if another document is open
    ignore obsolete replies and protect newer revisions
    apply a confirmed record to both list and detail from one store
    refresh the record on a revision conflict
    retain the operation for reconciliation when the outcome is unknown
```

A status read that sees the old value while the write could still complete is inconclusive. Keep the uncertain state until the service establishes a terminal result. Where that evidence is unavailable, explain the limit and provide a safe inspection route. Never advertise **Check status** without a working read.

### Reflect the confirmed state

The [native toggle](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/ToggleButton.kt#L158-L193) exposes a checkbox role in this revision. One visible label and one checked property are sufficient. Keep the icon decorative. Use a separate [polite live region](https://developer.android.com/develop/ui/compose/accessibility/semantics) for the status. Keep the status readable while the toggle is disabled.

```kotlin
@Composable
fun FavoriteAction(
    sheet: CallSheet,
    setFavorite: (String, Boolean) -> Unit,
    checkStatus: (String) -> Unit,
) {
    val phase = sheet.phase
    val message = when (phase) {
        SavePhase.Ready -> null
        SavePhase.Saving -> R.string.saving_favorite
        SavePhase.Unchanged -> R.string.favorite_unchanged
        SavePhase.Unconfirmed -> R.string.favorite_unconfirmed
        SavePhase.Checking -> R.string.checking_status
    }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        ToggleButton(
            checked = sheet.favorite,
            enabled = phase == SavePhase.Ready || phase == SavePhase.Unchanged,
            onCheckedChange = { desired -> setFavorite(sheet.id, desired) },
            icon = {
                val star = if (sheet.favorite) R.drawable.star_filled else R.drawable.star_outline
                Icon(painterResource(star), contentDescription = null)
            },
        ) { Text(stringResource(R.string.favorite)) }

        if (message != null) {
            Text(
                stringResource(message),
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                style = MaterialTheme.typography.bodyMedium,
            )
        }
        if (phase == SavePhase.Unconfirmed || phase == SavePhase.Checking) {
            TextButton(
                enabled = phase == SavePhase.Unconfirmed,
                onClick = { checkStatus(sheet.id) },
            ) { Text(stringResource(R.string.check_status)) }
        }
    }
}
```

Keep a blocked or unresolved operation discoverable when the technician returns to the list. For example, append **Save unconfirmed** to the affected row's context using a complete localized resource. On confirmation, verify the state announcement with TalkBack. If the person is reading A when B finishes, leave A's focus and status intact.

## Try to open the wrong sheet

Here is a [Compose UI test](https://developer.android.com/develop/ui/compose/testing/apis) fragment for the toggle in isolation. It assumes an English test locale, a Compose test rule named `rule` and the sample resources. The fake accepts the request and waits for the test to provide confirmation. These are expected assertions, with no claimed test result.

```kotlin
val b = CallSheet("B", "Call sheet", "Observatory · 15 May", "South gate, 05:40", false)
val view = mutableStateOf(b)
val sent = mutableListOf<Pair<String, Boolean>>()
rule.setContent {
    MaterialExpressiveTheme(colorScheme = lightColorScheme()) {
        FavoriteAction(
            sheet = view.value,
            setFavorite = { id, desired ->
                sent.add(id to desired)
                view.value = view.value.copy(phase = SavePhase.Saving)
            },
            checkStatus = { error("Unexpected status read") },
        )
    }
}
val control = rule.onNodeWithText("Favorite")
control.assertIsOff().assertIsEnabled().performClick()
control.assertIsOff().assertIsNotEnabled()
rule.runOnIdle {
    check(sent == listOf("B" to true))
    view.value = b.copy(favorite = true)
}
control.assertIsOn().assertIsEnabled()
```

**Negative control.** In a disposable copy, make `checked` true as soon as `phase == SavePhase.Saving`. The second `assertIsOff()` should fail while the fake still holds the reply. Restore the original expression and rerun. This isolates an optimistic visual claim. It cannot establish persistence or prevent a duplicate request at the service.

| Test beyond the fragment | Expected observation |
| --- | --- |
| Ask someone to find tomorrow's observatory meeting point | They open B and report South gate, 05:40. Record their first choice before suggesting a control. |
| Reorder A and B, use a keyboard and open B again | The visible location, selected ID, detail and write target agree. Focus can move separately. |
| Delay B's reply, open A, then complete B | Exactly one write targets B. A remains open and unchanged. Returning to B shows its confirmed state. |
| Lose the reply after a successful write, restart and check status | The service sees one write and a status read. Both list and detail recover the confirmed star. |
| Resize through 839 and 840 dp, then try 200% text and a long translation | The location, meeting point and action remain reachable. Back returns to the intended level. Record focus before and after the crossing. |
| Enable reduced motion during a press and repeat in monochrome with TalkBack | The current row, star state, pending message and recovery remain distinct. The star produces no extra focus stop. |

### Five-line handoff

```text
Goal      Open the Observatory call sheet, verify South gate at 05:40 and mark B as a favorite.
Owner     Navigator holds the open ID. The repository confirms favorite state and pending writes.
Design    List–detail, checked open row, labeled star toggle, separate status read on lost reply.
Evidence  Fictional A/B fixture and uncompiled Kotlin. Device, persistence and speech checks pending.
Next      Wire the fake into the screen, delay B while opening A and record both IDs and write count.
```

Keep the recorded result with the version, command and observed output described in [Review](review.md#handoff-record). A still image of a filled star leaves the most important question open. Which document will the technician find tomorrow?
