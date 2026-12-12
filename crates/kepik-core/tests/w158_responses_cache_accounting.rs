//! Loopback wire observations and scripted accounting; never calls a model.

use futures_util::StreamExt;
use kepik_core::provider::{
    ChatMessage, FinishReason, ProviderClient, ProviderEvent, ProviderProtocol, ReasoningConfig,
    ReasoningEffort, RequestOptions,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;

const COLD_BODY: &str =
    include_str!("../../../bench/fixtures/w158-responses-cache/cold-request.json");
const TAPE: &str = include_str!("../../../bench/fixtures/w158-responses-cache/trajectory.json");
const ORIGINAL: &str = "Return exactly the label in the last message.";
const EDITED: &str = "Return only the label in the last message.";

#[derive(Clone, Copy, PartialEq, Eq)]
struct QuoteKey {
    route: &'static str,
    profile_generation: &'static str,
    model: &'static str,
    tier: &'static str,
}

const MODERN: QuoteKey = QuoteKey {
    route: "platform-responses",
    profile_generation: "fixture-1",
    model: "gpt-6.2-sol",
    tier: "standard",
};
const OLDER: QuoteKey = QuoteKey {
    model: "fixture-pre-5.6",
    ..MODERN
};

// Integer estimates in 1/20ths of an ordinary input-token price. Output
// and older-model read rates are illustrative; none of these are USD rates.
const INPUT: u128 = 20;
const OUTPUT: u128 = 80;

struct Quote {
    read: u128,
    write_by_ttl: Option<[u128; 2]>,
}

fn fixture_quote(key: QuoteKey) -> Option<Quote> {
    match key {
        MODERN => Some(Quote {
            read: 1,
            write_by_ttl: Some([25, 50]),
        }),
        OLDER => Some(Quote {
            read: 2,
            write_by_ttl: None,
        }),
        _ => None,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Writes {
    total: Option<u64>,
    ttl_30m: Option<u64>,
    ttl_12h: Option<u64>,
}

#[derive(Debug)]
struct Buckets {
    ordinary: Option<u64>,
    read: Option<u64>,
    writes: Option<Writes>, // None = not supported by this contract
    output: Option<u64>,
    reasoning: Option<u64>, // already included in output
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Cost {
    bucketed: u128,
    all_ordinary: u128,
}

impl Cost {
    fn new(bucketed: u128, all_ordinary: u128) -> Self {
        Self {
            bucketed,
            all_ordinary,
        }
    }

    fn add(&mut self, cost: Self) {
        self.bucketed += cost.bucketed;
        self.all_ordinary += cost.all_ordinary;
    }
}

fn count(raw: &Value, path: &'static str) -> Result<Option<u64>, &'static str> {
    match raw.pointer(path) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or(path),
    }
}

impl Quote {
    fn meter(&self, raw: &Value) -> Result<(Buckets, Option<Cost>), &'static str> {
        const WRITE: &str = "/input_tokens_details/cache_write_tokens";
        const TTLS: &str = "/input_tokens_details/cache_write_tokens_details";
        let input = count(raw, "/input_tokens")?;
        let read = count(raw, "/input_tokens_details/cached_tokens")?;
        let output = count(raw, "/output_tokens")?;
        let reasoning = count(raw, "/output_tokens_details/reasoning_tokens")?;
        if matches!((output, reasoning), (Some(o), Some(r)) if r > o) {
            return Err("reasoning exceeds output");
        }
        let (writes, total_write, write_cost) = if let Some([short, long]) = self.write_by_ttl {
            let writes = Writes {
                total: count(raw, WRITE)?,
                ttl_30m: count(
                    raw,
                    "/input_tokens_details/cache_write_tokens_details/ttl_30m_tokens",
                )?,
                ttl_12h: count(
                    raw,
                    "/input_tokens_details/cache_write_tokens_details/ttl_12h_tokens",
                )?,
            };
            let split = writes.ttl_30m.zip(writes.ttl_12h);
            let total = writes.total;
            if let Some(total) = total {
                let reported = u128::from(writes.ttl_30m.unwrap_or_default())
                    + u128::from(writes.ttl_12h.unwrap_or_default());
                if reported > u128::from(total)
                    || (split.is_some() && reported != u128::from(total))
                {
                    return Err("TTL writes do not partition cache_write_tokens");
                }
            }
            let cost = match (total, split) {
                (Some(0), _) => Some(0), // no writes; any omitted subtotals remain unknown
                (Some(_), Some((a, b))) => Some(u128::from(a) * short + u128::from(b) * long),
                _ => None,
            };
            (Some(writes), total, cost)
        } else {
            if raw.pointer(WRITE).is_some() || raw.pointer(TTLS).is_some() {
                return Err("older meter does not support write fields");
            }
            (None, Some(0), Some(0))
        };
        let ordinary = match (input, read, total_write) {
            (Some(i), Some(r), Some(w)) => Some(
                i.checked_sub(r)
                    .and_then(|rest| rest.checked_sub(w))
                    .ok_or("reads plus writes exceed input")?,
            ),
            _ => None,
        };
        let cost = match (input, ordinary, read, write_cost, output) {
            (Some(i), Some(u), Some(r), Some(w), Some(o)) => Some(Cost {
                bucketed: u128::from(u) * INPUT
                    + u128::from(r) * self.read
                    + w
                    + u128::from(o) * OUTPUT,
                all_ordinary: u128::from(i) * INPUT + u128::from(o) * OUTPUT,
            }),
            _ => None,
        };
        Ok((
            Buckets {
                ordinary,
                read,
                writes,
                output,
                reasoning,
            },
            cost,
        ))
    }
}

#[derive(Default)]
struct Ledger<'a> {
    attempts: usize,
    failures: usize,
    unpriced: usize,
    verified: BTreeSet<&'a str>,
    known: Cost,
    known_failures: Cost,
}

impl<'a> Ledger<'a> {
    fn record(&mut self, task: &'a str, passed: bool, cost: Option<Cost>) {
        self.attempts += 1;
        if passed {
            self.verified.insert(task);
        } else {
            self.failures += 1;
        }
        if let Some(cost) = cost {
            self.known.add(cost);
            if !passed {
                self.known_failures.add(cost);
            }
        } else {
            self.unpriced += 1;
        }
    }

    // Both price columns use the same attempts and exact per-task outcomes.
    fn matched_costs(&self) -> Option<(Cost, usize)> {
        (self.unpriced == 0 && !self.verified.is_empty())
            .then_some((self.known, self.verified.len()))
    }
}

#[derive(Debug, Deserialize)]
struct Step {
    name: String,
    at_s: u64,
    from: Option<String>,
    shared_items: Option<usize>,
    #[serde(default)]
    edited: bool,
    #[serde(default)]
    medium_effort: bool,
    task: String,
    label: String,
    reply: String,
    usage: Value,
}

fn message(role: &str, content: &str) -> ChatMessage {
    ChatMessage {
        role: role.into(),
        content: content.into(),
        ..Default::default()
    }
}

async fn exchange(
    listener: &TcpListener,
    client: &ProviderClient,
    step: &Step,
) -> (Vec<u8>, String, Value) {
    let stub = async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut line = String::new();
        socket.read_line(&mut line).await.unwrap();
        assert_eq!(line, "POST /v1/responses HTTP/1.1\r\n");
        let mut length = None;
        loop {
            line.clear();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            match name.to_ascii_lowercase().as_str() {
                "authorization" | "proxy-authorization" | "api-key" | "x-api-key" => {
                    panic!("unexpected auth header in the fixture")
                }
                "content-length" => length = Some(value.trim().parse::<usize>().unwrap()),
                _ => {}
            }
        }
        let length = length.unwrap();
        assert!(length <= 4096);
        let mut body = vec![0; length];
        socket.read_exact(&mut body).await.unwrap();
        let delta = json!({"type": "response.output_text.delta", "delta": step.reply});
        let done = json!({"type": "response.completed", "response": {"status": "completed", "usage": step.usage}});
        let frames = format!("data: {delta}\n\ndata: {done}\n\n");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{frames}",
            frames.len()
        );
        socket
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
        socket.get_mut().shutdown().await.unwrap();
        body
    };
    let call = async {
        let developer = if step.edited { EDITED } else { ORIGINAL };
        let effort = if step.medium_effort {
            ReasoningEffort::Medium
        } else {
            ReasoningEffort::High
        };
        let input = vec![
            message("developer", developer),
            message("user", "Label: OLD."),
            message("assistant", "OLD"),
            message("user", &format!("Label: {}.", step.label)),
        ];
        let mut stream = client
            .stream_chat_with_options(
                MODERN.model.into(),
                input,
                RequestOptions {
                    max_output_tokens: Some(128),
                    reasoning: Some(ReasoningConfig::Effort(effort)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let mut text = String::new();
        let mut usage = None;
        let mut done = false;
        while let Some(event) = stream.next().await {
            assert!(!done, "event after Done");
            match event.unwrap() {
                ProviderEvent::Text(delta) => text.push_str(&delta),
                ProviderEvent::Usage(sample) => assert!(usage.replace(sample.raw).is_none()),
                ProviderEvent::Finish(FinishReason::Stop) | ProviderEvent::FinishMetadata(_) => {}
                ProviderEvent::Done => done = true,
                other => panic!("unexpected fixture event: {other:?}"),
            }
        }
        assert!(done, "missing successful terminal");
        (text, usage.unwrap())
    };
    let (body, (text, usage)) =
        timeout(Duration::from_secs(10), async { tokio::join!(stub, call) })
            .await
            .unwrap();
    (body, text, usage)
}

#[derive(Debug)]
struct Prefix {
    body_lcp_bytes: usize,
    same_options: bool,
    shared_items: usize,
    shared_item_bytes: usize,
}

fn prefix(before: &[u8], after: &[u8]) -> Prefix {
    fn split(body: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut body: Value = serde_json::from_slice(body).unwrap();
        let input = body.as_object_mut().unwrap().shift_remove("input").unwrap();
        let items = input
            .as_array()
            .unwrap()
            .iter()
            .map(|item| serde_json::to_vec(item).unwrap())
            .collect();
        (serde_json::to_vec(&body).unwrap(), items)
    }
    let (before_options, before_items) = split(before);
    let (after_options, after_items) = split(after);
    let mut result = Prefix {
        body_lcp_bytes: before.iter().zip(after).take_while(|(a, b)| a == b).count(),
        same_options: before_options == after_options,
        shared_items: 0,
        shared_item_bytes: 0,
    };
    if result.same_options {
        for (a, _) in before_items
            .iter()
            .zip(&after_items)
            .take_while(|(a, b)| a == b)
        {
            result.shared_items += 1;
            result.shared_item_bytes += a.len();
        }
    }
    result
}

#[tokio::test]
async fn stateless_wire_prefixes_and_matched_replay_costs() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = ProviderClient::with_direct_protocol(
        format!("http://{}", listener.local_addr().unwrap()),
        "",
        ProviderProtocol::OpenAiResponses,
    )
    .unwrap()
    .with_responses_storage_disabled();
    let tape: Vec<Step> = serde_json::from_str(TAPE).unwrap();
    let quote = fixture_quote(MODERN).unwrap();
    let mut ledger = Ledger::default();
    let mut seen = BTreeMap::<&str, Vec<u8>>::new();
    for step in &tape {
        let (wire, reply, raw_usage) = exchange(&listener, &client, step).await;
        let mut expected: Value = serde_json::from_str(COLD_BODY).unwrap();
        if step.edited {
            expected["input"][0]["content"][0]["text"] = json!(EDITED);
        }
        expected["input"][3]["content"][0]["text"] = json!(format!("Label: {}.", step.label));
        if step.medium_effort {
            expected["reasoning"]["effort"] = json!("medium");
        }
        assert_eq!(
            String::from_utf8_lossy(&wire),
            expected.to_string(),
            "{}",
            step.name
        );
        if step.name == "cold" {
            assert_eq!(wire, COLD_BODY.trim_end().as_bytes());
        }
        let compared = step.from.as_deref().map(|from| prefix(&seen[from], &wire));
        assert_eq!(compared.as_ref().map(|p| p.shared_items), step.shared_items);
        if let Some(p) = &compared {
            assert_eq!(p.same_options, !step.medium_effort);
        }
        if step.name == "expiry" {
            assert_eq!(wire, seen["fork"]);
            let fork = tape.iter().find(|row| row.name == "fork").unwrap();
            assert!(step.at_s - fork.at_s > 30 * 60);
        }
        assert_eq!(raw_usage, step.usage);
        assert_eq!(reply, step.reply);
        let (b, bill) = quote.meter(&raw_usage).unwrap();
        let verified = reply == step.label;
        ledger.record(&step.task, verified, bill);
        println!(
            "{} t={}s from={:?} prefix={compared:?} verified={verified} scripted ordinary={:?} read={:?} writes={:?} output={:?} reasoning_subset={:?} cost={bill:?}",
            step.name, step.at_s, step.from, b.ordinary, b.read, b.writes, b.output, b.reasoning
        );
        if step.name == "effort" {
            // 'reasoning' comes after 'input'; the raw LCP alone would miss this change.
            assert!(compared.as_ref().unwrap().body_lcp_bytes > 300);
            let mut synthetic: Value = serde_json::from_slice(&wire).unwrap();
            synthetic["tools"] = json!([{
                "type": "function", "name": "fixture_lookup", "description": "Not dispatched.",
                "parameters": {"type": "object", "properties": {}},
            }]);
            let tested = prefix(&wire, &serde_json::to_vec(&synthetic).unwrap());
            assert!(!tested.same_options);
            assert_eq!(tested.shared_items, 0);
            assert_eq!(tested.body_lcp_bytes, wire.len() - 1);
            println!("tools (synthetic, no attempt or usage): {tested:?}");
        }
        assert!(seen.insert(&step.name, wire).is_none());
    }
    assert_eq!(
        (ledger.attempts, ledger.failures, ledger.unpriced),
        (7, 1, 0)
    );
    assert_eq!(
        ledger.verified,
        BTreeSet::from([
            "initial-label",
            "next-label",
            "edited-label",
            "different-effort",
            "branch-label",
            "later-label"
        ])
    );
    let total = Cost::new(192_000, 207_600);
    let failed = Cost::new(34_000, 28_000);
    assert_eq!(ledger.matched_costs(), Some((total, 6)));
    assert_eq!(ledger.known_failures, failed);
    println!("matched: 7 attempts, 1 failed, 6 verified tasks; total={total:?}, failed={failed:?} in 1/20-price units");
    println!(
        "ordinary input-token price equivalents per verified task: bucketed={} all_ordinary={}",
        total.bucketed as f64 / (INPUT * 6) as f64,
        total.all_ordinary as f64 / (INPUT * 6) as f64,
    );
}

#[test]
fn usage_splits_and_unpriced_attempts_are_fail_closed() {
    let modern = fixture_quote(MODERN).unwrap();
    let mixed = json!({
        "input_tokens": 4200, "output_tokens": 90, "total_tokens": 4290,
        "input_tokens_details": {"cached_tokens": 1024, "cache_write_tokens": 2300,
            "cache_write_tokens_details": {"ttl_30m_tokens": 1100, "ttl_12h_tokens": 1200}},
        "output_tokens_details": {"reasoning_tokens": 65},
    });
    let (b, cost) = modern.meter(&mixed).unwrap();
    assert_eq!(
        (b.ordinary, b.read, b.output, b.reasoning),
        (Some(876), Some(1024), Some(90), Some(65))
    );
    assert_eq!(
        b.writes,
        Some(Writes {
            total: Some(2300),
            ttl_30m: Some(1100),
            ttl_12h: Some(1200)
        })
    );
    assert_eq!(cost, Some(Cost::new(113_244, 91_200)));
    for pointer in [
        "/input_tokens_details/cached_tokens",
        "/input_tokens_details/cache_write_tokens",
        "/input_tokens_details/cache_write_tokens_details/ttl_12h_tokens",
        "/output_tokens",
    ] {
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        let mut missing = mixed.clone();
        missing
            .pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .shift_remove(key);
        assert_eq!(modern.meter(&missing).unwrap().1, None, "{pointer}");
        missing.pointer_mut(parent).unwrap()[key] = Value::Null;
        assert_eq!(modern.meter(&missing).unwrap().1, None, "{pointer}");
    }
    let mut invalid = mixed.clone();
    invalid["input_tokens_details"]["cache_write_tokens_details"]["ttl_12h_tokens"] = json!(1199);
    assert!(modern.meter(&invalid).is_err());
    invalid = mixed.clone();
    invalid["input_tokens_details"]["cached_tokens"] = json!(4000);
    assert!(modern.meter(&invalid).is_err());
    invalid["input_tokens_details"]["cached_tokens"] = json!("4000");
    assert!(modern.meter(&invalid).is_err());
    invalid = mixed.clone();
    invalid["output_tokens_details"]["reasoning_tokens"] = json!(91);
    assert!(modern.meter(&invalid).is_err());

    let zero = json!({"input_tokens": 1500, "input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 0}, "output_tokens": 0});
    let (b, zero_cost) = modern.meter(&zero).unwrap();
    assert_eq!(
        (b.ordinary, b.read, b.output, b.reasoning),
        (Some(1500), Some(0), Some(0), None)
    );
    assert_eq!(
        b.writes,
        Some(Writes {
            total: Some(0),
            ..Default::default()
        })
    );
    assert_eq!(zero_cost, Some(Cost::new(30_000, 30_000)));

    let older = fixture_quote(OLDER).unwrap();
    let old = json!({"input_tokens": 1600, "input_tokens_details": {"cached_tokens": 1024}, "output_tokens": 24});
    let (b, cost) = older.meter(&old).unwrap();
    assert_eq!(
        (b.ordinary, b.read, b.writes),
        (Some(576), Some(1024), None)
    );
    assert_eq!(cost, Some(Cost::new(15_488, 33_920)));
    assert!(older.meter(&zero).is_err());
    assert_eq!(modern.meter(&old).unwrap().1, None);
    assert!(fixture_quote(QuoteKey {
        route: "chatgpt-plan",
        ..MODERN
    })
    .is_none());
    assert!(fixture_quote(QuoteKey {
        tier: "unverified",
        ..MODERN
    })
    .is_none());

    let mut ledger = Ledger::default();
    ledger.record("first", false, modern.meter(&Value::Null).unwrap().1);
    ledger.record("first", true, zero_cost);
    assert_eq!(
        (
            ledger.attempts,
            ledger.failures,
            ledger.unpriced,
            ledger.verified.len()
        ),
        (2, 1, 1, 1)
    );
    assert_eq!(ledger.known, zero_cost.unwrap());
    assert!(
        ledger.matched_costs().is_none(),
        "an unpriced attempt blocks a complete comparison"
    );
    println!("meter checks: mixed TTL cost=113244, older cost=15488; missing != explicit zero; failed attempt with no usage leaves matched cost unknown (known subtotal=30000); plan price unknown");
}
