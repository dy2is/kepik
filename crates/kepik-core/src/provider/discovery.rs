//! Read-only discovery for Chat Completions servers. Never infer abilities
//! from a model name or copy arbitrary upstream JSON to a paired client.
use super::*;
use std::collections::BTreeSet;

const MAX_MODELS: usize = 4096;
const MAX_PAGES: usize = 32;
const MAX_SHOW: usize = 128;
const MAX_DETAILS: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CatalogSource {
    #[default]
    Standard,
    Detailed,
    Ollama,
    LmStudio,
}

#[derive(Default)]
pub struct DiscoveredModels {
    pub models: Vec<Value>,
    pub partial: bool,
    pub detail_endpoint_unsupported: bool,
}

enum Detail {
    Found(Value),
    Unsupported,
    Transient,
    Missing,
}

impl DiscoveredModels {
    fn record_detail(&mut self, index: usize, detail: Detail) {
        let model = &mut self.models[index];
        match detail {
            Detail::Found(entry) => {
                merge_missing(model, &entry);
                model["detail_checked"] = Value::Bool(true);
            }
            Detail::Transient => {
                // This row is eligible for a retry, not a negative cache hit.
                model["detail_transient"] = Value::Bool(true);
                self.partial = true;
            }
            Detail::Unsupported | Detail::Missing => {
                model["detail_checked"] = Value::Bool(true);
                model["detail_failed"] = Value::Bool(true);
            }
        }
    }
}

impl ProviderClient {
    /// Use the same exact path for discovery and inference, including on
    /// gateways whose prefix is not /v1. Never attach credentials to redirects.
    pub fn with_chat_base(base: &str, key: &str) -> Result<Self, ProviderError> {
        let mut client = Self::with_direct_protocol(base, key, ProviderProtocol::OpenAi)?;
        client.base_url = base.trim_end_matches('/').to_owned();
        client.exact_chat_base = true;
        Ok(client)
    }

    /// The caller scopes previous details to the same destination, account
    /// and catalog format. Standard and Detailed modes both perform bounded
    /// per-ID enrichment unless `detail_endpoint_unsupported` is already known.
    pub async fn discover_chat_models(
        &self,
        source: CatalogSource,
        previous: &[Value],
    ) -> Result<DiscoveredModels, ProviderError> {
        self.discover_chat_models_cached(source, previous, false)
            .await
    }

    pub async fn discover_chat_models_cached(
        &self,
        source: CatalogSource,
        previous: &[Value],
        detail_endpoint_unsupported: bool,
    ) -> Result<DiscoveredModels, ProviderError> {
        if self.protocol != Some(ProviderProtocol::OpenAi) {
            return Err(ProviderError::Configuration(
                "Expected a Chat Completions server.".into(),
            ));
        }
        let endpoint = self.chat_endpoint("models");
        let root = endpoint.strip_suffix("/v1/models");
        let native = || {
            root.ok_or_else(|| {
                ProviderError::Configuration(
                    "Use the server's /v1 base for native discovery.".into(),
                )
            })
        };
        let address = match source {
            CatalogSource::Standard | CatalogSource::Detailed => endpoint.clone(),
            CatalogSource::LmStudio => format!("{}/api/v1/models", native()?),
            CatalogSource::Ollama => format!("{}/api/tags", native()?),
        };
        let mut url = reqwest::Url::parse(&address).map_err(|_| bad_catalog())?;
        if url.as_str() == "https://openrouter.ai/api/v1/models" {
            url.query_pairs_mut()
                .append_pair("output_modalities", "all");
        }
        let mut result = DiscoveredModels {
            detail_endpoint_unsupported,
            ..Default::default()
        };
        let mut remaining = MAX_MODEL_CATALOG_BYTES;
        let mut seen = BTreeSet::new();
        let mut cursors = BTreeSet::new();
        let deadline = Instant::now() + MODEL_CATALOG_TIMEOUT;
        let mut page = url.clone();
        let mut details = Vec::new();
        let cached: BTreeMap<_, _> = previous
            .iter()
            .filter_map(|m| Some((m["id"].as_str()?, m)))
            .collect();
        for n in 0..MAX_PAGES {
            let response = tokio::time::timeout_at(
                deadline,
                self.catalog_json(self.client.get(page), &mut remaining),
            )
            .await;
            let response = match response {
                Ok(Ok(response)) => response,
                _ if !result.models.is_empty() => {
                    result.partial = true;
                    break;
                }
                Ok(Err(err)) => return Err(err),
                Err(_) => return Err(bad_catalog()),
            };
            let Some(list) = response["data"]
                .as_array()
                .or_else(|| response["models"].as_array())
                .or_else(|| response.as_array())
            else {
                if result.models.is_empty() {
                    return Err(bad_catalog());
                }
                result.partial = true;
                break;
            };
            for raw in list {
                let id = (match source {
                    CatalogSource::LmStudio => raw["key"].as_str(),
                    CatalogSource::Ollama => raw["name"].as_str().or(raw["model"].as_str()),
                    CatalogSource::Standard | CatalogSource::Detailed => {
                        raw["id"].as_str().or(raw["name"].as_str()).or(raw.as_str())
                    }
                })
                .filter(|v| valid_text(v, MAX_MODEL_ID_CHARS, &self.api_key));
                let Some(id) = id else {
                    result.partial = true;
                    continue;
                };
                if !seen.insert(id.to_owned()) {
                    continue;
                }
                if result.models.len() >= MAX_MODELS {
                    result.partial = true;
                    break;
                }
                let mut model = describe(id, raw, &self.api_key, source);
                if source == CatalogSource::Ollama {
                    let digest = raw["digest"]
                        .as_str()
                        .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                        .filter(|s| valid_text(s, 64, &self.api_key));
                    if let Some(cached) =
                        digest.and_then(|d| cached.get(id).copied().filter(|m| m["digest"] == d))
                    {
                        model = cached.clone();
                    } else if details.len() < MAX_SHOW {
                        details.push((
                            result.models.len(),
                            id.to_owned(),
                            digest.map(str::to_owned),
                        ));
                    } else {
                        result.partial = true;
                    }
                } else if matches!(source, CatalogSource::Standard | CatalogSource::Detailed)
                    && needs_details(&model)
                {
                    // Auto-refresh requests details only for unseen IDs.
                    if let Some(old) = cached.get(id).filter(|m| m["detail_checked"] == true) {
                        merge_missing(&mut model, old);
                    } else if !detail_endpoint_unsupported
                        && details.len() < MAX_DETAILS
                        && !matches!(id, "." | "..")
                        && !id.contains('\\')
                    {
                        details.push((result.models.len(), id.to_owned(), None));
                    }
                }
                result.models.push(model);
            }
            if result.models.len() >= MAX_MODELS && result.partial {
                break;
            }
            match next_page(&url, &response) {
                Ok(None) => break,
                Ok(Some(next)) if n + 1 < MAX_PAGES && cursors.insert(next.clone()) => page = next,
                _ => {
                    result.partial = true;
                    break;
                }
            }
        }
        // Only a server the person added, at the root of its address, and only
        // for IDs not seen before.
        let own_root = root.filter(|_| {
            source == CatalogSource::Standard && self.exact_chat_base && url.path() == "/v1/models"
        });
        let own_root = own_root.filter(|_| !details.is_empty());
        if !details.is_empty() && source == CatalogSource::Ollama {
            let show = root.map(|base| format!("{base}/api/show"));
            // Metadata only. Bound concurrent local work, time and the bytes
            // consumed across all tag lookups, including chunked responses.
            let requests = futures_util::stream::iter(details)
                .map(|(index, id, digest)| {
                    let request = self
                        .client
                        .post(show.as_deref().expect("checked Ollama base"))
                        .json(&serde_json::json!({"model":id}));
                    async move {
                        let mut budget = 512 * 1024;
                        let data = self.catalog_json(request, &mut budget).await;
                        (index, id, digest, data, 512 * 1024 - budget)
                    }
                })
                .buffer_unordered(3);
            futures_util::pin_mut!(requests);
            while remaining > 0 {
                match tokio::time::timeout_at(deadline, requests.next()).await {
                    Ok(Some((i, id, digest, data, used))) => {
                        remaining = remaining.saturating_sub(used);
                        if let Some(raw) =
                            data.ok().filter(|v| v.is_object() && v["error"].is_null())
                        {
                            let mut entry = describe(&id, &raw, &self.api_key, source);
                            if let Some(d) = digest {
                                entry["digest"] = Value::String(d);
                            }
                            if ollama_num_ctx(&raw).is_some() {
                                if let Some(ctx) = entry.get("context_length").cloned() {
                                    result.models[i]["context_length"] = ctx;
                                }
                            }
                            merge_missing(&mut result.models[i], &entry);
                            if let Some(m) = result.models[i].as_object_mut() {
                                m.remove("detail_failed");
                            }
                        } else {
                            result.partial = true;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        result.partial = true;
                        break;
                    }
                }
            }
            result.partial |= remaining == 0;
        } else if !details.is_empty() {
            let fetch_detail = |id: String| {
                let mut target = url.clone();
                target.set_query(None);
                // Encode each opaque ID as exactly one segment.
                target.path_segments_mut().expect("HTTP base").push(&id);
                let request = self.client.get(target);
                async move {
                    if Instant::now() >= deadline {
                        return None;
                    }
                    let mut budget = 512 * 1024;
                    // Bound each attempted ID by the shared deadline. A timed-out
                    // request can be identified even in the concurrent batch.
                    let request = self.catalog_json(request, &mut budget);
                    let detail = match tokio::time::timeout_at(deadline, request).await {
                        Ok(Ok(raw))
                            if raw.is_object() && raw["error"].is_null() && raw["id"] == id =>
                        {
                            Detail::Found(describe(&id, &raw, &self.api_key, source))
                        }
                        Ok(Err(ProviderError::Http {
                            status: 404 | 405 | 501,
                            ..
                        })) => Detail::Unsupported,
                        Ok(Err(error)) if error.retry_class().is_some() => Detail::Transient,
                        Err(_) => Detail::Transient,
                        _ => Detail::Missing,
                    };
                    Some((detail, 512 * 1024 - budget))
                }
            };
            let mut idx = 0;
            let mut saw_success = false;
            let mut saw_transient = false;
            while idx < details.len() && !saw_success && remaining > 0 {
                let (i, ref id, _) = details[idx];
                idx += 1;
                let Some((detail, used)) = fetch_detail(id.clone()).await else {
                    break;
                };
                remaining = remaining.saturating_sub(used);
                if matches!(detail, Detail::Unsupported) {
                    result.detail_endpoint_unsupported = true;
                    break;
                }
                saw_success = matches!(detail, Detail::Found(_));
                saw_transient |= matches!(detail, Detail::Transient);
                if saw_success || matches!(detail, Detail::Transient) {
                    result.record_detail(i, detail);
                }
                if !saw_success && idx >= 3 {
                    result.detail_endpoint_unsupported = !saw_transient;
                    break;
                }
            }
            if saw_success && idx < details.len() && remaining > 0 {
                let requests = futures_util::stream::iter(details.into_iter().skip(idx))
                    .map(|(index, id, _)| {
                        let fut = fetch_detail(id);
                        async move { (index, fut.await) }
                    })
                    .buffer_unordered(3);
                futures_util::pin_mut!(requests);
                while remaining > 0 {
                    let Some((i, attempt)) = requests.next().await else {
                        break;
                    };
                    let Some((detail, used)) = attempt else {
                        continue;
                    };
                    remaining = remaining.saturating_sub(used);
                    result.record_detail(i, detail);
                }
            }
        }
        if let Some(root) =
            own_root.filter(|_| !result.partial && result.models.iter().all(is_bare))
        {
            let search = self.fill_from_native_lists(root, &mut result.models);
            let _ = tokio::time::timeout_at(deadline, search).await;
        }
        Ok(result)
    }

    /// LiteLLM, LM Studio and Ollama list bare IDs on their OpenAI route and
    /// keep the facts on a route of their own. Ask each once, at the same
    /// address, until one knows these IDs.
    async fn fill_from_native_lists(&self, root: &str, models: &mut [Value]) {
        let mut fill = |known: &BTreeMap<String, Value>| {
            let mut found = false;
            for model in models.iter_mut() {
                if let Some(facts) = model["id"].as_str().and_then(|id| known.get(id)) {
                    merge_missing(model, facts);
                    // Automatic refreshes reuse these facts.
                    model["detail_checked"] = Value::Bool(true);
                    if let Some(row) = model.as_object_mut() {
                        row.remove("detail_failed");
                    }
                    found = true;
                }
            }
            found
        };
        let mut budget = MAX_MODEL_CATALOG_BYTES;
        let groups = self.client.get(format!("{root}/model_group/info"));
        if let Ok(list) = self.catalog_json(groups, &mut budget).await {
            let rows = list["data"].as_array().into_iter().flatten();
            let known = rows
                .filter_map(|raw| {
                    let id = raw["model_group"].as_str()?;
                    let facts = describe(id, raw, &self.api_key, CatalogSource::Standard);
                    Some((id.to_owned(), facts))
                })
                .collect();
            if fill(&known) {
                return;
            }
        }
        for source in [CatalogSource::LmStudio, CatalogSource::Ollama] {
            let list = Box::pin(self.discover_chat_models_cached(source, &[], true)).await;
            let rows = list.map(|list| list.models).unwrap_or_default();
            let known = rows
                .into_iter()
                .filter_map(|row| Some((row["id"].as_str()?.to_owned(), row)))
                .collect();
            if fill(&known) {
                return;
            }
        }
    }

    async fn catalog_json(
        &self,
        mut request: reqwest::RequestBuilder,
        remaining: &mut usize,
    ) -> Result<Value, ProviderError> {
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }
        let response = request
            .timeout(MODEL_CATALOG_TIMEOUT)
            .send()
            .await
            .map_err(ProviderError::transport)?;
        if !response.status().is_success() {
            return Err(ProviderError::Http {
                retry_after: None,
                status: response.status().as_u16(),
                body: "Cannot read the model catalog.".into(),
            });
        }
        if response
            .content_length()
            .is_some_and(|len| len > *remaining as u64)
        {
            return Err(bad_catalog());
        }
        let mut chunks = response.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(ProviderError::transport)?;
            *remaining = remaining.checked_sub(chunk.len()).ok_or_else(bad_catalog)?;
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| bad_catalog())
    }
}

/// The service gave the ID and nothing a person or a turn could use.
fn is_bare(row: &Value) -> bool {
    [
        "context_length",
        "max_input_tokens",
        "input_modalities",
        "vision",
        "tools",
        "reasoning",
        "chat",
    ]
    .iter()
    .all(|field| row[*field].is_null())
}

fn needs_details(row: &Value) -> bool {
    row["chat"] != false
        && (row["context_length"].is_null()
            || ["vision", "audio", "video", "input_modalities"]
                .iter()
                .all(|field| row[*field].is_null()))
}

fn merge_missing(row: &mut Value, details: &Value) {
    if let (Some(row), Some(extra)) = (row.as_object_mut(), details.as_object()) {
        // Levels the service lists beat the usual ones assumed from a flag.
        // They only make sense together, so replace them as a whole.
        if row.get("reasoning_origin") == Some(&"standard".into())
            && extra.get("reasoning_origin") == Some(&"reported".into())
        {
            row.retain(|key, _| !key.starts_with("reasoning_"));
        }
        for (key, value) in extra {
            row.entry(key).or_insert_with(|| value.clone());
        }
    }
}

fn bad_catalog() -> ProviderError {
    ProviderError::Protocol("Incomplete or invalid model catalog.".into())
}

/// Follow only data cursors, never a URL supplied by the catalog. In
/// particular even a same-host link could retarget a credential to a tenant.
fn next_page(base: &reqwest::Url, page: &Value) -> Result<Option<reqwest::Url>, ()> {
    let next = [
        ("pageToken", &page["nextPageToken"]),
        ("page_token", &page["next_page_token"]),
        ("cursor", &page["next_cursor"]),
        ("cursor", &page["pagination"]["next_cursor"]),
    ]
    .into_iter()
    .find(|(_, v)| !v.is_null() && **v != "")
    .or_else(|| (page["has_more"] == true).then_some(("after", &page["last_id"])));
    if let Some((key, token)) = next {
        let token = token
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 2048 && !s.chars().any(char::is_control))
            .ok_or(())?;
        let mut url = base.clone();
        url.query_pairs_mut().append_pair(key, token);
        return Ok(Some(url));
    }
    if let Some(next) = [
        &page["next"],
        &page["links"]["next"],
        &page["pagination"]["next"],
    ]
    .into_iter()
    .find(|v| !v.is_null() && **v != false && **v != "")
    {
        let value = next.as_str().filter(|s| s.len() <= 4096).ok_or(())?;
        let link = base.join(value).map_err(|_| ())?;
        if link.origin() != base.origin()
            || link.path() != base.path()
            || !link.username().is_empty()
            || link.password().is_some()
            || link.fragment().is_some()
        {
            return Err(());
        }
        let mut next = base.clone();
        let mut seen = BTreeSet::new();
        for (k, v) in link.query_pairs() {
            if !matches!(
                k.as_ref(),
                "cursor"
                    | "page"
                    | "offset"
                    | "limit"
                    | "after"
                    | "after_id"
                    | "pageToken"
                    | "page_token"
            ) || v.is_empty()
                || v.len() > 2048
                || v.chars().any(char::is_control)
                || !seen.insert(k.to_string())
            {
                return Err(());
            }
            next.query_pairs_mut().append_pair(&k, &v);
        }
        if seen.is_empty() {
            return Err(());
        }
        return Ok(Some(next));
    }
    Ok(None)
}

fn valid_text(value: &str, max: usize, key: &str) -> bool {
    is_valid_catalog_model_id(value) && value.chars().count() <= max
        && !echoes_credential(value, key)
        && !value.chars().any(|c| matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
}

fn normalize_modality(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "text" => "text",
        "image" | "images" | "vision" => "image",
        "video" | "videos" => "video",
        "audio" | "speech" => "audio",
        "file" | "files" | "document" | "documents" => "file",
        "pdf" => "pdf",
        "embedding" | "embeddings" => "embedding",
        "decision" | "decisions" => "decision",
        _ => "other",
    }
}

fn modalities(raw: &Value) -> Option<Vec<&'static str>> {
    let list = raw.as_array().filter(|v| !v.is_empty())?;
    let mut result = Vec::new();
    for item in list {
        let value = normalize_modality(item.as_str()?);
        if !result.contains(&value) {
            result.push(value);
        }
    }
    Some(result)
}

fn parse_modality_pair(raw: &Value) -> (Option<Vec<&'static str>>, Option<Vec<&'static str>>) {
    let Some((lhs, rhs)) = raw.as_str().and_then(|s| s.split_once("->")) else {
        return (None, None);
    };
    let parse_side = |side: &str| -> Option<Vec<&'static str>> {
        let mut result = Vec::new();
        for part in side.split(['+', ',']) {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value = normalize_modality(trimmed);
            if !result.contains(&value) {
                result.push(value);
            }
        }
        (!result.is_empty()).then_some(result)
    };
    (parse_side(lhs), parse_side(rhs))
}

fn ollama_num_ctx(raw: &Value) -> Option<u64> {
    raw["parameters"].as_str()?.lines().rev().find_map(|line| {
        let mut parts = line.split_whitespace();
        (parts.next()? == "num_ctx")
            .then(|| parts.next()?.parse::<u64>().ok())
            .flatten()
            .filter(|n| *n > 0)
    })
}

pub(super) fn extract_limits(raw: &Value, ollama_parameters: bool) -> ModelLimits {
    let info = &raw["model_info"];
    let top = &raw["top_provider"];
    let limit = &raw["limit"];
    let limits = &raw["limits"];
    let metadata = &raw["metadata"];
    let meta = &raw["meta"];
    let trained = info["general.architecture"]
        .as_str()
        .filter(|a| a.len() <= 64)
        .and_then(|a| info.get(format!("{a}.context_length")));
    let number = |list: &[&Value]| list.iter().find_map(|v| positive_limit(Some(v)));

    let max_input_tokens = number(&[
        &raw["max_input_tokens"],
        &raw["maxInputTokens"],
        &raw["input_token_limit"],
        &raw["inputTokenLimit"],
        &raw["max_prompt_tokens"],
        &raw["prompt_token_limit"],
        &info["max_input_tokens"],
        &limit["input"],
        &limit["max_input_tokens"],
        &limit["input_tokens"],
        &limits["input"],
        &limits["max_input_tokens"],
        &limits["input_tokens"],
        &top["max_input_tokens"],
        &metadata["max_input_tokens"],
    ]);

    let explicit_output = number(&[
        &raw["max_output_tokens"],
        &raw["maxOutputTokens"],
        &raw["max_completion_tokens"],
        &raw["maxCompletionTokens"],
        &raw["output_token_limit"],
        &raw["outputTokenLimit"],
        &raw["max_new_tokens"],
        &raw["maximum_output_tokens"],
        &info["max_output_tokens"],
        &limit["output"],
        &limit["max_output_tokens"],
        &limit["max_completion_tokens"],
        &limits["output"],
        &limits["max_output_tokens"],
        &limits["max_completion_tokens"],
        &top["max_completion_tokens"],
        &top["max_output_tokens"],
        &metadata["max_output_tokens"],
        &raw["max_tokens"],
        &info["max_tokens"],
        &top["max_tokens"],
    ]);

    // LM Studio also lists the window each copy in memory was started with.
    // A request can reach any of them.
    let loaded = raw["loaded_instances"].as_array().and_then(|instances| {
        instances
            .iter()
            .filter_map(|copy| positive_limit(copy["config"].get("context_length")))
            .min()
    });
    let explicit_context = ollama_parameters
        .then(|| ollama_num_ctx(raw))
        .flatten()
        .or(loaded)
        .or_else(|| {
            number(&[
                &raw["context_length"],
                &raw["contextLength"],
                &raw["context_window"],
                &raw["contextWindow"],
                &raw["max_context_length"],
                &raw["maxContextLength"],
                &raw["max_model_len"],
                &raw["maxModelLen"],
                &raw["max_context_window"],
                &raw["context_window_tokens"],
                &raw["context"],
                &limit["context"],
                &limit["context_length"],
                &limit["context_window"],
                &limits["context"],
                &limits["context_length"],
                &limits["context_window"],
                &info["context_window"],
                &info["context_length"],
                &top["context_length"],
                &top["context_window"],
                &metadata["context_length"],
                &metadata["context_window"],
                // The window a llama.cpp server was started with, before the
                // longer one its model was trained on.
                &meta["n_ctx"],
                &raw["n_ctx"],
                &info["n_ctx"],
                &meta["n_ctx_train"],
                &raw["n_ctx_train"],
                &raw["ctx_len"],
                &raw["max_seq_len"],
                &raw["max_sequence_length"],
                &raw["max_position_embeddings"],
                &raw["max_total_tokens"],
                &info["n_ctx_train"],
                &info["max_seq_len"],
                &info["max_position_embeddings"],
            ])
        })
        .or_else(|| positive_limit(trained));

    let metadata_max_tokens = positive_limit(metadata.get("max_tokens"));
    let used_metadata_max_as_context = explicit_context.is_none()
        && metadata_max_tokens.is_some_and(|candidate| match explicit_output {
            Some(out) => candidate > out && candidate >= 4096,
            None => candidate >= 32768,
        });
    let context_length =
        explicit_context.or_else(|| used_metadata_max_as_context.then_some(metadata_max_tokens?));
    let max_output_tokens = explicit_output.or_else(|| {
        (!used_metadata_max_as_context)
            .then_some(metadata_max_tokens)
            .flatten()
    });

    ModelLimits {
        context_length,
        max_input_tokens,
        max_output_tokens,
        ..Default::default()
    }
}

pub(super) fn describe(id: &str, raw: &Value, key: &str, source: CatalogSource) -> Value {
    let mut entry = serde_json::json!({"id":id});
    let caps = &raw["capabilities"];
    let features = &raw["features"];
    let arch = &raw["architecture"];
    let info = &raw["model_info"];
    if let Some(name) = [
        &raw["display_name"],
        &raw["displayName"],
        &raw["label"],
        &raw["title"],
        &raw["name"],
        &raw["model_name"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|name| *name != id && valid_text(name, 120, key))
    {
        entry["label"] = Value::String(name.into());
    }
    let extracted = extract_limits(raw, source == CatalogSource::Ollama);
    for (field, value) in [
        ("context_length", extracted.context_length),
        ("max_input_tokens", extracted.max_input_tokens),
        ("max_output_tokens", extracted.max_output_tokens),
    ] {
        if let Some(value) = value {
            entry[field] = value.into();
        }
    }
    let (fallback_in, fallback_out) = [&arch["modality"], &raw["modality"]]
        .into_iter()
        .map(parse_modality_pair)
        .find(|(i, o)| i.is_some() || o.is_some())
        .unwrap_or((None, None));
    let mut inputs = [
        &arch["input_modalities"],
        &raw["input_modalities"],
        &raw["inputModalities"],
        &raw["modalities"]["input"],
    ]
    .into_iter()
    .find_map(modalities)
    .or(fallback_in);
    let outputs = [
        &arch["output_modalities"],
        &raw["output_modalities"],
        &raw["outputModalities"],
        &raw["modalities"]["output"],
    ]
    .into_iter()
    .find_map(modalities)
    .or(fallback_out);
    let has = |list: &Value, names: &[&str]| {
        list.as_array().is_some_and(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .any(|s| names.iter().any(|name| name.eq_ignore_ascii_case(s)))
        })
    };
    let params = &raw["supported_parameters"];
    let advertised = |names: &[&str]| -> Option<bool> {
        if [caps, features, &raw["supported_features"], params]
            .into_iter()
            .any(|list| has(list, names))
        {
            Some(true)
        } else {
            None
        }
    };
    let flag = |keys: &[&str]| {
        keys.iter().find_map(|k| {
            [caps, features, raw, info].into_iter().find_map(|v| {
                v[*k]
                    .as_bool()
                    .or_else(|| v[*k].get("supported").and_then(Value::as_bool))
            })
        })
    };
    let modality = |name| {
        inputs.as_ref().and_then(|list| {
            if list.contains(&name) {
                Some(true)
            } else {
                (!list.contains(&"other")).then_some(false)
            }
        })
    };
    let model_type = raw["type"]
        .as_str()
        .or_else(|| raw["mode"].as_str())
        .or_else(|| info["mode"].as_str())
        .map(str::to_ascii_lowercase);
    let text_chat = flag(&["completion_chat", "supports_chat"])
        .or_else(|| match model_type.as_deref() {
            Some(
                "embedding"
                | "embeddings"
                | "decision"
                | "rerank"
                | "image_generation"
                | "audio_transcription"
                | "moderation"
                | "tts"
                | "audio_speech"
                | "speech"
                | "image"
                | "video"
                | "video_generation"
                | "realtime"
                | "transcribe",
            ) => Some(false),
            _ if source == CatalogSource::Ollama
                && has(caps, &["embedding"])
                && !has(caps, &["completion"]) =>
            {
                Some(false)
            }
            _ => None,
        })
        .or_else(|| {
            (modality("text") == Some(false)
                || outputs
                    .as_ref()
                    .is_some_and(|v| !v.contains(&"text") && !v.contains(&"other")))
            .then_some(false)
        });
    for (field, value) in [
        (
            "vision",
            flag(&[
                "vision",
                "image_input",
                "supports_vision",
                "supports_image_input",
                "supports_image_in",
                "supportsImageInput",
            ])
            .or_else(|| modality("image"))
            .or_else(|| advertised(&["vision", "image", "image_input"])),
        ),
        (
            "video",
            flag(&[
                "video",
                "video_input",
                "supports_video",
                "supports_video_input",
                "supports_video_in",
            ])
            .or_else(|| modality("video"))
            .or_else(|| advertised(&["video", "video_input"])),
        ),
        (
            "audio",
            flag(&[
                "audio",
                "audio_input",
                "supports_audio",
                "supports_audio_input",
            ])
            .or_else(|| modality("audio"))
            .or_else(|| advertised(&["audio", "audio_input"])),
        ),
        (
            "file",
            flag(&[
                "pdf_input",
                "supports_pdf_input",
                "file_input",
                "supports_file_input",
            ])
            .or_else(|| match (modality("file"), modality("pdf")) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (file, _) => file,
            })
            .or_else(|| advertised(&["pdf_input", "file_input"])),
        ),
        (
            "tools",
            flag(&[
                "tools",
                "tool_use",
                "tool_call",
                "function_calling",
                "trained_for_tool_use",
                "supports_function_calling",
                "supports_tools",
                "supports_tool_choice",
                "supportsTools",
            ])
            .or_else(|| {
                advertised(&[
                    "tools",
                    "tool_use",
                    "tool_call",
                    "function_calling",
                    "tool_choice",
                ])
            }),
        ),
        (
            "reasoning",
            flag(&[
                "reasoning",
                "thinking",
                "supports_reasoning",
                "supports_thinking",
            ])
            .or_else(|| {
                advertised(&[
                    "reasoning",
                    "thinking",
                    "reasoning_effort",
                    "include_reasoning",
                ])
            }),
        ),
        (
            "streaming",
            flag(&[
                "streaming",
                "stream",
                "supports_streaming",
                "supports_native_streaming",
            ])
            .or_else(|| advertised(&["stream", "streaming"])),
        ),
        (
            "structured_output",
            flag(&[
                "structured_output",
                "structured_outputs",
                "supports_response_schema",
                "supports_structured_outputs",
                "supports_structured_output",
                "supports_response_format",
                "json_mode",
                "json_schema",
            ])
            .or_else(|| {
                advertised(&[
                    "structured_output",
                    "structured_outputs",
                    "json_schema",
                    "json_mode",
                    "response_format",
                ])
            }),
        ),
        ("chat", text_chat),
    ] {
        if let Some(value) = value {
            entry[field] = value.into();
        }
    }
    if flag(&["pdf_input", "supports_pdf_input"]) == Some(true)
        || advertised(&["pdf_input"]) == Some(true)
    {
        let list = inputs.get_or_insert_with(Vec::new);
        if !list.contains(&"pdf") {
            list.push("pdf");
        }
    }
    if let Some(control) = super::chat_reasoning::reported(raw, entry["reasoning"].as_bool()) {
        entry["reasoning"] = true.into();
        control.describe(&mut entry);
    }
    if let Some(list) = inputs {
        entry["input_modalities"] = serde_json::json!(list);
    }
    if let Some(list) = outputs {
        entry["output_modalities"] = serde_json::json!(list);
    }
    entry
}

#[cfg(test)]
mod tests;
