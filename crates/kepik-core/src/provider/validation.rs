//! Responses request validation. Do not copy provider text or parameter values
//! into errors, as either may include prompts, tool data or credentials.
use serde_json::Value;

pub(super) fn diagnostic(envelope: &Value) -> Option<&'static str> {
    let error = &envelope["error"];
    let param = error["param"].as_str().unwrap_or_default();
    match param.split(['.', '[']).next()? {
        "reasoning" if param == "reasoning.summary" => Some("unsupported reasoning summary"),
        "reasoning" => Some("check reasoning settings"),
        "model" => Some("check model access"),
        "tools" => Some("check tool schema"),
        "input" => Some("check input format"),
        "prompt_cache_options" => Some("check prompt caching options"),
        "max_output_tokens" => Some("check output token limit"),
        _ => match error["code"].as_str()? {
            "invalid_function_parameters" => Some("invalid_function_parameters"),
            "unsupported_parameter" => Some("unsupported_parameter"),
            "unsupported_value" => Some("unsupported_value"),
            "unknown_parameter" => Some("unknown_parameter"),
            "invalid_value" => Some("invalid_value"),
            "invalid_type" => Some("invalid_type"),
            "invalid_tool" => Some("invalid_tool"),
            _ => None,
        },
    }
}

/// A request rejected before generation can omit a presentation or caching
/// hint. Never change the model, reasoning effort, storage, tools or prompt.
pub(super) fn omit_rejected_hint(request: &mut Value, envelope: &Value) -> bool {
    let error = &envelope["error"];
    if !matches!(
        error["code"].as_str(),
        Some("unsupported_parameter" | "unknown_parameter" | "unsupported_value")
    ) || !matches!(error["type"].as_str(), None | Some("invalid_request_error"))
        || [
            "response",
            "output",
            "usage",
            "output_text",
            "choices",
            "delta",
            "content",
            "code",
            "status",
            "item",
            "part",
        ]
        .iter()
        .any(|k| !envelope[*k].is_null())
    {
        return false;
    }
    let Some(param) = error["param"].as_str() else {
        return false;
    };
    if param == "reasoning.summary" && request["reasoning"]["summary"] == "auto" {
        request["reasoning"]
            .as_object_mut()
            .unwrap()
            .remove("summary");
        return true;
    }
    if !(matches!(param, "prompt_cache_options" | "prompt_cache_options.mode")
        || (param.starts_with("input[") && param.ends_with(".prompt_cache_breakpoint")))
        || request["prompt_cache_options"]["mode"] != "explicit"
    {
        return false;
    }
    request
        .as_object_mut()
        .unwrap()
        .remove("prompt_cache_options");
    if let Some(input) = request["input"].as_array_mut() {
        for item in input {
            let key = if item["role"] == "user" {
                "content"
            } else if item["type"] == "function_call_output" {
                "output"
            } else {
                continue;
            };
            if let Some(parts) = item[key].as_array_mut() {
                for part in parts {
                    if part["type"] == "input_text" {
                        part.as_object_mut()
                            .unwrap()
                            .remove("prompt_cache_breakpoint");
                    }
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_a_rejected_hint_changes() {
        let mut req = json!({"model":"gpt-6.3-astra","store":false,"tools":[{"type":"namespace","name":"kepik"}],"reasoning":{"effort":"high","summary":"auto"}});
        let err = json!({"error":{"type":"invalid_request_error","code":"unsupported_value","param":"reasoning.summary"}});
        assert!(omit_rejected_hint(&mut req, &err));
        assert_eq!(req["reasoning"], json!({"effort":"high"}));
        assert_eq!(req["store"], false);
        assert_eq!(req["tools"][0]["name"], "kepik");
        assert!(!omit_rejected_hint(&mut req, &err));
    }
    #[test]
    fn cache_fallback_keeps_each_input_and_refuses_ambiguous_failures() {
        let part = json!({"type":"input_text","text":"hello","prompt_cache_breakpoint":{"mode":"explicit"}});
        let mut req = json!({"prompt_cache_options":{"mode":"explicit"},"input":[{"role":"user","content":[part]},{"type":"function_call_output","call_id":"c","output":[part]}]});
        let err = json!({"error":{"code":"unknown_parameter","param":"prompt_cache_options"}});
        for mut bad in [
            err.clone(),
            json!({"error":{"code":"invalid_prompt","param":"prompt_cache_options"}}),
            json!({"error":{"code":"unsupported_value","param":"model","message":"secret"}}),
        ] {
            if bad == err {
                bad["output"] = json!([{"text":"started"}]);
            }
            assert!(!omit_rejected_hint(&mut req, &bad));
            assert!(!diagnostic(&bad).unwrap_or_default().contains("secret"));
        }
        assert!(omit_rejected_hint(&mut req, &err));
        assert!(req.get("prompt_cache_options").is_none());
        for v in [&req["input"][0]["content"], &req["input"][1]["output"]] {
            assert_eq!(v, &json!([{"type":"input_text","text":"hello"}]));
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn rejected_summary_is_retried_once_without_losing_effort() {
    use super::{
        ChatMessage, ProviderClient, ProviderProtocol, ReasoningConfig, ReasoningEffort,
        RequestOptions,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = ProviderClient::with_protocol(
        format!("http://{}", listener.local_addr().unwrap()),
        "fixture",
        ProviderProtocol::OpenAiResponses,
    )
    .with_stateless_tools(Default::default());
    client.client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    let server = tokio::spawn(async move {
        for step in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buf = [0; 2048];
            let body = loop {
                let read = socket.read(&mut buf).await.unwrap();
                assert_ne!(read, 0);
                bytes.extend_from_slice(&buf[..read]);
                if let Some(i) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    if let Ok(value) = serde_json::from_slice::<Value>(&bytes[i + 4..]) {
                        break value;
                    }
                }
            };
            assert_eq!(body["reasoning"]["effort"], "high");
            assert_eq!(body["reasoning"]["summary"] == "auto", step == 0);
            assert_eq!(body["input"][0]["content"], "hello");
            assert_eq!(body["store"], false);
            let error = r#"{"error":{"code":"unsupported_parameter","type":"invalid_request_error","param":"reasoning.summary","message":"secret"}}"#;
            let response=format!("HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",error.len(),error);
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let result = client
        .stream_openai_responses(
            "fixture".into(),
            vec![ChatMessage {
                role: "user".into(),
                content: "hello".into(),
                ..Default::default()
            }],
            &RequestOptions {
                reasoning: Some(ReasoningConfig::Effort(ReasoningEffort::High)),
                ..Default::default()
            },
            None,
        )
        .await;
    let err = result.err().expect("second rejection").to_string();
    assert!(
        err.contains("unsupported reasoning summary") && !err.contains("secret"),
        "{err}"
    );
    server.await.unwrap();
}
