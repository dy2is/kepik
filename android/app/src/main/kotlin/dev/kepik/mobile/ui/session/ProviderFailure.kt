package dev.kepik.mobile.ui.session

import dev.kepik.mobile.data.WireJson
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** Longest raw error text kept below its plain sentence. */
private const val DETAIL_MAX = 400

/** The wait before Kepik calls the model service again. */
data class ProviderRetry(val reason: String?, val attempt: Long, val seconds: Long) {
  /** Example: `Service busy, trying again in 4 s (attempt 3)`. */
  fun label(): String {
    val s = seconds
    val wait =
      when (reason) {
        "rate_limit" -> sessionLocalized("Too many requests, trying again in $s s", "Trop de demandes, nouvel essai dans $s s")
        "transport" -> sessionLocalized("No connection, trying again in $s s", "Connexion coupée, nouvel essai dans $s s")
        "timeout" ->
          sessionLocalized("The service is slow to answer, trying again in $s s", "Le service tarde à répondre, nouvel essai dans $s s")
        else -> sessionLocalized("Service busy, trying again in $s s", "Service surchargé, nouvel essai dans $s s")
      }
    return if (attempt < 2) wait else wait + sessionLocalized(" (attempt $attempt)", " (essai $attempt)")
  }

  companion object {
    /** Older daemons only announced a slow start, with status 524 and no class. */
    fun parse(payload: JsonObject): ProviderRetry? {
      val attempt = payload.long("attempt")?.takeIf { it > 0 } ?: return null
      val delay = payload.long("delay_ms")?.takeIf { it >= 1_000 } ?: return null
      val reason = payload.str("class") ?: "timeout".takeIf { payload.long("status") == 524L }
      return ProviderRetry(reason, attempt, delay / 1000 + if (delay % 1000 > 0) 1 else 0)
    }
  }
}

/** The sentence of an error row and the details safe to display and copy. */
internal data class ErrorWords(val text: String, val detail: String?)

internal fun errorWords(payload: JsonObject, raw: String?): ErrorWords {
  val message = raw?.trim().orEmpty()
  val code = payload.str("provider_code")?.takeIf { it.isNotBlank() }
  val source = serviceText(message)
  val http = httpError(source)
  val body = (http?.second ?: source).trimStart()
  val parsed = if (body.startsWith('{') || body.startsWith('[')) {
    runCatching { WireJson.parseToJsonElement(body) }.getOrNull()
  } else null
  accessDetail(payload, http?.first, parsed)?.let {
    // The engine only reports this checked code when the service named it.
    val cause = if (it == "HTTP 403" && code == "model_not_found") code else "invalid_api_key"
    return ErrorWords(checkNotNull(codeWords(cause)), it)
  }
  val detail =
    listOfNotNull(code?.takeIf { it !in message }, message.takeIf { it.isNotEmpty() }).joinToString(": ")
      .let { if (it.length <= DETAIL_MAX) it else it.take(DETAIL_MAX) + "…" }
      .takeIf { it.isNotEmpty() }
  val text =
    serviceFailure(payload, source, source != message, code, http?.first, parsed as? JsonObject)
      ?: if (payload.str("stage") == "context_spine") {
        sessionLocalized("Could not prepare conversation history", "Impossible de préparer l’historique de la conversation")
      } else {
        sessionLocalized("Kepik ran into an error.", "Kepik a rencontré une erreur.")
      }
  return ErrorWords(text, detail)
}

/** What happened and what to do. Null when the error does not come from the model service. */
private fun serviceFailure(
  payload: JsonObject, text: String, wrapped: Boolean, code: String?, http: Long?, body: JsonObject?,
): String? {
  // A stream diagnostic can be followed by an automatic retry. No user action is needed yet.
  if (payload.bool("terminal") == false) {
    return sessionLocalized("The service returned an error.", "Le service a renvoyé une erreur.")
  }
  code?.let(::codeWords)?.let { return it }
  (body?.get("error") as? JsonObject)?.str("code")?.let(::codeWords)?.let { return it }
  (payload.long("http_status") ?: http)?.let(::statusWords)?.let { return it }

  val kind = payload.str("classification")
  if (text.startsWith("provider stream usage limit (")) return statusWords(402)
  when {
    kind == "transport" || text.startsWith("provider transport error: ") ->
      return sessionLocalized(
        "Kepik lost its connection to the service. Check your connection, then continue here.",
        "Kepik a perdu la connexion au service. Vérifiez votre connexion, puis reprenez ici.",
      )
    kind == "stall" || text.startsWith("provider stream stalled during ") ->
      return sessionLocalized(
        "The service stopped answering. Continue here to try again.",
        "Le service ne répond plus. Reprenez ici pour réessayer.",
      )
    kind == "rate_limit" -> return statusWords(429)
    kind == "server" -> return statusWords(500)
    text.startsWith("provider configuration error: ") || text.startsWith("provider request configuration error: ") ->
      return sessionLocalized(
        "This connection is not set up correctly. Check its address and key in the settings.",
        "Cette connexion est mal configurée. Vérifiez son adresse et sa clé dans les paramètres.",
      )
    text.startsWith("provider did not complete normally: Some(Length)") -> return codeWords("max_output_tokens")
  }
  // Rows of older daemons have no classification at all. The engine names its own faults.
  val fromService = code != null || http != null || wrapped || kind == null || kind == "unknown" || kind == "content"
  if (!fromService) return null
  return sessionLocalized(
    "The service returned an error. Continue here to try again.",
    "Le service a renvoyé une erreur. Reprenez ici pour réessayer.",
  )
}

private fun codeWords(code: String): String? =
  when (code) {
    "server_error",
    "internal_error",
    "server_is_overloaded",
    "service_unavailable_error",
    "subscription_sharing_usage_unavailable",
    "subscription_sharing_user_unavailable" ->
      sessionLocalized(
        "The service is temporarily unavailable. Continue here in a moment.",
        "Le service est temporairement indisponible. Reprenez ici dans un instant.",
      )
    "rate_limit_exceeded",
    "rate_limit_error",
    "slow_down" ->
      sessionLocalized(
        "Too many requests. Wait a little before continuing here.",
        "Trop de demandes. Patientez un instant avant de reprendre ici.",
      )
    // The list of `is_provider_usage_limit` in kepik-types.
    "api_key_spend_limit_exceeded",
    "credit_balance_exhausted",
    "openrouter_credits",
    "insufficient_quota",
    "organization_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
    "project_spend_limit_exceeded",
    "subscription_sharing_usage_limit_exceeded",
    "usage_limit_reached" ->
      sessionLocalized(
        "Usage limit reached. Check the active account's usage before continuing.",
        "Limite d’utilisation atteinte. Vérifiez la consommation du compte actif avant de reprendre.",
      )
    "context_length_exceeded" ->
      sessionLocalized(
        "The model's context is full. Shorten the input or choose a model with a larger context.",
        "Le contexte du modèle est plein. Raccourcissez votre message ou choisissez un modèle avec plus de contexte.",
      )
    "max_output_tokens" ->
      sessionLocalized(
        "The response reached its length limit. Ask the model to continue here.",
        "La réponse a atteint sa longueur maximale. Demandez au modèle de continuer ici.",
      )
    "invalid_encrypted_content" ->
      sessionLocalized(
        "The model could not reuse its previous state. Continue with a new message here.",
        "Le modèle n’a pas pu réutiliser son état précédent. Reprenez avec un nouveau message ici.",
      )
    "model_not_found" ->
      sessionLocalized(
        "This model is unavailable for the active account. Check the selected model.",
        "Ce modèle est indisponible pour le compte actif. Vérifiez le modèle sélectionné.",
      )
    in ACCESS_CODES ->
      sessionLocalized(
        "The service denied access. Check the active account and its permissions.",
        "Le service a refusé l’accès. Vérifiez le compte actif et ses autorisations.",
      )
    "invalid_request_error",
    "invalid_prompt",
    "subscription_sharing_unsupported_capability",
    "subscription_sharing_route_not_supported" ->
      sessionLocalized(
        "The service rejected this request. Check the model and its options.",
        "Le service a rejeté cette demande. Vérifiez le modèle et ses options.",
      )
    "content_filter" ->
      sessionLocalized(
        "The service stopped this response because of a content filter.",
        "Le filtre de contenu du service a interrompu la réponse.",
      )
    else -> null
  }

private fun statusWords(status: Long): String? =
  codeWords(
    when (status) {
      401L, 403L -> "invalid_api_key"
      402L -> "usage_limit_reached"
      404L -> "model_not_found"
      408L, in 500L..599L -> "server_error"
      429L -> "rate_limit_exceeded"
      in 400L..499L -> "invalid_request_error"
      else -> return null
    }
  )

private val ENGINE_PREFIX =
  Regex("""^(?:provider stream (?:could not start|failed)(?: after \d+ retries)?|retry ceiling reached for this objective \([^:]* in total\)): """)

/** Drops the exact words that the engine puts before a service error. */
private fun serviceText(message: String): String = ENGINE_PREFIX.replaceFirst(message, "")

private val HTTP_ERROR = Regex("""^(?:provider|Responses) HTTP (\d{3})(?=$|:| \()(?:.*?: (.*))?""", RegexOption.DOT_MATCHES_ALL)

/** Status and body from the exact format of older rows, never from a number elsewhere in a message. */
private fun httpError(text: String): Pair<Long, String>? =
  HTTP_ERROR.find(text)?.let { it.groupValues[1].toLong() to it.groupValues[2] }

private val ACCESS_CODES = setOf(
  "invalid_api_key", "authentication_error", "permission_error",
  "subscription_sharing_invalid_user", "subscription_sharing_user_not_eligible",
  "chatpass_v2_scope_not_authorized", "chatpass_v2_invalid_authorization_context",
)

/** A denial can echo a credential anywhere. Keep only the public status and access code. */
private fun accessDetail(payload: JsonObject, http: Long?, body: JsonElement?): String? {
  var status: Long? = null
  var code: String? = null
  fun inspect(row: JsonObject) {
    val error = row["error"] as? JsonObject
    val codes = listOf(row.str("provider_code"), row.str("code"), row.str("type"), error?.str("code"), error?.str("type"))
    if (code == null) code = codes.firstOrNull { it in ACCESS_CODES }
    val statuses = listOfNotNull(row.long("http_status"), row.long("status"), http, row.long("code"), error?.long("status"), error?.long("code"))
    for (n in statuses) {
      if (n !in 100L..599L || status == 401L || status == 403L) continue
      if (status == null || n == 401L || n == 403L) status = n
    }
  }
  inspect(payload)
  if (body is JsonObject) inspect(body)
  if (body is JsonArray) body.forEach { if (it is JsonObject) inspect(it) }
  if (status != 401L && status != 403L && code == null) return null
  return listOfNotNull(status?.let { "HTTP $it" }, code).joinToString(" · ")
}

private val ACCOUNT_SWITCH =
  Regex("""^Account #(\d+) reached its usage limit\. Switched to account #(\d+) on the same provider and model\.$""")

internal fun isSlowServiceNote(text: String): Boolean =
  text == "The provider timed out (HTTP 524). Kepik will retry automatically. You can stop at any time." ||
    text == "The service is slow to answer. Kepik will retry automatically. You can stop at any time."

internal fun retryAction() = sessionLocalized(
  "You can stop automatic retries at any time.",
  "Vous pouvez arrêter les essais automatiques à tout moment.",
)

internal fun retryHistory() = sessionLocalized(
  "The service was slow to answer. Kepik scheduled another attempt.",
  "Le service tardait à répondre. Kepik a prévu un nouvel essai.",
)

/** The engine writes its notes in English, and an old one shows an HTTP number. */
internal fun noteWords(text: String, replay: Boolean = false): String {
  ACCOUNT_SWITCH.find(text)?.let {
    val (from, to) = it.destructured
    return sessionLocalized(
      text,
      "Le compte n° $from a atteint sa limite d’utilisation. Kepik continue avec le compte n° $to, chez le même fournisseur et avec le même modèle.",
    )
  }
  return when {
    isSlowServiceNote(text) -> if (replay) retryHistory() else retryAction()
    text == "Discarded a batch with missing or repeated tool call IDs. Requesting a new plan." ->
      sessionLocalized(
        "The model sent tool calls that could not be used. None of them ran. Kepik asks it for a new plan.",
        "Le modèle a envoyé des appels d’outils inutilisables. Aucun n’a été exécuté. Kepik lui demande un nouveau plan.",
      )
    else -> text
  }
}
