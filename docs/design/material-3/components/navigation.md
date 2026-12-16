# Navigation, retrieval and commands

[Component finder](README.md) · [Window classes and panes](../layout.md) · [Conversational workflows](../conversations.md) · [Interaction](../interaction.md)

Sketch the hierarchy first. A **destination** is a place people return to. A **collection** contains objects that can be opened. A **view** changes which members of a collection appear. A **command** changes something. A **query** retrieves an object people cannot currently see.

**Example.** A workspace with Mail, Calendar and Files has three destinations. Within Mail, a list of messages and an open message form list–detail. Unread is a filter. Compose is an action. Search is a retrieval task. Turning all six into navigation items makes it harder to predict what each one does.

## App bars

[Sizes and variants](https://m3.material.io/components/app-bars/specs) · [Placement and scroll](https://m3.material.io/components/app-bars/guidelines) · [Focus](https://m3.material.io/components/app-bars/accessibility)

- Give the leading slot a clear relationship to the hierarchy. Back returns one level, a menu exposes navigation, and close ends a temporary task. Decide what happens to an edited draft before choosing the glyph.
- Use the title to identify the current destination or selection. Support secondary context when it prevents a mistake, such as accounts with similar names. Shorten text at a semantic boundary and offer its complete value in an accessible, discoverable place.
- Start with up to two end actions plus an avatar if relevant. Move low-frequency operations to a labeled menu. Align to the leading and trailing edges of the pane being controlled. Avoid duplicate controls in the title strip and expanded navigation.
- Choose a small or centered bar for dense screens, and a larger title with optional supporting text when arrival matters. On scroll, pin what must remain reachable. If using a collapsing bar, preserve the reading anchor and make elevation changes legible in both themes.
- A desktop window also needs a drag region, resize areas and system controls. Keep these out of the hit areas of app actions. Test double-click maximize, keyboard close, a modal sheet and screen magnification.

**Check.** Tab through the controls in reading order. Listen to the current title once. Hide an action due to resizing while it has focus. Put focus on its equivalent or on the overflow trigger, then verify that the action is still reachable.

## Navigation bar

[Reference](https://m3.material.io/components/navigation-bar/specs) · [Usage](https://m3.material.io/components/navigation-bar/guidelines) · [Scaling](https://m3.material.io/components/navigation-bar/accessibility)

A navigation bar gives compact layouts direct access to a short set of peer destinations. Three to five is a common starting range. Keep stable order and one current destination. Use concise labels with familiar symbols. Give the current item a persistent indicator and a filled symbol when available. Announce its selected state independently of the icon. Announce badges with their owner.

At baseline, use short names that fit. Allow height growth when accessibility scaling makes wrapping necessary. Respect the system gesture region and keyboard. Decide what happens on reselection, for instance returning to the top of a collection. Avoid losing a draft or navigation stack unexpectedly. When all the app has is one conversation surface and search, the product may need no navigation bar.

## Navigation rail

[Configuration](https://m3.material.io/components/navigation-rail/specs) · [Behavior](https://m3.material.io/components/navigation-rail/guidelines) · [Keyboard and labeling](https://m3.material.io/components/navigation-rail/accessibility)

A rail puts top-level destinations on the leading edge and can expand to reveal names and organization. Use a compact rail when the symbols are recognized and horizontal space matters. Expand when users benefit from visible labels. An expandable rail can be persistent beside content or modal over it when the detail needs the space. Keep the menu affordance, destination group and optional creation action distinct.

| Change | Preserve | Recompute |
| --- | --- | --- |
| Bar to rail | Stable destination IDs, one current item, badges and accessibility names | Orientation, placement, labels and navigation insets |
| Rail to expanded presentation | Selected destination, keyboard location and content scroll | Label room, grouping, button extension and supporting width |
| Modal expansion | Current task and trigger identity | Scrim, focus containment, Back and dismissal |
| Window becomes smaller than two readable panes | Chosen object, draft, filters, back history | Which pane is visible and how to return |

Keyboard navigation must expose all destinations, the expansion toggle and any separate actions. Follow native orientation and arrow conventions. Dismiss a modal rail with Escape or Back and return focus. Keep expanded state available programmatically. If the set is tall, allow scrolling without making the current selection unreachable.

**Kepik adaptation.** A long conversation history is a list of objects. Treat the expanded sidebar as a supporting list with a visible search field. A collapsed strip can keep the main commands accessible. Avoid manufacturing a row of destinations named Chat, Code and Agent for one activity. Keep folder authorization and model selection close to the composer, where their consequences are clear.

## Navigation drawer

[Legacy pattern](https://m3.material.io/components/navigation-drawer/guidelines) · [Focus](https://m3.material.io/components/navigation-drawer/accessibility)

Google recommends the expanded rail for updated Expressive designs. When migrating a permanent or dismissible drawer, map the original group order, selection and labels before changing width. Put account and utility actions outside the mutually exclusive destination group. A surviving modal drawer still needs a scrim, an escape route, initial focus inside, scrollable content and focus restoration. Exposing every item again in a bottom bar creates two competing navigation hierarchies.

## Tabs

[Indicators](https://m3.material.io/components/tabs/specs) · [Fixed and scrollable tabs](https://m3.material.io/components/tabs/guidelines) · [Input](https://m3.material.io/components/tabs/accessibility)

Tabs separate sibling panels in one context. Use primary tabs for the principal collections and secondary tabs for a more local subdivision. Keep their order meaningful. A heading and selected tab should answer “where am I?” together. Avoid stacks of tab strips where changing one silently changes the meaning of the next.

- Fixed tabs divide the available width when all labels fit. Scrollable tabs preserve useful names and can reveal offscreen choices as the active tab changes. Offer pointer and keyboard access without relying on swipe.
- For primary tabs, align the short rounded indicator with the content. The reference has a 24dp minimum length and a 2dp inset at each end. Secondary indicators can span the item. Differentiate selection and keyboard focus.
- Retain scroll and editing state for each panel when that aids resumption. A loading panel needs real feedback. Where arrow focus triggers expensive work, support an explicit activation model compatible with the host framework. On web, follow the [WAI tabs pattern](https://www.w3.org/WAI/ARIA/apg/patterns/tabs/).

**Decision.** “Recent”, “Shared” and “Starred” may warrant separate panels if each is a stable workspace. “Unread” plus “With attachments” are independently combinable filters, which is a good case for chips.

## Search

[Collapsed and expanded specs](https://m3.material.io/components/search/specs) · [Query behavior](https://m3.material.io/components/search/guidelines) · [Access](https://m3.material.io/components/search/accessibility)

A search bar gives repeated discovery high visibility. A named search icon is appropriate when search is secondary or space is scarce. Start with a clear label and optional shortcut. When activated, put the caret in the field and show recent, suggested or filtered content only if it helps the person. A search result should include enough evidence to recognize the object before opening it.

The common reference starts at 56dp high, with a 360–720dp width range when space allows. An expansion can reduce external margins from 24 to 12dp while retaining the icon and text insets. At narrower widths, use the whole available surface and prioritize query and exit. Give the clear button an independent target. Maintain a distinct way to dismiss and return to the previous task.

### Result contract

1. Preserve the current selection and unsent text outside the search surface. Explicitly decide whether the query should survive a return.
2. Start a new search generation on change. Debounce only expensive work. Keep typing immediate. Cancel or ignore stale results, including the first reply in A → B → A.
3. Identify pending, partial, unavailable, zero and complete results. Announce significant changes politely. Keep the selected **object** stable as rankings change. A highlighted query match and a keyboard cursor need different treatment.
4. Let arrows inspect matches, Enter open the intended object, Tab reach filters and per-row actions, and Escape close the innermost open layer. Check IME composition and screen-reader activation.
5. Scroll to the match and identify it using a second cue alongside color. If the object is missing, show a recoverable message. Looking at results must never change file access.

**Worked example.** Three search results named “April review” have different projects. Show the matched line, the shortest differentiating part of each path and the last useful date. If the same phrase is present in two turns, pick a deterministic one and reveal that exact turn. Keep a second way to browse when the remembered words are approximate. See [conversation retrieval](../conversations.md) for ranking, archive and data boundaries.

## Menus

[Menu anatomy](https://m3.material.io/components/menus/specs) · [Use and placement](https://m3.material.io/components/menus/guidelines) · [Input and focus](https://m3.material.io/components/menus/accessibility)

Anchor a short list of commands to the control or object it affects. Make the most common actions immediate. Preserve alignment between labels, optional icons, checkmarks, shortcuts and submenu arrows. Reserve sections and gaps for meaningful groups. Keep destructive decisions clear and place irreversible actions away from routine ones.

**Desktop.** Support an explicit trigger and, where useful, right-click and the context-menu key or Shift+F10. A context click on a row must operate on that row even if a different object was selected earlier. Anchor near the pointer or focused row and flip or clamp at window edges. Escape dismisses one layer. Return to the trigger if it survives or the next sensible object after removing a row. Check arrow movement, typeahead where supported, keyboard activation and pointer travel into submenus.

**Small layout.** When labels need descriptions or the list is long, use a sheet or searchable list. Avoid nested menus for primary workflows. Keep the same action IDs, permissions and confirmation rules across presentations.
