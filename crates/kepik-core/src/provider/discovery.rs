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
    /// and catalog format. Only explicit detail mode issues per-ID GETs.
    pub async fn discover_chat_models(
        &self,
        source: CatalogSource,
        previous: &[Value],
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
        let mut result = DiscoveredModels::default();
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
                } else if source == CatalogSource::Detailed && needs_details(&model) {
                    // Auto-refresh requests details only for unseen IDs.
                    if let Some(old) = cached.get(id).filter(|m| m["detail_checked"] == true) {
                        merge_missing(&mut model, old);
                        result.partial |= model["detail_failed"] == true;
                    } else if details.len() < MAX_DETAILS
                        && !matches!(id, "." | "..")
                        && !id.contains('\\')
                    {
                        model["detail_checked"] = Value::Bool(true);
                        model["detail_failed"] = Value::Bool(true);
                        details.push((result.models.len(), id.to_owned(), None));
                    } else {
                        result.partial = true;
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
        if !details.is_empty() {
            let show = root.map(|base| format!("{base}/api/show"));
            // Metadata only. Bound concurrent local work, time and the bytes
            // consumed across all tag lookups, including chunked responses.
            let requests = futures_util::stream::iter(details)
                .map(|(index, id, digest)| {
                    let request = if source == CatalogSource::Ollama {
                        self.client
                            .post(show.as_deref().expect("checked Ollama base"))
                            .json(&serde_json::json!({"model":id}))
                    } else {
                        let mut target = url.clone();
                        target.set_query(None);
                        // Encode each opaque ID as exactly one segment.
                        target.path_segments_mut().expect("HTTP base").push(&id);
                        self.client.get(target)
                    };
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
                        if let Some(raw) = data.ok().filter(|v| {
                            v.is_object()
                                && v["error"].is_null()
                                && (source == CatalogSource::Ollama || v["id"] == id)
                        }) {
                            let mut entry = describe(&id, &raw, &self.api_key, source);
                            if let Some(d) = digest {
                                entry["digest"] = Value::String(d);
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
        }
        Ok(result)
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

fn needs_details(row: &Value) -> bool {
    row["context_length"].is_null()
        || ["vision", "audio", "video", "input_modalities"]
            .iter()
            .all(|field| row[*field].is_null())
}

fn merge_missing(row: &mut Value, details: &Value) {
    if let (Some(row), Some(extra)) = (row.as_object_mut(), details.as_object()) {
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
        && (key.is_empty() || (value!=key && (key.len()<6 || !value.contains(key))))
        && !value.chars().any(|c| matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
}

fn modalities(raw: &Value) -> Option<Vec<&'static str>> {
    let list = raw.as_array().filter(|v| !v.is_empty())?;
    let mut result = Vec::new();
    for item in list {
        let value = match item.as_str()?.to_ascii_lowercase().as_str() {
            "text" => "text",
            "image" | "images" | "vision" => "image",
            "video" => "video",
            "audio" | "speech" => "audio",
            "file" | "document" => "file",
            "pdf" => "pdf",
            "embedding" | "embeddings" => "embedding",
            "decision" | "decisions" => "decision",
            _ => "other",
        };
        if !result.contains(&value) {
            result.push(value);
        }
    }
    Some(result)
}

fn describe(id: &str, raw: &Value, key: &str, source: CatalogSource) -> Value {
    let mut entry = serde_json::json!({"id":id});
    let caps = &raw["capabilities"];
    let arch = &raw["architecture"];
    let info = &raw["model_info"];
    let top = &raw["top_provider"];
    let limit = &raw["limit"];
    if let Some(name) = [
        &raw["display_name"],
        &raw["displayName"],
        &raw["label"],
        &raw["name"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|name| *name != id && valid_text(name, 120, key))
    {
        entry["label"] = Value::String(name.into());
    }
    let trained = info["general.architecture"]
        .as_str()
        .filter(|a| a.len() <= 64)
        .and_then(|a| info.get(format!("{a}.context_length")));
    let number = |list: &[&Value]| list.iter().find_map(|v| positive_limit(Some(v)));
    for (field, value) in [
        (
            "context_length",
            number(&[
                &raw["context_length"],
                &raw["context_window"],
                &raw["max_context_length"],
                &raw["max_model_len"],
                &raw["max_context_window"],
                &limit["context"],
                &info["context_window"],
                &top["context_length"],
            ])
            .or_else(|| positive_limit(trained)),
        ),
        (
            "max_input_tokens",
            number(&[
                &raw["max_input_tokens"],
                &raw["input_token_limit"],
                &raw["inputTokenLimit"],
                &info["max_input_tokens"],
                &limit["input"],
            ]),
        ),
        (
            "max_output_tokens",
            number(&[
                &raw["max_output_tokens"],
                &raw["max_completion_tokens"],
                &raw["output_token_limit"],
                &raw["outputTokenLimit"],
                &info["max_output_tokens"],
                &limit["output"],
                &top["max_completion_tokens"],
            ]),
        ),
    ] {
        if let Some(value) = value {
            entry[field] = value.into();
        }
    }
    let inputs = [
        &arch["input_modalities"],
        &raw["input_modalities"],
        &raw["inputModalities"],
        &raw["modalities"]["input"],
    ]
    .into_iter()
    .find_map(modalities);
    let outputs = [
        &arch["output_modalities"],
        &raw["output_modalities"],
        &raw["outputModalities"],
        &raw["modalities"]["output"],
    ]
    .into_iter()
    .find_map(modalities);
    let has = |list: &Value, names: &[&str]| {
        list.as_array().is_some_and(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .any(|s| names.contains(&s))
        })
    };
    let params = &raw["supported_parameters"];
    let advertised = |names: &[&str]| -> Option<bool> {
        if has(caps, names) || has(params, names) {
            Some(true)
        } else {
            None
        }
    };
    let flag = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| [caps, raw, info].into_iter().find_map(|v| v[*k].as_bool()))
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
    let text_chat = flag(&["completion_chat", "supports_chat"])
        .or_else(|| match raw["type"].as_str().or(info["mode"].as_str()) {
            Some(
                "embedding"
                | "embeddings"
                | "decision"
                | "rerank"
                | "image_generation"
                | "audio_transcription",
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
            flag(&["vision", "supports_vision", "supports_image_input"])
                .or_else(|| modality("image"))
                .or_else(|| advertised(&["vision", "image"])),
        ),
        (
            "video",
            flag(&["video", "supports_video", "supports_video_input"])
                .or_else(|| modality("video"))
                .or_else(|| advertised(&["video"])),
        ),
        (
            "audio",
            flag(&["audio", "supports_audio", "supports_audio_input"])
                .or_else(|| modality("audio"))
                .or_else(|| advertised(&["audio"])),
        ),
        (
            "tools",
            flag(&[
                "tools",
                "function_calling",
                "trained_for_tool_use",
                "supports_function_calling",
                "supports_tools",
            ])
            .or_else(|| advertised(&["tools", "function_calling", "tool_choice"])),
        ),
        (
            "reasoning",
            flag(&["reasoning", "thinking", "supports_reasoning"])
                .or_else(|| caps["reasoning"].is_object().then_some(true))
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
            flag(&["streaming", "supports_streaming"])
                .or_else(|| advertised(&["stream", "streaming"])),
        ),
        (
            "structured_output",
            flag(&[
                "structured_outputs",
                "supports_response_schema",
                "supports_structured_outputs",
            ])
            .or_else(|| advertised(&["structured_outputs", "json_schema"])),
        ),
        ("chat", text_chat),
    ] {
        if let Some(value) = value {
            entry[field] = value.into();
        }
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
