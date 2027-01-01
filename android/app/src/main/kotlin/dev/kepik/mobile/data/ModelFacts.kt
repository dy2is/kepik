package dev.kepik.mobile.data

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject

/** A yes/no fact about a model. The wire name is also the override key. */
enum class ModelFact(val wire: String) {
  Vision("vision"),
  Video("video"),
  Audio("audio"),
  File("file"),
  Tools("tools"),
  Reasoning("reasoning"),
}

/** Reasoning levels in display order. `on` belongs to on/off services. */
val REASONING_LEVELS: List<String> =
  listOf("none", "minimal", "low", "medium", "high", "xhigh", "max", "on")

/** Request fields that can carry a reasoning level. The first one is the default. */
val REASONING_FIELDS: List<String> =
  listOf("reasoning_effort", "reasoning", "thinking", "enable_thinking")

private const val KEY_LEVELS = "reasoning_levels"
private const val KEY_FIELD = "reasoning_field"

/** The daemon stores launch settings and the default compatible connection in one slot. */
internal fun overrideSlot(provider: String?): String = provider.orEmpty().ifEmpty { "compatible" }

/** What the person set by hand for one model. Anything absent is on Auto. */
data class ModelOverride(
  val facts: Map<ModelFact, Boolean> = emptyMap(),
  val reasoningLevels: List<String>? = null,
  val reasoningField: String? = null,
) {
  val isEmpty: Boolean
    get() = facts.isEmpty() && reasoningLevels == null && reasoningField == null

  val setsReasoning: Boolean
    get() = ModelFact.Reasoning in facts || reasoningLevels != null || reasoningField != null

  fun with(fact: ModelFact, value: Boolean?): ModelOverride =
    copy(facts = if (value == null) facts - fact else facts + (fact to value))

  fun toWire(): JsonObject = ModelOverride().patchTo(this)

  /** These choices once [patch] is applied. */
  fun patched(patch: JsonObject): ModelOverride = parseModelOverride(JsonObject(toWire() + patch))

  /** Only the keys that differ. `null` returns a key to Auto. */
  fun patchTo(next: ModelOverride): JsonObject = buildJsonObject {
    for (fact in ModelFact.entries) {
      val value = next.facts[fact]
      if (value != facts[fact]) put(fact.wire, value?.let(::JsonPrimitive) ?: JsonNull)
    }
    if (next.reasoningLevels != reasoningLevels) {
      put(KEY_LEVELS, next.reasoningLevels?.let { JsonArray(it.map(::JsonPrimitive)) } ?: JsonNull)
    }
    if (next.reasoningField != reasoningField) {
      put(KEY_FIELD, next.reasoningField?.let(::JsonPrimitive) ?: JsonNull)
    }
  }
}

fun parseModelOverride(element: JsonElement?): ModelOverride {
  val obj = element as? JsonObject ?: return ModelOverride()
  return ModelOverride(
    facts =
      ModelFact.entries
        .mapNotNull { fact -> obj.booleanOrNull(fact.wire)?.let { fact to it } }
        .toMap(),
    reasoningLevels = obj.arrayOrNull(KEY_LEVELS)?.stringList()?.takeIf { it.isNotEmpty() },
    reasoningField = obj.stringOrNull(KEY_FIELD)?.takeIf { it.isNotBlank() },
  )
}

/** `overrides` of a `status` reply, by provider ID then model ID. */
internal fun parseModelOverrides(element: JsonElement?): Map<String, Map<String, ModelOverride>> =
  (element as? JsonObject)
    ?.mapNotNull { (provider, models) ->
      (models as? JsonObject)?.let { provider to it.mapValues { (_, row) -> parseModelOverride(row) } }
    }
    ?.toMap()
    .orEmpty()

/** What the service says for the keys the person set. Null means it says nothing. */
data class ReportedFacts(
  val facts: Map<ModelFact, Boolean> = emptyMap(),
  val reasoningLevels: List<String>? = null,
  val reasoningField: String? = null,
)

private fun parseReportedFacts(element: JsonElement?): ReportedFacts =
  parseModelOverride(element).let { ReportedFacts(it.facts, it.reasoningLevels, it.reasoningField) }

/** One model returned by `providers` (`op: "connect"` or `"preview_provider"`). */
data class ProviderModelItem(
  val id: String,
  val label: String = id,
  val contextLength: Long? = null,
  val maxOutputTokens: Long? = null,
  /** Effective facts. Null means nobody said, which is not the same as no. */
  val vision: Boolean? = null,
  val reasoning: Boolean? = null,
  val tools: Boolean? = null,
  val chat: Boolean = true,
  val manual: Boolean = false,
  val video: Boolean? = null,
  val audio: Boolean? = null,
  val file: Boolean? = null,
  val reasoningLevels: List<String> = emptyList(),
  val reasoningDefault: String? = null,
  val reasoningField: String? = null,
  val reasoningOrigin: String? = null,
  val overrides: ModelOverride = ModelOverride(),
  val reported: ReportedFacts = ReportedFacts(),
  val reasoningConfigurable: Boolean? = null,
  val reasoningProtocol: String? = null,
) {
  fun fact(fact: ModelFact): Boolean? =
    when (fact) {
      ModelFact.Vision -> vision
      ModelFact.Video -> video
      ModelFact.Audio -> audio
      ModelFact.File -> file
      ModelFact.Tools -> tools
      ModelFact.Reasoning -> reasoning
    }

  /** The service's own word, whatever the person set. */
  fun serviceFact(fact: ModelFact): Boolean? =
    if (fact in overrides.facts || (fact == ModelFact.Reasoning && overrides.setsReasoning)) {
      reported.facts[fact]
    } else {
      fact(fact)
    }

  val serviceLevels: List<String>
    get() = if (overrides.setsReasoning) reported.reasoningLevels.orEmpty() else reasoningLevels

  val serviceField: String?
    get() = if (overrides.setsReasoning) reported.reasoningField else reasoningField

  /** Local view of a choice that is not saved yet, as the daemon would report it. */
  fun withOverride(next: ModelOverride): ProviderModelItem {
    fun effective(fact: ModelFact) = next.facts[fact] ?: serviceFact(fact)
    val changed = if (next.setsReasoning) next.facts.keys + ModelFact.Reasoning else next.facts.keys
    return copy(
      vision = effective(ModelFact.Vision),
      video = effective(ModelFact.Video),
      audio = effective(ModelFact.Audio),
      file = effective(ModelFact.File),
      tools = effective(ModelFact.Tools),
      reasoning = effective(ModelFact.Reasoning),
      reasoningLevels = next.reasoningLevels ?: serviceLevels,
      reasoningField = next.reasoningField ?: serviceField,
      overrides = next,
      reported =
        ReportedFacts(
          facts =
            changed.mapNotNull { fact -> serviceFact(fact)?.let { fact to it } }.toMap(),
          reasoningLevels = serviceLevels.takeIf { next.setsReasoning && it.isNotEmpty() },
          reasoningField = serviceField.takeIf { next.setsReasoning },
        ),
    )
  }
}

internal fun parseProviderModelItem(element: JsonElement?, connectionConfigurable: Boolean? = null): ProviderModelItem? {
  val obj = element as? JsonObject ?: return null
  val id = obj.stringOrNull("id")?.takeIf { it.isNotBlank() } ?: return null
  return ProviderModelItem(
    id = id,
    label = obj.stringOrNull("label", "name")?.takeIf { it.isNotBlank() } ?: id,
    contextLength = obj.longOrNull("context_length", "max_input_tokens", "context_window"),
    maxOutputTokens = obj.longOrNull("max_output_tokens"),
    vision = obj.booleanOrNull("vision"),
    reasoning = obj.booleanOrNull("reasoning"),
    tools = obj.booleanOrNull("tools"),
    chat = obj.booleanOrNull("chat") ?: true,
    manual = obj.booleanOrNull("manual") ?: false,
    video = obj.booleanOrNull("video"),
    audio = obj.booleanOrNull("audio"),
    file = obj.booleanOrNull("file"),
    reasoningLevels = obj.arrayOrNull(KEY_LEVELS)?.stringList().orEmpty(),
    reasoningDefault = obj.stringOrNull("reasoning_default"),
    reasoningField = obj.stringOrNull(KEY_FIELD),
    reasoningOrigin = obj.stringOrNull("reasoning_origin"),
    reasoningConfigurable = obj.booleanOrNull("reasoning_configurable") ?: connectionConfigurable,
    reasoningProtocol = obj.stringOrNull("reasoning_protocol"),
    overrides = parseModelOverride(obj["overrides"]),
    reported = parseReportedFacts(obj["reported"]),
  )
}

/** Reply to `providers` (`op: "set_model_override"`). */
data class ModelOverrideResult(
  val status: ProviderStatusSnapshot,
  val provider: String,
  val model: String,
  /** The updated row. Null when the daemon has no model list loaded. */
  val row: ProviderModelItem? = null,
  val reasoning: ReasoningState? = null,
  val composerInputs: ComposerInputs? = null,
)

fun parseModelOverrideResult(
  element: JsonElement?,
  fallbackProvider: String = "",
  fallbackModel: String = "",
): ModelOverrideResult {
  val obj = element as? JsonObject
  return ModelOverrideResult(
    status = parseProviderStatusSnapshot(obj),
    provider = obj?.stringOrNull("provider") ?: fallbackProvider,
    model = obj?.stringOrNull("model") ?: fallbackModel,
    row = parseProviderModelItem(obj?.get("row"), obj?.booleanOrNull("reasoning_configurable")),
    reasoning = parseReasoningState(obj?.get("reasoning")),
    composerInputs = parseComposerInputs(obj?.get("composer")),
  )
}

/** Who stated a composer fact. */
enum class FactSource { Service, Person }

/** Whether the current model accepts one kind of input, and whether Kepik can send it. */
data class InputFact(
  val value: Boolean? = null,
  val source: FactSource? = null,
  val sendable: Boolean? = null,
)

/** `composer.inputs` for the session's current model. */
data class ComposerInputs(
  val vision: InputFact = InputFact(),
  val video: InputFact = InputFact(),
  val audio: InputFact = InputFact(),
  val file: InputFact = InputFact(),
) {
  /** The same connection after the model's facts changed. */
  fun withFacts(row: ProviderModelItem): ComposerInputs {
    fun InputFact.from(fact: ModelFact): InputFact {
      val value = row.fact(fact)
      val source =
        when {
          fact in row.overrides.facts -> FactSource.Person
          value != null -> FactSource.Service
          else -> null
        }
      return copy(value = value, source = source)
    }
    return ComposerInputs(
      vision = vision.from(ModelFact.Vision),
      video = video.from(ModelFact.Video),
      audio = audio.from(ModelFact.Audio),
      file = file.from(ModelFact.File),
    )
  }
}

/** Reads `inputs` of a `composer` object. Null when an older daemon does not send it. */
fun parseComposerInputs(composer: JsonElement?): ComposerInputs? {
  val inputs = (composer as? JsonObject)?.get("inputs") as? JsonObject ?: return null
  fun fact(key: String): InputFact {
    val obj = inputs[key] as? JsonObject ?: return InputFact()
    return InputFact(
      value = obj.booleanOrNull("value"),
      source =
        when (obj.stringOrNull("source")) {
          "service" -> FactSource.Service
          "person" -> FactSource.Person
          else -> null
        },
      sendable = obj.booleanOrNull("sendable"),
    )
  }
  return ComposerInputs(fact("vision"), fact("video"), fact("audio"), fact("file"))
}

/** What happens to a staged attachment on the current model. */
enum class AttachmentNotice {
  /** The person marked the model as unable to read images: the daemon refuses them. */
  ImagesRefused,

  /** The service says the model cannot read images. They are still sent. */
  ImagesUnsupported,

  /** The connection type cannot carry images. */
  ImagesNotSendable,
  VideoNameOnly,
  AudioNameOnly,
  FileNameOnly,
}

private val TEXT_MEDIA_TYPES =
  setOf("application/json", "application/xml", "application/sql", "application/toml", "application/yaml")

fun attachmentNotices(
  attachments: List<AttachmentItem>,
  inputs: ComposerInputs?,
): List<AttachmentNotice> {
  if (inputs == null || attachments.isEmpty()) return emptyList()
  val notices = linkedSetOf<AttachmentNotice>()
  fun nameOnly(fact: InputFact) = fact.sendable != true || fact.value != true
  for (item in attachments) {
    val type = item.mediaType.substringBefore(';').trim().lowercase()
    when {
      item.isImage ->
        when {
          inputs.vision.value == false && inputs.vision.source == FactSource.Person ->
            notices += AttachmentNotice.ImagesRefused
          inputs.vision.sendable == false -> notices += AttachmentNotice.ImagesNotSendable
          inputs.vision.value == false -> notices += AttachmentNotice.ImagesUnsupported
        }
      type.startsWith("video/") -> if (nameOnly(inputs.video)) notices += AttachmentNotice.VideoNameOnly
      type.startsWith("audio/") -> if (nameOnly(inputs.audio)) notices += AttachmentNotice.AudioNameOnly
      type == "application/pdf" -> if (nameOnly(inputs.file)) notices += AttachmentNotice.FileNameOnly
      // Only PDF has a file encoder. The daemon quotes supported text files in the message.
      !type.startsWith("text/") && type !in TEXT_MEDIA_TYPES -> notices += AttachmentNotice.FileNameOnly
    }
  }
  return notices.sorted()
}
