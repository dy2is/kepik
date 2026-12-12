use crate::provider::{
    ChatMessage, ProviderError, ProviderEvent, ProviderProtocol, ProviderStream,
};
use futures_util::stream;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

type Script = Vec<Result<ProviderEvent, ProviderError>>;
type ScriptQueue = Arc<Mutex<VecDeque<Script>>>;

/// Deterministic provider replay seam for engine and daemon fixtures.
///
/// It captures every normalized request and returns one scripted stream per
/// request. It has no network, credential, or environment dependency.
#[derive(Clone)]
pub struct ScriptedProvider {
    protocol: ProviderProtocol,
    scripts: ScriptQueue,
    requests: Arc<Mutex<Vec<ScriptedRequest>>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScriptedRequest {
    pub protocol: ProviderProtocol,
    pub model: String,
    pub messages: Vec<ChatMessage>,
}

impl ScriptedProvider {
    pub fn new(
        protocol: ProviderProtocol,
        scripts: impl IntoIterator<Item = Vec<Result<ProviderEvent, ProviderError>>>,
    ) -> Self {
        Self {
            protocol,
            scripts: Arc::new(Mutex::new(scripts.into_iter().collect())),
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn requests(&self) -> Vec<ScriptedRequest> {
        self.requests
            .lock()
            .expect("scripted provider lock poisoned")
            .clone()
    }

    pub fn stream(
        &self,
        model: impl Into<String>,
        messages: Vec<ChatMessage>,
    ) -> Result<ProviderStream, ProviderError> {
        let model = model.into();
        self.requests
            .lock()
            .expect("scripted provider lock poisoned")
            .push(ScriptedRequest {
                protocol: self.protocol,
                model,
                messages,
            });
        let script = self
            .scripts
            .lock()
            .expect("scripted provider lock poisoned")
            .pop_front()
            .ok_or_else(|| {
                ProviderError::Protocol("scripted provider has no response left".into())
            })?;
        Ok(Box::pin(stream::iter(script)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    #[tokio::test]
    async fn captures_requests_and_replays_normalized_events() {
        let provider = ScriptedProvider::new(
            ProviderProtocol::OpenAiResponses,
            [vec![
                Ok(ProviderEvent::Text("hello".into())),
                Ok(ProviderEvent::Finish(crate::provider::FinishReason::Stop)),
            ]],
        );
        let mut stream = provider
            .stream(
                "model",
                vec![ChatMessage {
                    role: "user".into(),
                    content: "prompt".into(),
                    tool_call_id: None,
                    tool_calls: None,
                    ..Default::default()
                }],
            )
            .unwrap();
        assert_eq!(
            stream.next().await.unwrap().unwrap(),
            ProviderEvent::Text("hello".into())
        );
        assert_eq!(provider.requests().len(), 1);
        assert_eq!(
            provider.requests()[0].protocol,
            ProviderProtocol::OpenAiResponses
        );
    }
}
