use super::{
    validate_staged_message_fields, ChatMessage, MediaPart, ProviderClient, ProviderError,
    ProviderProtocol,
};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};

/// A kind describes the attachment, independently of any model's capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Audio,
    Video,
    File,
}

impl MediaKind {
    pub(crate) const ALL: [Self; 4] = [Self::Image, Self::Audio, Self::Video, Self::File];

    pub fn of(media_type: &str) -> Option<Self> {
        match media_type {
            "image/png" | "image/jpeg" | "image/webp" | "image/gif" => Some(Self::Image),
            "application/pdf" => Some(Self::File),
            _ => {
                let (kind, subtype) = media_type.split_once('/')?;
                if !(1..=127).contains(&subtype.len())
                    || !subtype.as_bytes()[0].is_ascii_alphanumeric()
                    || !subtype
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_-.+".contains(&b))
                {
                    return None;
                }
                match kind {
                    "audio" => Some(Self::Audio),
                    "video" => Some(Self::Video),
                    _ => None,
                }
            }
        }
    }

    fn label(self, count: usize) -> &'static str {
        match (self, count) {
            (Self::Image, 1) => "image",
            (Self::Image, _) => "images",
            (Self::Audio, 1) => "audio clip",
            (Self::Audio, _) => "audio clips",
            (Self::Video, 1) => "video",
            (Self::Video, _) => "videos",
            (Self::File, 1) => "PDF",
            (Self::File, _) => "PDFs",
        }
    }
}

/// Kinds permitted for a request. New kinds require an explicit opt-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputPolicy {
    pub vision: bool,
    pub audio: bool,
    pub video: bool,
    pub file: bool,
}

impl Default for InputPolicy {
    fn default() -> Self {
        Self {
            vision: true,
            ..Self::NONE
        }
    }
}

impl InputPolicy {
    const NONE: Self = Self {
        vision: false,
        audio: false,
        video: false,
        file: false,
    };

    /// Wire encoders available on this route, independent of model and account.
    /// Both Responses paths use the same content part encoder.
    pub const fn sendable(protocol: ProviderProtocol, _stateless: bool) -> Self {
        let (audio, video, file) = match protocol {
            ProviderProtocol::OpenAi | ProviderProtocol::Gemini => (true, true, true),
            ProviderProtocol::Anthropic | ProviderProtocol::OpenAiResponses => (false, false, true),
        };
        Self {
            vision: true,
            audio,
            video,
            file,
        }
    }

    fn allows(self, kind: MediaKind) -> bool {
        match kind {
            MediaKind::Image => self.vision,
            MediaKind::Audio => self.audio,
            MediaKind::Video => self.video,
            MediaKind::File => self.file,
        }
    }
}

impl ProviderClient {
    pub fn with_input_policy(mut self, policy: InputPolicy) -> Self {
        self.input_policy = policy;
        self
    }

    pub fn sendable_inputs(&self, model: &str) -> InputPolicy {
        self.resolve_protocol(model)
            .map_or(InputPolicy::NONE, |protocol| {
                InputPolicy::sendable(protocol, self.uses_stateless_responses())
            })
    }

    /// Context allowances for this model. Attachments it will not receive,
    /// for example after a model switch, must not push older messages out.
    pub(crate) fn media_tokens(&self, model: &str) -> crate::context_budget::MediaTokens {
        let route = self.sendable_inputs(model);
        crate::context_budget::MediaTokens::default()
            .only(|kind| self.input_policy.allows(kind) && route.allows(kind))
    }

    /// Validate the original first. Only the disposable request may lose parts.
    pub(super) fn prepare_media(
        &self,
        protocol: ProviderProtocol,
        messages: &[ChatMessage],
    ) -> Result<Option<Vec<ChatMessage>>, ProviderError> {
        validate_staged_message_fields(messages)?;
        let route = InputPolicy::sendable(protocol, self.uses_stateless_responses());
        let accepts = |part: &MediaPart| {
            let kind = part.kind();
            self.input_policy.allows(kind)
                && route.allows(kind)
                && (protocol != ProviderProtocol::OpenAi
                    || kind != MediaKind::Audio
                    || audio_format(&part.media_type).is_some())
        };
        if messages
            .iter()
            .filter_map(|m| m.media.as_ref())
            .flatten()
            .all(accepts)
        {
            return Ok(None);
        }
        let mut filtered = Vec::with_capacity(messages.len());
        for original in messages {
            let Some(parts) = &original.media else {
                filtered.push(original.clone());
                continue;
            };
            // Avoid copying discarded base64 payloads on a model switch.
            let mut retained = Vec::new();
            let mut omitted = [0usize; 4];
            for part in parts {
                if accepts(part) {
                    retained.push(part.clone());
                } else {
                    omitted[part.kind() as usize] += 1;
                }
            }
            let mut message = ChatMessage {
                role: original.role.clone(),
                content: original.content.clone(),
                tool_call_id: original.tool_call_id.clone(),
                tool_name: original.tool_name.clone(),
                media: (!retained.is_empty()).then_some(retained),
                ..Default::default()
            };
            let mut labels = Vec::new();
            for kind in MediaKind::ALL {
                let count = omitted[kind as usize];
                if count != 0 {
                    labels.push(format!("{count} {}", kind.label(count)));
                }
            }
            if !labels.is_empty() {
                if !message.content.is_empty() {
                    message.content.push('\n');
                }
                message.content.push_str(&format!(
                    "[{} not sent: unavailable for this model or connection.]",
                    labels.join(", ")
                ));
            }
            filtered.push(message);
        }
        Ok(Some(filtered))
    }
}

// Chat Completions uses a format name, unlike Gemini's MIME field.
// OpenAI Chat input_audio and OpenRouter's supported Chat input formats.
fn audio_format(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/wav" | "audio/wave" | "audio/x-wav" | "audio/vnd.wave" => "wav",
        "audio/aiff" | "audio/x-aiff" => "aiff",
        "audio/aac" | "audio/x-aac" => "aac",
        "audio/ogg" => "ogg",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "audio/pcm16" => "pcm16",
        "audio/pcm24" => "pcm24",
        _ => return None,
    })
}

impl MediaPart {
    fn kind(&self) -> MediaKind {
        MediaKind::of(&self.media_type).expect("validated user media")
    }

    fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.media_type, self.data)
    }

    pub(super) fn chat_part(&self) -> Value {
        match self.kind() {
            MediaKind::Image => json!({"type":"image_url","image_url":{"url":self.data_url()}}),
            MediaKind::Video => json!({"type":"video_url","video_url":{"url":self.data_url()}}),
            MediaKind::Audio => json!({"type":"input_audio","input_audio":{
                "data":self.data,"format":audio_format(&self.media_type).expect("validated audio format")
            }}),
            MediaKind::File => json!({"type":"file","file":{
                "filename":"document.pdf","file_data":self.data_url()
            }}),
        }
    }

    pub(super) fn responses_part(&self) -> Value {
        match self.kind() {
            MediaKind::Image => json!({"type":"input_image","image_url":self.data_url()}),
            MediaKind::File => {
                json!({"type":"input_file","filename":"document.pdf","file_data":self.data_url()})
            }
            _ => unreachable!("checked Responses input"),
        }
    }

    pub(super) fn anthropic_part(&self) -> Value {
        let block = match self.kind() {
            MediaKind::Image => "image",
            MediaKind::File => "document",
            _ => unreachable!("checked Messages input"),
        };
        json!({"type":block,"source":{"type":"base64","media_type":self.media_type,"data":self.data}})
    }
}

/// One slot per engine turn, shared with the current stream. Only the kinds
/// cross the decoder boundary, never gateway-supplied text.
#[derive(Clone, Default)]
pub(crate) struct MediaNotice(Arc<OnceLock<[bool; 4]>>);

impl MediaNotice {
    pub(crate) fn text(&self) -> Option<String> {
        let replaced = self.0.get()?;
        let labels: Vec<_> = MediaKind::ALL
            .into_iter()
            .filter(|kind| replaced[*kind as usize])
            .map(|kind| kind.label(1))
            .collect();
        let it = if labels.len() == 1 { "it" } else { "them" };
        Some(format!(
            "The service replaced your {} with a text placeholder. The model did not see {it}.",
            labels.join(" and ")
        ))
    }

    pub(super) fn watch(&self, messages: &[ChatMessage]) -> Option<SentMedia> {
        let mut sent = [false; 4];
        for part in messages.iter().filter_map(|m| m.media.as_ref()).flatten() {
            sent[part.kind() as usize] = true;
        }
        sent.contains(&true).then(|| SentMedia {
            sent,
            notice: self.clone(),
        })
    }
}

pub(super) struct SentMedia {
    sent: [bool; 4],
    notice: MediaNotice,
}

impl SentMedia {
    pub(super) fn observe(&self, frame: &Value) {
        let Some(fields) = frame.as_object() else {
            return;
        };
        let mut replaced = [false; 4];
        for (key, value) in fields {
            if !(key.ends_with("ignored-parameters") || key.ends_with("ignored_parameters")) {
                continue;
            }
            let Some(entries) = value.as_array() else {
                continue;
            };
            if !entries.iter().all(Value::is_string) {
                continue;
            }
            for entry in entries.iter().filter_map(Value::as_str) {
                // Match the ignored part itself, not an option like image.detail.
                let path = entry.split("->").next().unwrap_or_default();
                let token = path.trim().rsplit(['.', '[', ']', '/']).next();
                let kind = match token {
                    Some("image" | "image_url" | "input_image") => MediaKind::Image,
                    Some("audio" | "input_audio" | "audio_url") => MediaKind::Audio,
                    Some("video" | "input_video" | "video_url") => MediaKind::Video,
                    Some("file" | "input_file" | "document" | "pdf") => MediaKind::File,
                    _ => continue,
                };
                replaced[kind as usize] |= self.sent[kind as usize];
            }
        }
        if replaced.contains(&true) {
            let _ = self.notice.0.set(replaced);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{
        tests::{
            call_fixture_chat, capture_chat_body, chat_body_fixture, fixture_client,
            ChatEntrypoint, TEST_PROTOCOLS,
        },
        ProjectedRequest, ProviderEvent, RequestOptions, ResponseHistory,
    };
    use futures_util::StreamExt;
    use ProviderProtocol::*;

    const ALL: InputPolicy = InputPolicy {
        vision: true,
        audio: true,
        video: true,
        file: true,
    };
    const PHOTO: &str = "image/png";
    const AUDIO: &str = "audio/mpeg";
    const VIDEO: &str = "video/mp4";
    const PDF: &str = "application/pdf";

    fn user(text: &str, mimes: &[&str]) -> ChatMessage {
        ChatMessage {
            role: "user".into(),
            content: text.into(),
            media: (!mimes.is_empty()).then(|| {
                mimes
                    .iter()
                    .map(|mime| MediaPart {
                        media_type: (*mime).into(),
                        data: "AQID".into(),
                    })
                    .collect()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn kinds_accept_only_supported_mime_families() {
        for mime in [PHOTO, "image/jpeg", "image/gif", "image/webp"] {
            assert_eq!(MediaKind::of(mime), Some(MediaKind::Image));
        }
        assert_eq!(MediaKind::of("audio/vnd.wave"), Some(MediaKind::Audio));
        assert_eq!(MediaKind::of("video/x-matroska"), Some(MediaKind::Video));
        assert_eq!(MediaKind::of(PDF), Some(MediaKind::File));
        for mime in [
            "",
            "application/zip",
            "text/plain",
            "image/svg+xml",
            "image/jpg",
            "audio/",
            "video/*",
            "video/../x",
            "video/-bad",
            "audio/mpeg;foo",
            "video/mp4\r\n",
            "other/mpeg",
        ] {
            assert_eq!(MediaKind::of(mime), None, "{mime:?}");
        }
        assert!(MediaKind::of(&format!("audio/{}", "a".repeat(128))).is_none());
    }

    #[test]
    fn advertised_encoders_follow_the_actual_route_without_a_model_heuristic() {
        let photo = InputPolicy::default();
        assert_eq!(
            photo,
            InputPolicy {
                vision: true,
                ..InputPolicy::NONE
            }
        );
        for (protocol, can) in [
            (OpenAi, ALL),
            (Gemini, ALL),
            (
                Anthropic,
                InputPolicy {
                    file: true,
                    ..photo
                },
            ),
            (
                OpenAiResponses,
                InputPolicy {
                    file: true,
                    ..photo
                },
            ),
        ] {
            let client = fixture_client("http://127.0.0.1:1".into(), protocol)
                .with_input_policy(InputPolicy::NONE);
            assert_eq!(client.sendable_inputs("claude-example"), can);
            assert_eq!(InputPolicy::sendable(protocol, false), can);
            let stateless = client.with_stateless_tools(ResponseHistory::default());
            assert_eq!(stateless.sendable_inputs("m"), can);
            assert_eq!(InputPolicy::sendable(protocol, true), can);
        }
    }

    async fn request(
        protocol: ProviderProtocol,
        stateless: bool,
        policy: InputPolicy,
        history: &[ChatMessage],
        projected: bool,
    ) -> Value {
        let (base, server) = chat_body_fixture(protocol, ChatEntrypoint::ProtocolOptions).await;
        let mut client = fixture_client(base, protocol).with_input_policy(policy);
        if stateless {
            client = client.with_stateless_tools(ResponseHistory::default());
        }
        if projected {
            let view = ProjectedRequest {
                messages: history.to_vec(),
                ..Default::default()
            };
            let mut stream = client
                .stream_chat_projected(
                    protocol,
                    "fixture-model".into(),
                    &view,
                    &RequestOptions::default(),
                )
                .await
                .unwrap();
            let mut last = None;
            while let Some(event) = stream.next().await {
                last = Some(event.unwrap());
            }
            assert_eq!(last, Some(ProviderEvent::Done));
            assert_eq!(view.messages, history);
        } else {
            call_fixture_chat(
                &client,
                ChatEntrypoint::ProtocolOptions,
                protocol,
                history.to_vec(),
                &RequestOptions::default(),
            )
            .await
            .unwrap();
        }
        server.await.unwrap()
    }

    #[tokio::test]
    async fn exact_loopback_bodies_cover_each_encoder_and_both_entries() {
        for projected in [false, true] {
            for protocol in TEST_PROTOCOLS {
                let mimes = match protocol {
                    OpenAi | Gemini => vec![PHOTO, AUDIO, "audio/wav", VIDEO, PDF],
                    _ => vec![PHOTO, PDF],
                };
                let body =
                    request(protocol, false, ALL, &[user("compare", &mimes)], projected).await;
                let expected = match protocol {
                    OpenAi => json!({
                        "model":"fixture-model","stream":true,"stream_options":{"include_usage":true},
                        "messages":[{"role":"user","content":[
                            {"type":"text","text":"compare"},
                            {"type":"image_url","image_url":{"url":"data:image/png;base64,AQID"}},
                            {"type":"input_audio","input_audio":{"data":"AQID","format":"mp3"}},
                            {"type":"input_audio","input_audio":{"data":"AQID","format":"wav"}},
                            {"type":"video_url","video_url":{"url":"data:video/mp4;base64,AQID"}},
                            {"type":"file","file":{"filename":"document.pdf","file_data":"data:application/pdf;base64,AQID"}}
                        ]}]
                    }),
                    Anthropic => json!({
                        "model":"fixture-model","stream":true,"max_tokens":8192,
                        "messages":[{"role":"user","content":[
                            {"type":"text","text":"compare"},
                            {"type":"image","source":{"type":"base64","media_type":PHOTO,"data":"AQID"}},
                            {"type":"document","source":{"type":"base64","media_type":PDF,"data":"AQID"}}
                        ]}]
                    }),
                    OpenAiResponses => json!({
                        "model":"fixture-model","stream":true,"input":[{"role":"user","content":[
                            {"type":"input_text","text":"compare"},
                            {"type":"input_image","image_url":"data:image/png;base64,AQID"},
                            {"type":"input_file","filename":"document.pdf","file_data":"data:application/pdf;base64,AQID"}
                        ]}]
                    }),
                    Gemini => json!({
                        "contents":[{"role":"user","parts":[
                            {"text":"compare"},
                            {"inlineData":{"mimeType":PHOTO,"data":"AQID"}},
                            {"inlineData":{"mimeType":AUDIO,"data":"AQID"}},
                            {"inlineData":{"mimeType":"audio/wav","data":"AQID"}},
                            {"inlineData":{"mimeType":VIDEO,"data":"AQID"}},
                            {"inlineData":{"mimeType":PDF,"data":"AQID"}}
                        ]}]
                    }),
                };
                assert_eq!(body, expected, "{protocol:?} projected={projected}");
            }
        }
    }

    #[tokio::test]
    async fn policy_replaces_every_denied_part_in_its_own_message_once() {
        let history = [
            user("Earlier", &[VIDEO, VIDEO, PDF, AUDIO]),
            user("", &[PHOTO, VIDEO]),
            user("Continue", &[]),
        ];
        for projected in [false, true] {
            let body = request(OpenAi, false, InputPolicy::default(), &history, projected).await;
            assert_eq!(
                body["messages"],
                json!([
                    {"role":"user","content":"Earlier\n[1 audio clip, 2 videos, 1 PDF not sent: unavailable for this model or connection.]"},
                    {"role":"user","content":[{"type":"text","text":"[1 video not sent: unavailable for this model or connection.]"},{"type":"image_url","image_url":{"url":"data:image/png;base64,AQID"}}]},
                    {"role":"user","content":"Continue"}
                ])
            );
            let body = request(OpenAi, false, InputPolicy::NONE, &history, projected).await;
            assert!(!body.to_string().contains("AQID"));
            assert!(body.to_string().contains("1 image, 1 video not sent"));
        }
    }

    #[tokio::test]
    async fn legacy_send_chat_applies_policy_and_preserves_enabled_parts() {
        let (base, server) = chat_body_fixture(OpenAi, ChatEntrypoint::Send).await;
        let client = fixture_client(base, OpenAi).with_input_policy(InputPolicy {
            vision: false,
            audio: true,
            video: false,
            file: false,
        });
        call_fixture_chat(
            &client,
            ChatEntrypoint::Send,
            OpenAi,
            vec![user("", &[VIDEO, PHOTO, AUDIO])],
            &RequestOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            server.await.unwrap(),
            json!({
                "model":"fixture-model","stream":false,"messages":[{"role":"user","content":[
                    {"type":"text","text":"[1 image, 1 video not sent: unavailable for this model or connection.]"},
                    {"type":"input_audio","input_audio":{"data":"AQID","format":"mp3"}}
                ]}]
            })
        );
    }

    #[tokio::test]
    async fn unsupported_route_omits_historical_video_even_with_opt_in() {
        let history = [user("Earlier", &[VIDEO, AUDIO]), user("Continue", &[])];
        for projected in [false, true] {
            for (protocol, stateless) in [
                (Anthropic, false),
                (OpenAiResponses, false),
                (OpenAiResponses, true),
            ] {
                let body = request(protocol, stateless, ALL, &history, projected)
                    .await
                    .to_string();
                assert!(!body.contains("AQID"));
                assert!(body.contains("Earlier\\n[1 audio clip, 1 video not sent"));
                assert!(body.contains("Continue"));
            }
        }
    }

    #[tokio::test]
    async fn stateless_responses_uses_input_file_only_with_pdf_permission() {
        let history = [user("", &[PDF, PHOTO])];
        for projected in [false, true] {
            let body = request(OpenAiResponses, true, ALL, &history, projected).await;
            assert_eq!(
                body,
                json!({
                    "model":"fixture-model","stream":true,"store":false,
                    "input":[{"role":"user","content":[
                        {"type":"input_file","filename":"document.pdf","file_data":"data:application/pdf;base64,AQID"},
                        {"type":"input_image","image_url":"data:image/png;base64,AQID"}
                    ]}]
                })
            );
            let body = request(
                OpenAiResponses,
                true,
                InputPolicy::default(),
                &history,
                projected,
            )
            .await;
            assert_eq!(
                body["input"][0]["content"],
                json!([
                    {"type":"input_text","text":"[1 PDF not sent: unavailable for this model or connection.]"},
                    {"type":"input_image","image_url":"data:image/png;base64,AQID"}
                ])
            );
        }
    }

    #[test]
    fn chat_audio_uses_only_documented_formats() {
        for (mime, name) in [
            ("audio/mpeg", "mp3"),
            ("audio/x-wav", "wav"),
            ("audio/ogg", "ogg"),
            ("audio/x-aiff", "aiff"),
            ("audio/aac", "aac"),
            ("audio/x-flac", "flac"),
            ("audio/mp4", "m4a"),
            ("audio/pcm16", "pcm16"),
            ("audio/pcm24", "pcm24"),
        ] {
            assert_eq!(audio_format(mime), Some(name));
        }
        let client = fixture_client("http://127.0.0.1:1".into(), OpenAi).with_input_policy(ALL);
        for mime in ["audio/webm", "audio/x-private"] {
            let history = [user("listen", &[mime])];
            let filtered = client.prepare_media(OpenAi, &history).unwrap().unwrap();
            assert_eq!(filtered[0].media, None);
            assert!(filtered[0].content.contains("1 audio clip not sent"));
            assert!(client.prepare_media(Gemini, &history).unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn malformed_parts_are_refused_before_http_even_when_filtered() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        for protocol in TEST_PROTOCOLS {
            let client =
                fixture_client(base.clone(), protocol).with_input_policy(InputPolicy::NONE);
            for mime in [PHOTO, AUDIO, VIDEO, PDF, "text/plain"] {
                let mut bad = user("never transmit", &[mime]);
                if mime != "text/plain" {
                    bad.media.as_mut().unwrap()[0].data = "AB=C".into();
                }
                let view = ProjectedRequest {
                    messages: vec![bad],
                    ..Default::default()
                };
                let result = client
                    .stream_chat_projected(
                        protocol,
                        "fixture-model".into(),
                        &view,
                        &RequestOptions::default(),
                    )
                    .await;
                assert!(matches!(result, Err(ProviderError::Configuration(_))));
                assert!(
                    matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock)
                );
            }
        }
    }

    #[test]
    fn empty_media_is_invalid() {
        let mut message = user("", &[]);
        message.media = Some(Vec::new());
        assert!(validate_staged_message_fields(&[message]).is_err());
    }

    #[test]
    fn media_validation_checks_base64_for_every_kind() {
        for mime in [PHOTO, AUDIO, VIDEO, PDF] {
            let mut message = user("", &[mime]);
            for invalid in ["", "AA", "A===", "?BCD", "AA=A"] {
                message.media.as_mut().unwrap()[0].data = invalid.into();
                assert!(validate_staged_message_fields(&[message.clone()]).is_err());
            }
        }
    }

    #[test]
    fn media_validation_retains_the_original_size_bound() {
        let mut message = user("", &[AUDIO]);
        message.media.as_mut().unwrap()[0].data = "A".repeat(24_000_000);
        validate_staged_message_fields(std::slice::from_ref(&message)).unwrap();
        message.media.as_mut().unwrap()[0].data.push_str("AAAA");
        assert!(validate_staged_message_fields(std::slice::from_ref(&message)).is_err());
    }

    #[test]
    fn media_validation_rejects_tool_calls_on_user_parts() {
        let mut invalid = user("", &[PHOTO]);
        invalid.tool_calls = Some(Vec::new());
        assert!(validate_staged_message_fields(&[invalid]).is_err());
    }

    #[test]
    fn media_validation_is_user_only() {
        let mut invalid = user("", &[VIDEO]);
        invalid.role = "assistant".into();
        assert!(validate_staged_message_fields(&[invalid]).is_err());
    }

    #[test]
    fn unknown_types_with_valid_base64_are_invalid_even_when_policy_denies_all() {
        let client = fixture_client("http://127.0.0.1:1".into(), OpenAi)
            .with_input_policy(InputPolicy::NONE);
        let history = [user("", &["text/plain"])];
        assert!(validate_staged_message_fields(&history).is_err());
        assert!(client.prepare_media(OpenAi, &history).is_err());
    }

    #[test]
    fn no_watch_without_media() {
        assert!(MediaNotice::default()
            .watch(&[user("hello", &[])])
            .is_none());
    }

    #[test]
    fn malformed_gateway_arrays_are_ignored_as_a_whole() {
        let notice = MediaNotice::default();
        let watch = notice.watch(&[user("", &[PHOTO])]).unwrap();
        watch.observe(&json!({"ignored-parameters":["image",false]}));
        assert!(notice.text().is_none());
    }

    #[test]
    fn gateway_requires_an_exact_top_level_suffix() {
        let notice = MediaNotice::default();
        let watch = notice.watch(&[user("", &[PHOTO])]).unwrap();
        watch.observe(&json!({"extra":{"ignored-parameters":["image"]}}));
        watch.observe(&json!({"ignored-parameters-extra":["image"]}));
        assert!(notice.text().is_none());
    }

    #[test]
    fn ignored_parameters_require_a_media_entry() {
        let notice = MediaNotice::default();
        let watch = notice.watch(&[user("", &[PHOTO])]).unwrap();
        for frame in [
            json!({"ignored-parameters":["max_tokens","messages.content.image_size","text->image","image.detail"]}),
            json!({"ignored_parameters":[]}),
            json!({"ignored-parameters":"image"}),
            json!({"ignored_parameters":{"image":"placeholder"}}),
        ] {
            watch.observe(&frame);
            assert!(notice.text().is_none(), "{frame}");
        }
        watch.observe(
            &json!({"x-ignored_parameters":["a","messages[0].content.image_url->private"]}),
        );
        assert_eq!(
            notice.text().unwrap(),
            "The service replaced your image with a text placeholder. The model did not see it."
        );
    }

    #[test]
    fn gateway_uses_only_the_matching_sent_kind() {
        for (mime, path, label) in [
            (AUDIO, "input_audio", "audio clip"),
            (VIDEO, "video_url", "video"),
            (PDF, "input_file", "PDF"),
        ] {
            let notice = MediaNotice::default();
            let watch = notice.watch(&[user("", &[mime])]).unwrap();
            watch.observe(
                &json!({"prefix-ignored-parameters":["image",format!("content.{path}->private")]}),
            );
            let expected = format!("The service replaced your {label} with a text placeholder. The model did not see it.");
            assert_eq!(notice.text().unwrap(), expected);
        }
    }

    #[test]
    fn one_note_names_every_replaced_kind() {
        let notice = MediaNotice::default();
        let watch = notice.watch(&[user("", &[PDF, PHOTO])]).unwrap();
        watch.observe(&json!({"ignored-parameters":["content.file","content.image","video"]}));
        assert_eq!(
            notice.text().unwrap(),
            "The service replaced your image and PDF with a text placeholder. The model did not see them."
        );
    }

    #[tokio::test]
    async fn every_projected_decoder_matches_the_actual_sent_kind() {
        for (protocol, path, mime, body, expected) in [
            (
                OpenAi,
                "/v1/chat/completions",
                AUDIO,
                concat!(
                    "data: {\"x-ignored_parameters\":[\"input_audio\"],\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                ),
                "audio clip",
            ),
            (
                Anthropic,
                "/v1/messages",
                PDF,
                "data: {\"ignored-parameters\":[\"document\"],\"type\":\"message_stop\"}\n\n",
                "PDF",
            ),
            (
                OpenAiResponses,
                "/v1/responses",
                PDF,
                "data: {\"ignored-parameters\":[\"input_file\"],\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n",
                "PDF",
            ),
            (
                Gemini,
                "/v1beta/models/fixture-model:streamGenerateContent?alt=sse",
                VIDEO,
                "data: {\"ignored-parameters\":[\"video\"],\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n",
                "video",
            ),
        ] {
            let (base, server) = capture_chat_body(path, "text/event-stream", body).await;
            let client = fixture_client(base, protocol).with_input_policy(ALL);
            let view = ProjectedRequest {
                messages: vec![user("", &[mime])],
                ..Default::default()
            };
            let notice = MediaNotice::default();
            let mut stream = client
                .stream_chat_projected_with_notice(
                    protocol,
                    "fixture-model".into(),
                    &view,
                    &RequestOptions::default(),
                    Some(&notice),
                )
                .await
                .unwrap();
            while let Some(event) = stream.next().await {
                event.unwrap();
            }
            assert!(server.await.unwrap().to_string().contains("AQID"));
            let text = format!("The service replaced your {expected} with a text placeholder. The model did not see it.");
            assert_eq!(notice.text().unwrap(), text);
        }
    }
}
