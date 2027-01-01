package dev.kepik.mobile.ui.workspace

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import dev.kepik.mobile.R
import dev.kepik.mobile.data.AttachmentNotice
import dev.kepik.mobile.data.ModelFact
import dev.kepik.mobile.data.ModelOverride
import dev.kepik.mobile.data.ProviderModelItem
import dev.kepik.mobile.data.REASONING_FIELDS
import dev.kepik.mobile.data.REASONING_LEVELS
import dev.kepik.mobile.data.ReasoningState
import dev.kepik.mobile.ui.components.ChoicePill
import dev.kepik.mobile.ui.components.KepikIcons
import dev.kepik.mobile.ui.components.KepikSymbol
import java.util.Locale

// ---------------------------------------------------------------------------
// Reasoning effort
// ---------------------------------------------------------------------------

private fun normalizedLevel(level: String): String =
  level.trim().lowercase(Locale.ROOT).let { if (it.isEmpty() || it == "auto") "default" else it }

/** The daemon's exact list, or the list built from the levels for an older daemon. */
internal fun reasoningChoices(reasoning: ReasoningState): List<String> =
  reasoning.choices?.map(::normalizedLevel)?.distinct()
    ?: (listOf("default", "off") + reasoning.levels.map(::normalizedLevel)).distinct()

/** What the person chose. `effort` is only what that choice resolves to. */
internal fun selectedReasoning(reasoning: ReasoningState): String = normalizedLevel(reasoning.`override`)

/** The level Kepik sends while the choice is Auto. Null when it sends none. */
private fun autoLevel(reasoning: ReasoningState): String? =
  reasoning.effort?.let(::normalizedLevel)?.takeIf { selectedReasoning(reasoning) == "default" && it != "default" && it != "off" }

/** An older daemon explains nothing, so a model without levels shows nothing there. */
internal fun showsReasoning(reasoning: ReasoningState?): Boolean =
  reasoning != null &&
    (reasoning.supported || reasoning.levels.isNotEmpty() || reasoning.configurable || reasoning.choices != null)

@Composable
internal fun reasoningLevelLabel(level: String): String =
  when (normalizedLevel(level)) {
    "default" -> stringResource(R.string.reasoning_auto)
    "off" -> stringResource(R.string.reasoning_off)
    "none" -> stringResource(R.string.reasoning_none)
    "minimal" -> stringResource(R.string.reasoning_minimal)
    "low" -> stringResource(R.string.reasoning_low)
    "medium" -> stringResource(R.string.reasoning_medium)
    "high" -> stringResource(R.string.reasoning_high)
    "xhigh" -> stringResource(R.string.reasoning_xhigh)
    "max" -> stringResource(R.string.reasoning_max)
    "on" -> stringResource(R.string.reasoning_on)
    else -> level.replaceFirstChar { it.uppercase() }
  }

/** The only effort control: the model picker, the provider's list and the legacy sheet share it. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ReasoningEffortSelector(
  reasoning: ReasoningState,
  enabled: Boolean,
  onSelectReasoning: (String) -> Unit,
  modifier: Modifier = Modifier,
  onSetLevels: (() -> Unit)? = null,
) {
  val adjustable = reasoning.supported || reasoning.levels.isNotEmpty()
  Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
    Text(
      text = stringResource(R.string.session_options_reasoning),
      style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
      color = MaterialTheme.colorScheme.primary,
      modifier = Modifier.semantics { heading() },
    )
    if (adjustable) {
      val current = selectedReasoning(reasoning)
      val sent = autoLevel(reasoning)
      FlowRow(
        modifier = Modifier.fillMaxWidth().selectableGroup(),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
      ) {
        reasoningChoices(reasoning).forEach { level ->
          ChoicePill(
            label =
              if (level == "default" && sent != null) {
                stringResource(R.string.model_fact_auto_field, reasoningLevelLabel(sent))
              } else {
                reasoningLevelLabel(level)
              },
            selected = level == current,
            enabled = enabled,
            onClick = { onSelectReasoning(level) },
          )
        }
      }
      if (current == "default" && reasoning.choices != null) {
        val default = reasoning.serviceDefault?.takeIf { it.isNotBlank() }
        SupportingText(
          when {
            sent != null -> stringResource(R.string.reasoning_auto_help_sent, reasoningLevelLabel(sent))
            default != null -> stringResource(R.string.reasoning_auto_help_default, reasoningLevelLabel(default))
            else -> stringResource(R.string.reasoning_auto_help)
          },
        )
      }
      when (reasoning.origin) {
        "verified" -> SupportingText(stringResource(R.string.reasoning_origin_verified))
        "reported" -> SupportingText(stringResource(R.string.reasoning_origin_reported))
        "standard" -> SupportingText(stringResource(R.string.reasoning_origin_standard))
        "manual" -> SupportingText(stringResource(R.string.reasoning_origin_manual))
      }
    } else {
      SupportingText(
        stringResource(
          if (reasoning.configurable) R.string.reasoning_unknown_levels else R.string.reasoning_no_levels,
        ),
      )
    }
    if (reasoning.configurable && onSetLevels != null) {
      TextButton(onClick = onSetLevels, enabled = enabled) {
        Text(stringResource(R.string.reasoning_set_levels))
      }
    }
  }
}

@Composable
private fun SupportingText(text: String) {
  Text(
    text = text,
    style = MaterialTheme.typography.bodySmall,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
  )
}

// ---------------------------------------------------------------------------
// Model facts set by hand
// ---------------------------------------------------------------------------

private val INPUT_FACTS = listOf(ModelFact.Vision, ModelFact.Video, ModelFact.Audio, ModelFact.File)

@Composable
private fun factLabel(fact: ModelFact): String =
  stringResource(
    when (fact) {
      ModelFact.Vision -> R.string.model_fact_images
      ModelFact.Video -> R.string.model_fact_video
      ModelFact.Audio -> R.string.model_fact_audio
      ModelFact.File -> R.string.model_fact_files
      ModelFact.Tools -> R.string.model_fact_tools
      ModelFact.Reasoning -> R.string.model_fact_reasoning
    },
  )

/** Auto / Yes / No for each fact of [row]. [onChange] receives the whole new choice. */
@Composable
internal fun ModelOverrideEditor(
  row: ProviderModelItem,
  enabled: Boolean,
  onChange: (ModelOverride) -> Unit,
  modifier: Modifier = Modifier,
) {
  val overrides = row.overrides
  var advanced by rememberSaveable(row.id) { mutableStateOf(overrides.reasoningField != null) }
  Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(14.dp)) {
    SupportingText(stringResource(R.string.model_details_note))
    EditorSection(stringResource(R.string.model_details_inputs)) {
      INPUT_FACTS.forEach { fact ->
        FactControl(row, fact, enabled) { onChange(overrides.with(fact, it)) }
      }
    }
    EditorSection(stringResource(R.string.model_details_abilities)) {
      FactControl(row, ModelFact.Tools, enabled) { onChange(overrides.with(ModelFact.Tools, it)) }
      if (row.reasoningConfigurable == false) {
        NativeReasoningDetails(row)
      } else {
        FactControl(row, ModelFact.Reasoning, enabled) { onChange(overrides.with(ModelFact.Reasoning, it)) }
        val adjustable = enabled && overrides.facts[ModelFact.Reasoning] != false
        LevelsControl(
          row = row,
          enabled = adjustable,
          onChange = { onChange(overrides.copy(reasoningLevels = it)) },
        )
        if (row.reasoningProtocol != "gemini") {
          AdvancedHeader(open = advanced, onToggle = { advanced = !advanced })
          if (advanced) {
            FieldControl(row, adjustable) { onChange(overrides.withField(it)) }
          }
        }
      }
    }
  }
}

@Composable
private fun NativeReasoningDetails(row: ProviderModelItem) {
  val value =
    when (row.reasoning) {
      true -> stringResource(R.string.model_fact_yes)
      false -> stringResource(R.string.model_fact_no)
      null -> stringResource(R.string.model_fact_not_reported)
    }
  Text(
    stringResource(R.string.model_fact_choice, factLabel(ModelFact.Reasoning), value),
    style = MaterialTheme.typography.bodyLarge,
  )
  if (row.reasoningLevels.isNotEmpty()) {
    SupportingText(row.reasoningLevels.map { reasoningLevelLabel(it) }.joinToString(", "))
  }
  SupportingText(stringResource(R.string.model_native_reasoning))
}

@Composable
private fun EditorSection(title: String, content: @Composable () -> Unit) {
  Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
    Text(
      text = title,
      style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
      color = MaterialTheme.colorScheme.primary,
      modifier = Modifier.semantics { heading() },
    )
    Surface(
      shape = RoundedCornerShape(20.dp),
      color = MaterialTheme.colorScheme.surfaceContainer,
      modifier = Modifier.fillMaxWidth(),
    ) {
      Column(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
      ) {
        content()
      }
    }
  }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ChoiceGroup(title: String, provenance: String, single: Boolean = true, content: @Composable () -> Unit) {
  Column {
    Row(
      modifier = Modifier.fillMaxWidth(),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
      Text(
        text = title,
        style = MaterialTheme.typography.bodyLarge,
        color = MaterialTheme.colorScheme.onSurface,
      )
      SupportingText(provenance)
    }
    FlowRow(
      modifier = Modifier.fillMaxWidth().then(if (single) Modifier.selectableGroup() else Modifier),
      horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
      content()
    }
  }
}

@Composable
private fun GroupPill(
  group: String,
  label: String,
  selected: Boolean,
  enabled: Boolean,
  multiple: Boolean = false,
  onClick: () -> Unit,
) {
  ChoicePill(
    label = label,
    selected = selected,
    enabled = enabled,
    multiple = multiple,
    description = stringResource(R.string.model_fact_choice, group, label),
    onClick = onClick,
  )
}

@Composable
private fun FactControl(
  row: ProviderModelItem,
  fact: ModelFact,
  enabled: Boolean,
  onSet: (Boolean?) -> Unit,
) {
  val title = factLabel(fact)
  val chosen = row.overrides.facts[fact]
  val service = row.serviceFact(fact)
  ChoiceGroup(
    title = title,
    provenance =
      stringResource(
        when {
          chosen != null -> R.string.model_fact_set_by_you
          service != null -> R.string.model_fact_reported
          else -> R.string.model_fact_not_reported
        },
      ),
  ) {
    val auto =
      if (service == null) stringResource(R.string.model_fact_auto)
      else
        stringResource(
          R.string.model_fact_auto_service,
          stringResource(if (service) R.string.model_fact_word_yes else R.string.model_fact_word_no),
        )
    GroupPill(title, auto, chosen == null, enabled) { onSet(null) }
    GroupPill(title, stringResource(R.string.model_fact_yes), chosen == true, enabled) { onSet(true) }
    GroupPill(title, stringResource(R.string.model_fact_no), chosen == false, enabled) { onSet(false) }
  }
}

/** Adds or removes one level, in display order. Removing the last one returns to Auto. */
internal fun toggleLevel(current: List<String>?, level: String): List<String>? {
  val now = current.orEmpty()
  val next = if (level in now) now - level else now + level
  return next.sortedBy { REASONING_LEVELS.indexOf(it).let { at -> if (at < 0) Int.MAX_VALUE else at } }.ifEmpty { null }
}

/** Mirrors ReasoningField::accepts. With an automatic field the daemon selects the encoder. */
private fun fieldAccepts(field: String?, level: String): Boolean =
  when (field) {
    "thinking", "enable_thinking" -> level == "none" || level == "on"
    "reasoning_effort" -> level != "on"
    else -> true
  }

/** Levels the new field cannot send go back to Auto. */
internal fun ModelOverride.withField(field: String?): ModelOverride =
  copy(
    reasoningField = field,
    reasoningLevels = reasoningLevels?.takeIf { levels -> levels.all { fieldAccepts(field, it) } },
  )

/** The levels to offer. `on` only makes sense for the fields that switch reasoning on or off. */
internal fun offeredLevels(row: ProviderModelItem): List<String> {
  if (row.reasoningProtocol == "gemini") return listOf("minimal", "low", "medium", "high", "xhigh")
  val known = row.serviceLevels + row.overrides.reasoningLevels.orEmpty()
  val switches = row.reasoningField in listOf("reasoning", "thinking", "enable_thinking")
  return (REASONING_LEVELS.filter { it != "on" || switches || it in known } + known)
    .distinct()
    .filter { fieldAccepts(row.overrides.reasoningField, it) }
}

@Composable
private fun LevelsControl(row: ProviderModelItem, enabled: Boolean, onChange: (List<String>?) -> Unit) {
  val title = stringResource(R.string.model_levels_title)
  val chosen = row.overrides.reasoningLevels
  val service = row.serviceLevels
  ChoiceGroup(
    title = title,
    single = false,
    provenance =
      stringResource(
        when {
          chosen != null -> R.string.model_fact_set_by_you
          service.isEmpty() -> R.string.model_fact_not_reported
          row.reasoningOrigin == "standard" -> R.string.model_fact_usual_levels
          else -> R.string.model_fact_reported
        },
      ),
  ) {
    val names = service.map { reasoningLevelLabel(it) }
    val auto =
      if (names.isEmpty()) stringResource(R.string.model_fact_auto)
      else stringResource(R.string.model_fact_auto_field, names.joinToString(", "))
    GroupPill(title, auto, chosen == null, enabled) { onChange(null) }
    val offered = offeredLevels(row)
    offered.forEach { level ->
      GroupPill(
        group = title,
        label = reasoningLevelLabel(level),
        selected = chosen != null && level in chosen,
        enabled = enabled,
        multiple = true,
      ) {
        onChange(toggleLevel(chosen?.filter { it in offered }, level))
      }
    }
  }
}

@Composable
private fun AdvancedHeader(open: Boolean, onToggle: () -> Unit) {
  val state = stringResource(if (open) R.string.state_expanded else R.string.state_collapsed)
  Row(
    modifier =
      Modifier.fillMaxWidth()
        .clip(RoundedCornerShape(12.dp))
        .clickable(role = Role.Button, onClick = onToggle)
        .semantics { stateDescription = state }
        .heightIn(min = 48.dp),
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(8.dp),
  ) {
    Text(
      text = stringResource(R.string.model_advanced),
      style = MaterialTheme.typography.labelLarge,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.weight(1f),
    )
    KepikSymbol(
      glyph = KepikIcons.CARET_RIGHT,
      contentDescription = null,
      size = 18.dp,
      tint = MaterialTheme.colorScheme.onSurfaceVariant,
      modifier = Modifier.rotate(if (open) 90f else 0f),
    )
  }
}

@Composable
private fun FieldControl(row: ProviderModelItem, enabled: Boolean, onChange: (String?) -> Unit) {
  val title = stringResource(R.string.model_field_title)
  val chosen = row.overrides.reasoningField
  ChoiceGroup(
    title = title,
    provenance = if (chosen != null) stringResource(R.string.model_fact_set_by_you) else "",
  ) {
    val auto = stringResource(R.string.model_fact_auto_field, row.serviceField ?: REASONING_FIELDS.first())
    GroupPill(title, auto, chosen == null, enabled) { onChange(null) }
    REASONING_FIELDS.forEach { field ->
      GroupPill(title, field, chosen == field, enabled) { onChange(field) }
    }
  }
  SupportingText(stringResource(R.string.model_field_help))
  if (row.overrides.reasoningLevels != null) SupportingText(stringResource(R.string.model_field_resets))
}

// ---------------------------------------------------------------------------
// Attachment notices
// ---------------------------------------------------------------------------

@Composable
internal fun attachmentNoticeText(notice: AttachmentNotice): String =
  stringResource(
    when (notice) {
      AttachmentNotice.ImagesRefused -> R.string.notice_images_refused
      AttachmentNotice.ImagesUnsupported -> R.string.notice_images_unsupported
      AttachmentNotice.ImagesNotSendable -> R.string.notice_images_not_sendable
      AttachmentNotice.VideoNameOnly -> R.string.notice_video_name_only
      AttachmentNotice.AudioNameOnly -> R.string.notice_audio_name_only
      AttachmentNotice.FileNameOnly -> R.string.notice_file_name_only
    },
  )

/** Says what the current model will not receive, before the message is sent. */
@Composable
internal fun AttachmentNotices(notices: List<AttachmentNotice>, modifier: Modifier = Modifier) {
  val colors = MaterialTheme.colorScheme
  Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
    notices.forEach { notice ->
      val refused = notice == AttachmentNotice.ImagesRefused
      val tint = if (refused) colors.error else colors.onSurfaceVariant
      Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        KepikSymbol(
          glyph = if (refused) KepikIcons.WARNING else KepikIcons.INFO,
          contentDescription = null,
          size = 16.dp,
          tint = tint,
        )
        Text(
          text = attachmentNoticeText(notice),
          style = MaterialTheme.typography.bodySmall,
          color = tint,
        )
      }
    }
  }
}
