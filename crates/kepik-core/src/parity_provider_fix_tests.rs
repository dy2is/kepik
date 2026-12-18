/// Regression suite for the provider-layer fix pass (evidence lane-provider):
/// D1 header deadline, P1 Anthropic grouping, P3 MiniMax, P4 leak filter,
/// P5 `[DONE]` finalize, P6/D3 keepalive tolerance, P7 HTML classification,
/// P8 id/name overwrite, P9 Gemini declared names. Every test has a named
/// inverse-mutation run recorded in
/// /var/tmp/kern-n1-20261111-bZ4Old/rust-probe-review/fix/evidence/lane-provider/mutations/.
#[cfg(test)]
mod parity_provider_fix_tests {
    use super::*;
    use crate::provider::tests::{chat_body_fixture, fixture_client, ChatEntrypoint};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// D1: a provider that accepts the connection and never sends headers must
    /// fail with a typed header-stall inside the deadline — previously the
    /// request parked forever (`session running` with no bound).
    #[tokio::test]
    async fn hung_accept_fails_with_a_typed_header_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let _server = tokio::spawn(async move {
            // Accept, then never write a byte: headers must never arrive.
            let (_socket, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        let client = fixture_client(format!("http://{address}"), ProviderProtocol::OpenAi)
            .with_headers_timeout(Duration::from_millis(250));
        let result = timeout(
            Duration::from_secs(4),
            client.stream_chat_with_protocol(
                ProviderProtocol::OpenAi,
                "fixture-model".into(),
                vec![ChatMessage {
                    role: "user".into(),
                    content: "hello".into(),
                    ..Default::default()
                }],
            ),
        )
        .await
        .expect("outer watchdog must prove the inner header deadline fires");
        match result {
            Err(ProviderError::Stall { phase, seconds }) => {
                assert_eq!(phase, "request headers");
                assert!(seconds >= 1);
            }
            Err(other) => panic!("expected header Stall error, got {other:?}"),
            Ok(_) => panic!("expected header Stall error, got a live stream"),
        }
    }

    /// P1: a parallel tool batch must become ONE user message with every
    /// tool_result block, and empty assistant text must be skipped — Anthropic
    /// rejects two same-role messages in a row and empty text blocks.
    #[tokio::test]
    async fn anthropic_merges_tool_results_and_skips_empty_blocks() {
        let (base, server) =
            chat_body_fixture(ProviderProtocol::Anthropic, ChatEntrypoint::ProtocolOptions).await;
        let client = fixture_client(base, ProviderProtocol::Anthropic);
        let messages = vec![
            ChatMessage {
                role: "assistant".into(),
                content: String::new(),
                tool_calls: Some(vec![
                    ChatToolCall {
                        id: "a".into(),
                        name: "read".into(),
                        arguments: serde_json::json!({}),
                    },
                    ChatToolCall {
                        id: "b".into(),
                        name: "read".into(),
                        arguments: serde_json::json!({}),
                    },
                ]),
                ..Default::default()
            },
            ChatMessage {
                role: "tool".into(),
                content: "alpha".into(),
                tool_call_id: Some("a".into()),
                ..Default::default()
            },
            ChatMessage {
                role: "tool".into(),
                content: "beta".into(),
                tool_call_id: Some("b".into()),
                ..Default::default()
            },
            // Empty steering after the group must not append an empty block.
            ChatMessage {
                role: "user".into(),
                content: String::new(),
                ..Default::default()
            },
            // Plain user steering merges into the same trailing user message.
            ChatMessage {
                role: "user".into(),
                content: "keep going".into(),
                ..Default::default()
            },
        ];
        let _stream = client
            .stream_chat_with_protocol_options(
                ProviderProtocol::Anthropic,
                "claude-fixture".into(),
                messages,
                &RequestOptions::default(),
            )
            .await
            .unwrap();
        let body = server.await.unwrap();
        let wire: Vec<Value> = serde_json::from_value(body["messages"].clone()).unwrap();
        // assistant(tool_use a, tool_use b), then ONE user with
        // [tool_result a, tool_result b, text "keep going"].
        assert_eq!(wire.len(), 2, "wire messages: {wire:#?}");
        assert_eq!(wire[0]["role"], "assistant");
        let assistant_blocks = wire[0]["content"].as_array().unwrap();
        assert_eq!(assistant_blocks.len(), 2);
        assert!(
            assistant_blocks
                .iter()
                .all(|block| block["type"] == "tool_use"),
            "empty assistant text must not be replayed: {assistant_blocks:#?}"
        );
        assert_eq!(wire[1]["role"], "user");
        let user_blocks = wire[1]["content"].as_array().unwrap();
        assert_eq!(user_blocks.len(), 3, "{user_blocks:#?}");
        let ids: Vec<&str> = user_blocks
            .iter()
            .map(|block| block["tool_use_id"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(ids, ["a", "b", ""]);
        assert_eq!(user_blocks[0]["content"], "alpha");
        assert_eq!(user_blocks[1]["content"], "beta");
        assert_eq!(user_blocks[2]["text"], "keep going");
    }

    /// P2 wire half: Anthropic/Gemini consume `max_output_tokens` instead of a
    /// hardcoded cap (the 321 value already used by the existing body tests;
    /// the engine half lives in engine tests).
    #[tokio::test]
    async fn anthropic_body_uses_configured_max_output_tokens() {
        let (base, server) =
            chat_body_fixture(ProviderProtocol::Anthropic, ChatEntrypoint::ProtocolOptions).await;
        let client = fixture_client(base, ProviderProtocol::Anthropic);
        let options = RequestOptions {
            max_output_tokens: Some(321),
            ..RequestOptions::default()
        };
        let _stream = client
            .stream_chat_with_protocol_options(
                ProviderProtocol::Anthropic,
                "claude-fixture".into(),
                vec![ChatMessage {
                    role: "user".into(),
                    content: "hello".into(),
                    ..Default::default()
                }],
                &options,
            )
            .await
            .unwrap();
        let body = server.await.unwrap();
        assert_eq!(body["max_tokens"], 321);
    }

    /// P3: MiniMax/MiMo ids send `reasoning_split` (the structured tool-calls
    /// opt-in the oracle sets) and raw `]<]minimax>[` delimiter tokens never
    /// reach the transcript.
    #[tokio::test]
    async fn minimax_sends_reasoning_split_and_strips_raw_tokens() {
        let (base, server) = chat_body_fixture(
            ProviderProtocol::OpenAi,
            ChatEntrypoint::ProtocolOptions,
        )
        .await;
        let client = fixture_client(base, ProviderProtocol::OpenAi);
        let _stream = client
            .stream_chat_with_protocol_options(
                ProviderProtocol::OpenAi,
                "minimax-m2".into(),
                vec![ChatMessage {
                    role: "user".into(),
                    content: "hello".into(),
                    ..Default::default()
                }],
                &RequestOptions::default(),
            )
            .await
            .unwrap();
        let body = server.await.unwrap();
        assert_eq!(body["reasoning_split"], true, "minimax body: {body:#}");

        // Non-minimax models must keep the request shape unchanged.
        let (base, server) = chat_body_fixture(
            ProviderProtocol::OpenAi,
            ChatEntrypoint::ProtocolOptions,
        )
        .await;
        let client = fixture_client(base, ProviderProtocol::OpenAi);
        let _stream = client
            .stream_chat_with_protocol_options(
                ProviderProtocol::OpenAi,
                "fixture-model".into(),
                vec![ChatMessage {
                    role: "user".into(),
                    content: "hello".into(),
                    ..Default::default()
                }],
                &RequestOptions::default(),
            )
            .await
            .unwrap();
        assert!(server.await.unwrap().get("reasoning_split").is_none());

        // Splitter: complete delimiters vanish even when split across chunks.
        let mut filter = MiniMaxFilter::default();
        let chunk_1 = "visible ]<";
        let out_1 = filter.feed(chunk_1);
        assert_eq!(out_1, "visible ");
        let out_2 = filter.feed("]minimax>[]<]minimax>[3]<]minimax>[]<]minimax>tail");
        assert_eq!(out_2, "3tail");
        assert_eq!(filter.flush(), "");
    }

    /// P4: the stateful leak filter releases only clean text (signatures split
    /// across chunks included), and an all-leak generation becomes a
    /// `stage=provider` error the engine retries.
    #[tokio::test]
    async fn leak_filter_and_all_leak_verdict_match_the_oracle() {
        let mut filter = LeakFilter::default();
        assert_eq!(filter.feed("hello <|op"), "hello ");
        assert_eq!(filter.feed("en|>think<|sep|>"), "");
        assert_eq!(filter.feed("secret"), "");
        assert_eq!(filter.feed("<|close|>think"), "");
        // "<|close|>think" then real word: "think" is part of the signature,
        // the next word proves it.
        assert_eq!(filter.feed(" about"), "think about");
        assert_eq!(filter.flush(), "");

        let mut filter = LeakFilter::default();
        assert_eq!(filter.feed("<|open|>think<|sep|>"), "");
        assert_eq!(filter.feed("garbage<|close|>"), "");
        // Oracle behavior when the closing signature is split across chunks:
        // `post` cannot prove the word inside the same chunk, so the literal
        // "think" is released as text by the next chunk. Verified against
        // kern/client.py `_LeakFilter.feed`; the port matches it.
        assert_eq!(filter.feed("think<|sep|>"), "think");
        assert_eq!(filter.flush(), "");

        // Stream level: everything leaked -> provider error, no text, no Done
        // usefulness; a clean tail after a leak still counts as text.
        let mut decoder = SseDecoder::new(false);
        let events = decoder
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"<|open|>think<|sep|>x<|close|>think<|sep|>\"}}]}\n\n",
            )
            .unwrap();
        assert!(events.iter().all(|event| !matches!(event, ProviderEvent::Text(_))));
        assert!(decoder.take_activity());
        let events = decoder
            .feed(b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
            .unwrap();
        let errors: Vec<&String> = events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::Error(message) => Some(message),
                _ => None,
            })
            .collect();
        assert_eq!(errors.len(), 1, "{events:?}");
        assert!(
            errors[0].starts_with("stage=provider leaked-only generation"),
            "{}",
            errors[0]
        );
        assert!(
            decoder.complete,
            "an all-leak stream still reaches the [DONE] completion boundary"
        );
    }

    /// P5: `[DONE]` is the completion boundary — tools whose finish reason
    /// never arrived still execute, exactly like the Python oracle.
    #[tokio::test]
    async fn done_with_pending_tool_calls_finalizes_them() {
        let mut decoder = SseDecoder::new(false);
        decoder
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read\",\"arguments\":\"{}\"}}]}}]}\n\n",
            )
            .unwrap();
        let events = decoder.feed(b"data: [DONE]\n\n").unwrap();
        let tools: Vec<&ToolCall> = events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::ToolCall(call) => Some(call),
                _ => None,
            })
            .collect();
        let finishes: Vec<&FinishReason> = events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::Finish(reason) => Some(reason),
                _ => None,
            })
            .collect();
        assert_eq!(tools.len(), 1, "{events:?}");
        assert_eq!(tools[0].id, "call_1");
        assert_eq!(tools[0].name, "read");
        assert_eq!(finishes, vec![&FinishReason::ToolCalls]);
        assert!(decoder.complete);
    }

    /// P6 + D3: `data: keep-alive`, `data: ping`, empty deltas, and other
    /// non-JSON frames are non-terminal AND count as clock-resetting activity
    /// in every decoder (Python `_lines_with_stall`).
    #[tokio::test]
    async fn every_decoder_ignores_non_json_and_counts_keepalive_activity() {
        // OpenAI Chat
        let mut decoder = SseDecoder::new(false);
        let events = decoder
            .feed(b"data: keep-alive\n\ndata: {\"choices\":[{\"delta\":{}}]}\n\n")
            .unwrap();
        assert!(events.is_empty(), "{events:?}");
        assert!(decoder.take_activity());
        let events = decoder.feed(b"data: ping\n\n").unwrap();
        assert!(events.is_empty());
        assert!(decoder.take_activity());

        // Anthropic
        let mut decoder = AnthropicSseDecoder::default();
        let events = decoder
            .feed(b"data: {\"type\":\"ping\"}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"\"}}\n\n")
            .unwrap();
        assert!(events.is_empty(), "{events:?}");
        assert!(decoder.take_activity());
        let events = decoder
            .feed(
                b"data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\ndata: {\"type\":\"message_stop\"}\n\n",
            )
            .unwrap();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ProviderEvent::Finish(_)))
        );
        assert!(matches!(
            decoder.terminal,
            Some(AnthropicTerminal::Complete)
        ));

        // Gemini
        let mut decoder = GeminiSseDecoder::default();
        let events = decoder.feed(b"data: keep-alive\n\n").unwrap();
        assert!(events.is_empty());
        assert!(decoder.take_activity());
        let events = decoder
            .feed(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hey\"}]},\"finishReason\":\"STOP\"}]}\n\n")
            .unwrap();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ProviderEvent::Text(_)))
        );

        // Responses
        let mut decoder = ResponsesSseDecoder::default();
        let events = decoder.feed(b"data: nope\n\n").unwrap();
        assert!(events.is_empty());
        assert!(decoder.take_activity());
        let events = decoder
            .feed(b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n")
            .unwrap();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ProviderEvent::Finish(_)))
        );
    }

    /// P7: a 200 response whose content-type is text/html is a typed API
    /// error carrying the page gist — never fed to an SSE parser.
    #[tokio::test]
    async fn html_content_type_is_a_typed_api_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            loop {
                let mut chunk = [0_u8; 1024];
                let read = socket.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..read]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let page = b"<html><head><title>429 rate limited</title></head><body>calm down</body></html>";
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                page.len()
            );
            socket.write_all(header.as_bytes()).await.unwrap();
            socket.write_all(page).await.unwrap();
            let _ = socket.shutdown().await;
        });
        let client = fixture_client(format!("http://{address}"), ProviderProtocol::OpenAi);
        let error = client
            .stream_chat_with_protocol(
                ProviderProtocol::OpenAi,
                "fixture-model".into(),
                vec![ChatMessage {
                    role: "user".into(),
                    content: "hello".into(),
                    ..Default::default()
                }],
            )
            .await;
        let error = match error {
            Err(error) => error,
            Ok(_) => panic!("expected typed Http error, got a live stream"),
        };
        match error {
            ProviderError::Http { status, body, .. } => {
                assert_eq!(status, 200);
                assert!(body.contains("429 rate limited"), "{body}");
                assert!(body.contains("calm down"), "{body}");
            }
            other => panic!("expected typed Http error, got {other:?}"),
        }
        timeout(Duration::from_secs(2), server).await.unwrap().unwrap();
    }

    /// P8: a gateway repeating the full id/name per delta must not
    /// concatenate them (`call_1call_1`); last non-empty value wins.
    #[tokio::test]
    async fn repeated_tool_id_and_name_replace_instead_of_concatenate() {
        let mut decoder = SseDecoder::new(false);
        decoder
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\"}}]}}]}\n\n",
            )
            .unwrap();
        decoder
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read\",\"arguments\":\"}\"}}]}}]}\n\n",
            )
            .unwrap();
        let events = decoder
            .feed(b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n")
            .unwrap();
        let tools: Vec<&ToolCall> = events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::ToolCall(call) => Some(call),
                _ => None,
            })
            .collect();
        assert_eq!(tools.len(), 1, "{events:?}");
        assert_eq!(tools[0].id, "call_1");
        assert_eq!(tools[0].name, "read");
        assert_eq!(tools[0].arguments, serde_json::json!({}));
    }

    /// P9: the Gemini `functionResponse.name` is the DECLARED function name
    /// (carried on the tool-result message), not the internal call id, and
    /// assistant pre-tool text survives next to the functionCall parts.
    #[tokio::test]
    async fn gemini_uses_declared_tool_names_and_keeps_pretool_text() {
        let (base, server) =
            chat_body_fixture(ProviderProtocol::Gemini, ChatEntrypoint::ProtocolOptions).await;
        let client = fixture_client(base, ProviderProtocol::Gemini);
        let messages = vec![
            ChatMessage {
                role: "assistant".into(),
                content: "let me look at that file".into(),
                tool_calls: Some(vec![ChatToolCall {
                    id: "call_4_0".into(),
                    name: "read".into(),
                    arguments: serde_json::json!({"path": "a.txt"}),
                }]),
                ..Default::default()
            },
            ChatMessage {
                role: "tool".into(),
                content: "file contents".into(),
                tool_call_id: Some("call_4_0".into()),
                tool_name: Some("read".into()),
                ..Default::default()
            },
        ];
        let _stream = client
            .stream_chat_with_protocol_options(
                ProviderProtocol::Gemini,
                "fixture-model".into(),
                messages,
                &RequestOptions::default(),
            )
            .await
            .unwrap();
        let body = server.await.unwrap();
        let contents = body["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 2);
        let model_parts = contents[0]["parts"].as_array().unwrap();
        assert_eq!(model_parts.len(), 2, "{model_parts:#?}");
        assert_eq!(model_parts[0]["text"], "let me look at that file");
        assert_eq!(model_parts[1]["functionCall"]["name"], "read");
        let response = &contents[1]["parts"][0]["functionResponse"];
        assert_eq!(response["name"], "read", "{response:#}");
        assert_eq!(response["response"]["content"], "file contents");
    }
}
