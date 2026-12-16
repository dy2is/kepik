# Designing conversations people can return to

A coordinator remembers a café name but needs the exact reservation code from an old answer. Three conversations have the same title. A fourth contains an unsent message. Can the coordinator find the original answer, check who said it, and return to the draft with the caret in the right place?

Use that task to judge the design. Success means reaching the right **message in context**. A plausible new answer could contain a different reservation code.

This chapter describes a proposed interaction design for a conversation client. It works with a remote service, an on-device model or a simulated transcript. The linked Material guidance covers the interface. The search policy, storage boundaries, keyboard behavior and examples below are product decisions to test. They do not certify any existing build.

## Choose retrieval paths from evidence

People may remember a phrase, a place, a sequence of actions or simply that they saw an answer last week. Give them ways to start with each kind of clue.

| Published evidence | Design inference | Limit |
| --- | --- | --- |
| [Whittaker and colleagues, CHI 2011](https://research.ibm.com/publications/am-i-wasting-my-time-organizing-email-a-study-of-email-refinding) instrumented email use by 345 people across over 85,000 attempts to find earlier material. Scrolling was common. Elaborate folder organization consumed effort without increasing success. Search and threading helped. | Keep an ordered, scrollable list. Make filing optional. Offer search before anyone has organized anything. | The study concerned email. A project can still be essential when it determines who can read or change files. |
| [Teevan and colleagues, CHI 2004](https://www.microsoft.com/en-us/research/publication/perfect-search-engine-not-enough-study-orienteering-behavior-directed-search/) observed people navigating through familiar intermediate locations to find a known item. Context helped them evaluate results. [Dumais and colleagues, SIGIR 2003](https://www.microsoft.com/en-us/research/publication/stuff-ive-seen-a-system-for-personal-information-retrieval-and-re-use/) identified time and people as useful clues in personal search. | Preserve the query, narrowed scope and list position while someone inspects a candidate. Show its date and source. | These studies span personal information systems. They do not establish the best grouping intervals for chats. |
| [Kwon and colleagues, conversational recovery preprint](https://arxiv.org/abs/2612.08625) distinguish recovering a specific answer from asking the question again. Contextual previews helped evaluation. Some supporting controls were difficult to discover. | Display a matching excerpt and an obvious route to the original message. Test whether a first-time visitor can find search without a shortcut. | Eight graduate researchers participated in the initial work and seven people in the formative evaluation. Treat this as a design hypothesis, including for other audiences. |

### Learn from deployed products without inheriting their assumptions

- [ChatGPT documents title and message search](https://help.openai.com/en/articles/10056348-finding-your-chats-projects-and-files-in-chatgpt) including archived conversations and older items outside the short sidebar list. Label a partial list **Recent** and provide access to the rest.
- [Gemini documents pinned chats, renaming and a separate agent location](https://support.google.com/gemini/answer/13666746?hl=en). If background work lives elsewhere, give the initiating conversation a durable link to it. Otherwise a person returning through Recent may have no clue where to look.
- [Claude's desktop and web redesign](https://support.claude.com/en/articles/18694317-get-started-with-the-new-look-in-claude) describes a short recent list, a larger library, archive filtering and keyboard search. Its [model-assisted history search](https://support.claude.com/en/articles/11817273-use-claude-s-chat-search-and-memory-to-build-on-previous-context) serves a different purpose. When a client offers both, label them **Search conversations** and **Ask about past chats** and explain what each sends.

Availability varies by platform and rollout. Use these documented behaviors to choose alternatives for a usability test.

## Give each part of the window one job

[Google's Expressive research](https://design.google/library/expressive-material-design-google-research) describes an email experiment in which people noticed a more prominent Send action sooner. Other experiments exposed problems when familiar list structure or text labels disappeared. The email result measures attention in that design. It does not predict task completion in a chat client.

Use [applying M3 Expressive](https://m3.material.io/foundations/usability/applying-m-3-expressive) to decide **where contrast should direct attention**. A person composing a message and a person scanning past answers need different focal points.

| Person's task | Material reference | Suggested implementation |
| --- | --- | --- |
| Resume a thread | [List-detail](https://m3.material.io/foundations/layout/canonical-examples/list-detail) and [lists](https://m3.material.io/components/lists/guidelines) | On a wide window keep the selected conversation beside the list. At compact widths let either list or transcript occupy the available width. Preserve selection and scroll anchors across the transition. |
| Find earlier words | [Search](https://m3.material.io/components/search/guidelines) and [docked and full-screen search](https://developer.android.com/reference/kotlin/androidx/compose/material3/SearchBar.composable) | Offer a visible **Search conversations** action even when the drawer is collapsed. On desktop also support a shortcut such as Ctrl+K or Cmd+K, and show it next to the command. Give the expanded input focus, a clear action and a labeled way back. |
| Narrow the results | [Chips](https://m3.material.io/components/chips/guidelines) | Show one current scope such as **All**, **Chats** or **Rivage**. Expose archive status as a separate filter. Give a selected filter a check or explicit text and a semantic selected state. Use a project picker when names no longer fit. |
| Send or interrupt | [Button emphasis](https://developer.android.com/develop/ui/compose/components/button) and [desktop interaction](https://m3.material.io/foundations/desktop/interaction) | Place the strongest available action beside the composer. Reserve its footprint across Send, pending and Stop. Change the accessible name with the visible state. Keep model selection and attachments subordinate. |
| Wait for a result | [Progress indicators](https://developer.android.com/develop/ui/compose/components/progress) | Use measured progress only when a reliable denominator exists. Otherwise identify the pending operation with a short label and an indeterminate indicator. Leave the transcript readable. |
| Organize or recover | [Snackbars](https://m3.material.io/components/snackbar/guidelines) | After a successful archive, offer Undo only if it can reverse that operation. Keep Restore in the archive view after the notification disappears. A failed save needs persistent feedback beside the affected action. |

In a result row, let the title identify the thread, the excerpt explain the match and the supporting text disambiguate its location. When space runs out, trim the generic start of a long path before the distinguishing folder. Preserve the full value through keyboard-accessible details. Keep the active conversation selected when the pointer hovers over a different row. Keyboard focus can move independently of both.

### Design a result someone can verify

Suppose the person enters `"cafe du port"` in the library. These rows have identical titles. The difference that matters fits in the next two lines.

| Title | Matching excerpt | Supporting text |
| --- | --- | --- |
| Team lunch | “Can someone call Café du Port?” | You · Atlas · Today |
| Team lunch | “Café du Port confirmed Friday. Reservation R-27.” | Assistant · Rivage · 12 May · Archived |

Opening the second result should reveal the assistant's message with the question above it. A brief emphasis on arrival can help locate the line. Leave a persistent indicator or a repeatable **Show match** action for people who missed it. If the stored message disappeared during an edit, explain that the match has changed and offer a refreshed search.

## Specify what each action can do

For a local library, review this table with the people who own storage, network requests and permissions. Replace the proposed boundaries with the product's actual ones before writing privacy copy.

| Action | Data needed | Boundary to enforce |
| --- | --- | --- |
| Browse or filter | Authorized conversation IDs, display titles, scopes and activity times | Resolve visibility before counting or creating excerpts. Even a result count can disclose that a restricted conversation exists. |
| Search messages | Accepted user text and committed final replies within that visibility boundary | Keep query and results inside the approved search service. Exclude credentials, hidden reasoning, tool payloads and private child transcripts. Avoid query or excerpt text in diagnostics. |
| Recall a draft | Current window's unsent text keyed by conversation or by blank composer and scope | Merge locally after the saved results arrive. Mark it **Draft**. An unsent message must never become an accepted prompt through browsing. Tell people whether drafts survive closing the window. |
| Open a result | Conversation ID, revision, turn ID and message role | A question and its answer can share a turn. Resolve the specific role at that revision. Recheck access. A stored path is display information and conveys no permission to edit. |
| Continue with a project | Explicitly chosen directory and a validated project grant | Show the selected scope and available powers before sending. If the directory is missing, keep the draft and offer to locate the project. Never silently substitute the current directory. |
| Ask the assistant to use history | An explicit request, authorized sources and a disclosed context policy | Explain what can reach the provider. Offer inspectable references. Keep this interaction separate from finding an existing answer. |

### Decide how records survive change

1. **Use stable identities.** Key rows and keyboard selection by conversation ID. Derive a fallback title from the first accepted prompt. Store an edited title separately so resetting it reveals the current fallback. Use actual activity time with an ID tie-breaker. Message count makes a long old discussion look recent.
2. **Preserve meaningful differences.** A branch is independently resumable. If a folderless chat was copied into a project, collapse the earlier row only when the service verifies the original is unchanged and the copy retains its full prefix. Check that the proof still applies to the source revision on screen. Show both after divergence, a separate draft, different organization choices or an explicit restore. Keep the original discoverable in search.
3. **Define the matching rule.** One transparent starting point is case-insensitive terms in the same message, quoted phrases in order, and accent folding suited to the supported languages. Test `cœur` against `coeur`, decomposed accents and `C++`. Compute the match in normalized text, then map its offsets back to the original spelling. Keep code punctuation. Document exactly which languages and punctuation rules you support.
4. **Bound the work.** Page metadata, draw visible rows and reuse unchanged search data. Associate replies with a query generation and scope. Drop late replies after either changes. Deduplicate pages by ID and handle a changed dataset between pages. Show a partial or unavailable state until the search has established that no eligible results remain.
5. **Protect concurrent edits.** A title edit in one window must preserve a pin added in another. Merge the single change against the latest state under a write lock or revision check. Publish the new state atomically. Keep the prior value and offer Retry on failure.

## Walk through a return visit

| Event | Visible behavior | State to retain |
| --- | --- | --- |
| A person pauses halfway through a draft and opens search | Focus moves into the search field. The draft stays unsent. | Originating scope, draft, caret, previous focus and transcript position |
| They type, then narrow to a project while a response is pending | The scope label changes immediately. Results from the earlier scope cannot replace the new list. | Query generation, current scope and requested page |
| They use arrow keys to inspect results and press Enter | Open the chosen result. Place the matching role in view, clear of the sticky composer. | Selected ID, query, list position and message anchor |
| They go Back and resize the window | Return to the same part of the list. If the row disappeared, focus its nearest surviving neighbor or the search field. | Selection by identity across single-pane and two-pane layouts |
| They close search and resume writing | Restore the previous insertion point. Enter used for search must not propagate into the composer. | Existing draft and exact project or folderless scope |
| They send, then immediately interrupt | Show submission pending until the service acknowledges it. Show Stop only when interruption is supported. Preserve an unresolved state if acknowledgement is lost. | Request identity and last confirmed state. Reconcile before retrying a possible duplicate. |

Use [Material's motion scheme](https://developer.android.com/reference/kotlin/androidx/compose/material3/MotionScheme) to separate movement of surfaces from color or opacity changes. Let the search surface expand from its origin. Reverse from the current position if dismissed during expansion. Keep result baselines still during hover. During streaming, follow the newest reply only while the reader remains at the end. Offer a way back to the latest message after they scroll up. Reduced motion should preserve the same state changes and focus transitions without requiring visible movement.

## Diagnose generic generated design by behavior

[Microsoft Research's analysis of design homogenization](https://www.microsoft.com/en-us/research/publication/interrogating-design-homogenization-in-web-vibe-coding/) examines risks in generated web design. It offers no visual test for authorship. For an actionable review of “AI slop”, name the user cost and try a repair.

| Failure to look for | Repair to compare | What to measure |
| --- | --- | --- |
| Every row looks important. Primary buttons, colored cards and badges compete with the answer. | Keep one selected surface. Use typography and spacing for remaining rows. Reserve strong color for the current actionable decision. | Time to identify the active chat and the next valid action |
| A beautiful demo uses four unique titles and identical short replies. | Insert near-duplicates, long translated labels, old archives and missing projects. Put the distinguishing words inside the excerpt. | Wrong conversations opened before reaching the target |
| Searching produces an impressive freshly generated summary. The earlier wording is gone. | Show the original excerpt, speaker and timestamp. Make generation a separate explicit action. | Whether the person can quote the exact answer and identify its source |
| The UI celebrates completion as soon as the model says “done”. | Separate the assistant's statement from the recorded outcome of a file operation. Surface pending or failed outcomes beside the relevant action. | Whether someone can distinguish confirmed, failed and unresolved changes |
| On every incoming token, the page rearranges itself. | Reserve action space, append in place and preserve the reader's scroll anchor. | Lost reading position, moving click targets and repeated announcements |

## Run a reproducible review

Use synthetic conversations and a simulated service. Record the build, viewport, font scale, input method, motion preference, fixture revision and actual outcome. Adjust these sample inputs to the scale of the product.

**Prepare the fixture.** Create the two Team lunch rows above. In Rivage, repeat the café name in both roles of turn 3 and put an unrelated final exchange in turn 4. Add a private tool result containing a unique sentinel. Add 1,000 unrelated conversations spanning several pages and a draft in a third scope. Prepare one verified continuation and a second case where the original gains an independent reply.

1. Ask a first-time participant to find the Friday reservation code without giving them a shortcut. Record the first control tried, wrong opens, time to the exact answer and whether they can name the source. Repeat with a different target, giving only an approximate date.
2. Run the same task keyboard-only. Verify the archived Rivage answer opens at turn 3, Back restores the same results, and closing search leaves the draft and caret intact. Check visible keyboard focus behind sticky surfaces using [WCAG's focus-obscuration explanation](https://www.w3.org/WAI/WCAG22/Understanding/focus-not-obscured-minimum.html) as an accessibility reference.
3. Delay the first query until after the second completes. Change scope mid-request. Disconnect during pagination. Search the private sentinel. Inspect the simulated provider's request count before and after the entire browse flow. Expect zero additional provider requests, zero leaked sentinel matches and no stale or falsely empty result.
4. Open two windows on the fixture. Rename in one and pin in the other. Restart and verify both edits. Archive and restore. Change the original of a continued chat independently. Verify each divergent conversation can be opened.
5. Record an expanded and a compact window. Repeat with large text, light and dark themes, reduced motion and a long localized title. Interrupt search expansion halfway. Inspect the first response to input, the reversal and the settled state frame by frame. Check for clipped words, displaced focus, accidental sends and scroll jumps.

Report failures by task and state. A fast median can hide a single lost draft. Treat an unintended send, cross-scope disclosure, wrong project grant or lost draft as a release blocker for this proposed workflow. Keep one failing fixture for each repair and rerun it after the visual design changes.
