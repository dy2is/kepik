# Content for a global interface

[Guide](README.md) · [Typography](typography.md) · [Interaction and access](interaction.md) · [Layout](layout.md) · [Review](review.md)

Start with the decision. A person sees **Try again** after a connection loss. Can the server have received the first order? If so, the most useful words may be **Check order status**. The design needs a way to check.

Use [Material content design](https://m3.material.io/foundations/content-design/overview), [writing for accessibility](https://m3.material.io/foundations/writing) and [writing practices](https://m3.material.io/foundations/writing/best-practices). The examples and editorial decisions below are starting points for a product team. Verify every promise against the actual behavior, including what happens after a restart.

## Put each fact where it helps

| Surface | Write for | Worked example |
| --- | --- | --- |
| Heading | Orientation or the decision | **Who can see this album?** |
| Field label | A name that remains after typing | **Album name** |
| Supporting text | A constraint or consequence needed before acting | **People with the link can view and download photos.** |
| Placeholder | An optional example of the expected form | **Summer in Lima** |
| Choice | The resulting state | **Only me**, **Anyone with the link** |
| Action | The next actual operation | **Create link** before creation, **Copy link** afterward |
| Status | A meaningful change | **Link copied** after the clipboard accepts it |
| Empty result | Scope and a way forward | **No albums match “Lima”.** Offer **Clear filters** if filters are active. |

**Edit in passes.** First remove duplicated facts across heading, explanation and action. Next remove promotional claims and instructions that merely repeat a control. Then read only the headings, links and action names in order. Finally cover the icons and check whether each label still distinguishes its action. See [WAI writing tips](https://www.w3.org/WAI/tips/writing/) and [labels and instructions](https://www.w3.org/WAI/WCAG22/Understanding/labels-or-instructions.html).

## English style and word choice

Follow the [Material style guide](https://m3.material.io/foundations/content-design/style-guide), [grammar and punctuation](https://m3.material.io/foundations/content-design/style-guide/grammar-and-punctuation) and [word choice](https://m3.material.io/foundations/content-design/style-guide/word-choice). Agree on terms across the visible UI, shortcuts, accessible names, help and translations.

- Use sentence case for English headings, labels and actions. Preserve names, filenames, code and brand spellings. Use a direct verb for an action and a noun for a destination. **Export report** and **Exports** serve different jobs.
- Prefer active voice when the actor matters. **Jordan shared this folder with you** identifies the sender. **Changes saved** works when the outcome matters. Use **you** when it clarifies responsibility. Identify the app, account or organization when **we** would be ambiguous.
- Omit final periods on short labels and headings. Punctuate complete explanatory sentences. Use a question mark for a real question. Keep exclamation marks rare. Follow the platform's convention for an action that requires more input, such as **Save as…**. Keep this intentional ellipsis distinct from clipped text.
- Give choices parallel grammar. Pair **Keep draft** with **Discard draft**. Avoid bare **Yes** and **No** after a negatively phrased question. For switches, name the setting so both values make sense.
- Use concrete, familiar words. Replace **Initiate synchronization** with **Sync now** when people know the term. Prefer **Open settings** to **Click here**. Name a control before mentioning a visual cue. Instructions based only on position, color or sound fail when the layout or input changes. See [sensory characteristics](https://www.w3.org/WAI/WCAG22/Understanding/sensory-characteristics.html).
- Match tone to stakes. A greeting can be warm. A rejection or data loss calls for calm, specific language. Remove **Oops**, **just**, blame, jokes and speculative causes. Avoid claiming work is easy.

**Example product vocabulary.** Choose verbs that describe different effects. If two labels below would perform the same operation in your product, consolidate them.

| Verb | Meaning a person can rely on | Misleading use |
| --- | --- | --- |
| **Open** | Show an existing item | Silently grant ongoing access |
| **Remove from album** | End membership while keeping the photo | Delete the original |
| **Move to trash** | Place the item somewhere recoverable | Promise recovery after permanent erasure |
| **Delete permanently** | Erase the named object with no product recovery | Hide an item from a list |
| **Stop** | Request that ongoing work stop | Promise to reverse completed steps |
| **Undo** | Reverse the specified change | Close a notice while leaving the change in place |

## Write for translation and inclusion

Read [global writing](https://m3.material.io/foundations/content-design/global-writing), [global word choice](https://m3.material.io/foundations/content-design/global-writing/word-choice), [Google's translation guidance](https://developers.google.com/style/translation) and [inclusive wording](https://developers.google.com/style/inclusive-documentation). Start with people and languages the product serves.

1. **Avoid hidden assumptions.** Use roles such as **account owner** when gender is unknown. Ask for the name the product needs and preserve spelling, spacing and order. A required family name can exclude people with one name. Use [international name guidance](https://www.w3.org/International/questions/qa-personal-names). Respect communities' preferences for self-description.
2. **Make references travel.** Replace idioms, sports metaphors, local holidays and **this summer** with the actual action or a localized date. Replace **blacklist** with **blocked addresses** when that is what the list contains. Spell out uncommon abbreviations. Keep familiar technical terms when the intended audience uses them.
3. **Give translators the whole message.** Store complete strings with named arguments. Include context, the speaker, the control, the effect, example values and a screenshot or width constraint. Separate the noun **Archive** from the verb **Archive** even where the English matches. A French destination could be **Archives**, its action **Archiver**.
4. **Format data for the locale.** Use locale-aware numbers, dates, currency, units, lists, relative time and plural rules. State the time zone for a deadline when viewers may be elsewhere. Keep a precise date available behind **Yesterday**. Keep commands, paths and identifiers intact during display and copy.
5. **Support mixed language and direction.** Set the [page language](https://www.w3.org/WAI/WCAG22/Understanding/language-of-page.html) and identify [language changes](https://www.w3.org/WAI/WCAG22/Understanding/language-of-parts.html) for substantial passages. Isolate inserted names and paths in surrounding prose. On the web use [bidirectional isolation](https://www.w3.org/International/articles/inline-bidi-markup/) such as `<bdi>` or an appropriate `dir="auto"` wrapper. Use native equivalents elsewhere. Keep punctuation belonging to the sentence outside the isolated value. Test keyboard editing and copy in both directions.

### Worked resource

An album search returns a known count. Keep the zero result actionable. Supply a separate state for an unavailable count. Here is an English [ICU MessageFormat](https://unicode-org.github.io/icu/userguide/format_parse/messages/) example.

```text
{count, plural,
  =0 {No photos match “{query}”.}
  one {# photo matches “{query}”.}
  other {# photos match “{query}”.}
}
```

`=0` is an explicit product choice. The remaining categories depend on the language and number. Consult [Unicode plural rules](https://www.unicode.org/cldr/charts/latest/supplemental/language_plural_rules.html). Let translators add the required branches and reorder values. Render the query as escaped, directionally isolated text. Test 0, 1, 2, 3, 11, 21 and 101, plus fractions for quantities that allow them. Verify the formatter's result with a fluent reviewer. An English singular/plural switch cannot express every locale.

## Explain failure and recovery

Distinguish an invalid input, a refused operation, a partial result and an unknown outcome. State what happened, what remains and the next safe action. Include a cause only when known. Place a field error beside its input and associate it programmatically. For several invalid fields, provide a navigable summary and retain valid input. See [error identification](https://www.w3.org/WAI/WCAG22/Understanding/error-identification.html), [correction suggestions](https://www.w3.org/WAI/WCAG22/Understanding/error-suggestion.html) and [form notifications](https://www.w3.org/WAI/tutorials/forms/notifications/).

| Evidence | Example copy | Next action |
| --- | --- | --- |
| A name exceeds a known limit | **Use 40 characters or fewer.** | Keep the name editable and use the same counting rule as validation. |
| No destination permission | **You can view this folder but can’t save here.** | **Choose another folder** |
| A draft is only in memory | **Couldn’t send. Your draft is still in this window.** | **Copy draft** or retry if delivery was ruled out |
| Some transfers succeeded | **8 of 10 photos uploaded. Two files were too large.** | **Review 2 files** and leave the eight successes intact |
| A connection dropped after submission | **We couldn’t confirm the order. Check its status before ordering again.** | **Check order status** |
| Cancellation occurred after a write | **Import stopped. The 4 saved photos are still in the album.** | **View album** |

**Before a consequential action**, name the object, scope, consequence and recovery. If names repeat, give enough context to tell them apart. Pair a specific confirmation with a safe exit. For particularly sensitive operations, consider a reversible change, validation or a review step as described in [WCAG error prevention](https://www.w3.org/WAI/WCAG22/Understanding/error-prevention-legal-financial-data.html). Keep secrets and raw service responses out of user-facing errors. Offer safe details for diagnosis when useful.

## Describe images by purpose

Use [Material alt text](https://m3.material.io/foundations/content-design/alt-text) and the [WAI decision tree](https://www.w3.org/WAI/tutorials/images/decision-tree/). Ask what meaning or operation would disappear if the image were unavailable. The same image can have different alternatives in different contexts.

| Context | Treatment |
| --- | --- |
| A flourish beside a complete welcome message | Mark it [decorative](https://www.w3.org/WAI/tutorials/images/decorative/). On the web use `alt=""` for a decorative `img`. In native code omit it from the accessibility tree. |
| A folder symbol is the only content of a button | Give the [control a functional name](https://www.w3.org/WAI/tutorials/images/functional/) such as **Add folder**. Avoid a second spoken label for the glyph. |
| A photo helps identify the right entrance | Describe the relevant feature. **The entrance is under the clock, beside the ramp.** Omit guesses about people, mood or identity. |
| A screenshot contains an essential instruction | Put the procedure in real text. Describe any remaining visual distinction that helps locate the control. |
| A chart supports a decision | Give a concise finding, such as **Upload failures fell from 12 to 3 in May.** Provide the scale, periods and values in an adjacent accessible table or [long description](https://www.w3.org/WAI/tutorials/images/complex/). |

Localize alternatives with the rest of the interface. Read the surrounding text and the alternative together. Remove duplicate captions, filenames, repeated roles and details irrelevant to the task. State the medium when it changes the meaning, such as a reconstruction compared with a photograph.

## Preserve meaning when space runs out

Apply [Material text resizing](https://m3.material.io/foundations/writing/text-resizing) and [text truncation](https://m3.material.io/foundations/writing/text-truncation). Measure actual shaped text using the selected font, script, weight, text scale and available width. [Translation expansion](https://www.w3.org/International/articles/article-text-size) varies substantially, especially for short labels.

1. **Reflow first.** Let fields, labels, errors and actions grow or wrap. Move secondary details to the next line. Let the body scroll. Keep the primary action reachable. Recheck diacritics, descenders and scripts with tall marks.
2. **Edit for meaning.** Remove repetition and offer a translator-approved shorter label where appropriate. Preserve verbs, negation, amounts, units, access scope and irreversible consequences. Avoid shrinking text to fit a fixed box.
3. **Truncate only recoverable details.** End ellipsis can work for a preview. A middle omission can preserve a meaningful filename extension. Keep the distinguishing part visible. For `Lima/2025/final.pdf` and `Lima/2026/final.pdf`, **…/final.pdf** loses the only difference. Show the year, wrap or add a parent label.
4. **Make the full value available.** Provide reachable details or expansion for touch, keyboard and assistive users. A hover tooltip alone fails this test. Let people inspect the full destination before confirming. Copy the full underlying value. If truncation is custom, respect [extended grapheme boundaries](https://www.unicode.org/reports/tr29/) and remeasure the shaped result.

**Web AA probes.** Check [text resizing](https://www.w3.org/WAI/WCAG22/Understanding/resize-text.html) to 200% without losing content or function, with the criterion's exceptions. Check [reflow](https://www.w3.org/WAI/WCAG22/Understanding/reflow.html) at 320 CSS px wide for vertical scrolling or 256 CSS px high for horizontal scrolling. Isolate content whose meaning genuinely requires two dimensions. For applicable markup and scripts, apply the [text spacing overrides](https://www.w3.org/WAI/WCAG22/Understanding/text-spacing.html) together. Use 1.5 times the font size for line height, 2 times for paragraph spacing, 0.12 times for letter spacing and 0.16 times for word spacing. Use these overrides to test resilience while keeping the product’s own default type settings.

**Native probes.** Use the platform's largest supported text settings. [Android 14 introduced nonlinear scaling to 200%](https://developer.android.com/about/versions/14/features). A single multiplier can mispredict the relationship between headings and body text. Test [English XA and Arabic XB pseudolocales](https://developer.android.com/guide/topics/resources/pseudolocales) or equivalents, then real translations, a right-to-left script, a long compound word and an emoji sequence.

## Decide whether to interrupt

Use [Material notifications](https://m3.material.io/foundations/content-design/notifications) and [Android notification design](https://developer.android.com/design/ui/mobile/guides/home-screen/notifications). Choose the least disruptive channel that still lets the person act in time.

| Situation | Product decision |
| --- | --- |
| A visible action succeeds | Update the affected surface. Add a brief [status announcement](https://www.w3.org/WAI/WCAG22/Understanding/status-messages.html) if the change is otherwise hard to discover. |
| A routine action can be undone | Offer a brief message with **Undo** and a durable recovery route if missing the time window matters. Consider [timing requirements](https://www.w3.org/WAI/WCAG22/Understanding/timing-adjustable.html). |
| Progress changes often | Update one existing record. Announce milestones and completion. Avoid speaking every percentage or creating a stack of notices. |
| Someone must correct a problem | Keep the message at the affected object. Reserve an interruptive [alert](https://www.w3.org/WAI/ARIA/apg/patterns/alert/) for genuinely urgent changes. A decision requiring focus needs an operable dialog. |
| Background work finishes | If the person opted in and the event matters away from the product, send one system notification linked to the exact result. Retain the result in the app if notifications are unavailable. |

**Write the compact version first.** Example title **Export ready**. Body **12 photos exported.** Action **View export**. On a shared lock screen, omit sensitive titles, paths and previews. Group repeated updates. Opening an old notification should check access and explain if the result expired. Dismissing a notice should leave the underlying result intact.

For modern Android targets, account for [notification channels from Android 8](https://developer.android.com/develop/ui/compose/notifications/channels) and [permission for non-exempt notifications from Android 13](https://developer.android.com/develop/ui/compose/notifications/notification-permission). Explain the benefit at a relevant moment. Test denial, muted channels, private previews and duplicate delivery. Follow the host platform's own permission and presentation model.

**Final read-through.** Ask a person using the target language to predict the result before activating each command. Then simulate a timeout, large text and a locked device. Record the exact string, locale, state, expected action and what actually happened. A translation can be grammatical and still lead to the wrong choice.
