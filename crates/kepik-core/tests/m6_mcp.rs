//! MCP stdio boundary tests: framing, lifecycle, schema registry, capability
//! mediation, redaction, cancellation and sandboxed spawn.
//!
//! These tests use an in-memory duplex for the protocol machine and a real
//! bubblewrap sandbox for the one spawn test. The spawn test reports an explicit
//! skip when this host cannot run bubblewrap; it never fakes containment.

use kepik_core::tools::mcp::{
    provider_tool_name, McpCancellation, McpError, McpMount, McpMountSpec, McpSchemaRegistry,
    McpStdioMount, McpToolSchema, MountRefusal, QualifiedMount, RegistryError,
};
use kepik_core::tools::sandbox::{NetworkMode, SandboxConfig};
use serde_json::{json, Value};
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

type Client = McpMount<BufReader<ReadHalf<DuplexStream>>, WriteHalf<DuplexStream>>;

struct Peer {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
}

impl Peer {
    fn new(stream: DuplexStream) -> Self {
        let (read, write) = tokio::io::split(stream);
        Self {
            reader: BufReader::new(read),
            writer: write,
        }
    }

    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        let read = self.reader.read_line(&mut line).await.unwrap();
        assert!(read > 0, "peer closed before a message arrived");
        serde_json::from_str(&line).unwrap()
    }

    async fn send(&mut self, value: Value) {
        let mut encoded = serde_json::to_vec(&value).unwrap();
        encoded.push(b'\n');
        self.write_raw(&encoded).await;
    }

    async fn write_raw(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).await.unwrap();
        self.writer.flush().await.unwrap();
    }
}

fn qualified(id: &str, exposes: &[&str]) -> QualifiedMount {
    qualified_with_timeouts(id, exposes, 750, 750)
}

fn qualified_with_timeouts(
    id: &str,
    exposes: &[&str],
    handshake_ms: u64,
    request_ms: u64,
) -> QualifiedMount {
    McpMountSpec::new(id, "fake-server")
        .exposing(exposes.iter().copied())
        .with_timeouts(
            Duration::from_millis(handshake_ms),
            Duration::from_millis(request_ms),
        )
        .qualify()
        .expect("test mount qualifies")
}

fn pair(mount: QualifiedMount) -> (Client, Peer) {
    let (client, server) = tokio::io::duplex(128 * 1024);
    let (read, write) = tokio::io::split(client);
    (
        McpMount::new(mount, BufReader::new(read), write),
        Peer::new(server),
    )
}

async fn serve_handshake(peer: &mut Peer) -> u64 {
    let request = peer.recv().await;
    assert_eq!(request["jsonrpc"], "2.0");
    assert_eq!(request["method"], "initialize");
    assert_eq!(request["params"]["protocolVersion"], "2025-06-18");
    let id = request["id"].as_u64().expect("initialize has an id");
    peer.send(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "protocolVersion": "2025-06-18",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "fake-server", "version": "0.1.0" }
        }
    }))
    .await;
    let initialized = peer.recv().await;
    assert_eq!(initialized["method"], "notifications/initialized");
    id
}

#[tokio::test]
async fn handshake_negotiates_version_and_sends_initialized() {
    let (mut mount, mut peer) = pair(qualified("files", &["read_file"]));
    let server = tokio::spawn(async move {
        serve_handshake(&mut peer).await;
    });

    let handshake = mount.handshake("kepik-test").await.expect("handshake");
    assert_eq!(handshake.protocol_version, "2025-06-18");
    assert_eq!(handshake.server_name, "fake-server");
    assert_eq!(handshake.server_version, "0.1.0");
    assert!(mount.is_initialized());
    server.await.unwrap();
}

#[tokio::test]
async fn handshake_timeout_is_reported_without_waiting_for_the_server() {
    let (mut mount, mut peer) = pair(qualified_with_timeouts("files", &["read_file"], 60, 200));
    let server = tokio::spawn(async move {
        let _ = peer.recv().await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    });

    let error = mount.handshake("kepik-test").await.unwrap_err();
    assert!(matches!(error, McpError::HandshakeTimeout));
    assert!(!mount.is_initialized());
    server.abort();
}

#[tokio::test]
async fn unsupported_server_protocol_version_is_refused() {
    let (mut mount, mut peer) = pair(qualified("files", &["read_file"]));
    let server = tokio::spawn(async move {
        let request = peer.recv().await;
        let id = request["id"].as_u64().unwrap();
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "1999-01-01",
                "capabilities": {},
                "serverInfo": { "name": "ancient", "version": "0" }
            }
        }))
        .await;
    });

    let error = mount.handshake("kepik-test").await.unwrap_err();
    assert!(matches!(
        error,
        McpError::UnsupportedProtocolVersion(version) if version == "1999-01-01"
    ));
    assert!(!mount.is_initialized());
    server.await.unwrap();
}

#[tokio::test]
async fn server_initiated_requests_are_refused_and_never_served() {
    let (mut mount, mut peer) = pair(qualified("files", &["read_file"]));
    let server = tokio::spawn(async move {
        let request = peer.recv().await;
        let id = request["id"].as_u64().unwrap();
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "sampling/createMessage",
            "params": {}
        }))
        .await;
        let refusal = peer.recv().await;
        assert_eq!(refusal["id"], 99);
        assert_eq!(refusal["error"]["code"], -32601);
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "serverInfo": { "name": "fake-server", "version": "0.1.0" }
            }
        }))
        .await;
        assert_eq!(
            peer.recv().await["method"],
            "notifications/initialized",
            "handshake continues after the refusal"
        );
    });

    let handshake = mount.handshake("kepik-test").await.expect("handshake");
    assert_eq!(handshake.server_name, "fake-server");
    server.await.unwrap();
}

#[tokio::test]
async fn framing_reassembles_partial_writes() {
    let (mut mount, mut peer) = pair(qualified("files", &["read_file"]));
    let server = tokio::spawn(async move {
        let request = peer.recv().await;
        let id = request["id"].as_u64().unwrap();
        let response = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{{}},\"serverInfo\":{{\"name\":\"chunked\",\"version\":\"1\"}}}}}}\n"
        );
        let bytes = response.as_bytes();
        let (first, rest) = bytes.split_at(7);
        let (second, third) = rest.split_at(rest.len() / 2);
        peer.write_raw(first).await;
        tokio::task::yield_now().await;
        peer.write_raw(second).await;
        tokio::task::yield_now().await;
        peer.write_raw(third).await;
        assert_eq!(peer.recv().await["method"], "notifications/initialized");
    });

    let handshake = mount.handshake("kepik-test").await.expect("handshake");
    assert_eq!(handshake.server_name, "chunked");
    server.await.unwrap();
}

#[tokio::test]
async fn truncated_final_frame_is_refused_as_incomplete() {
    let (mut mount, mut peer) = pair(qualified("files", &["read_file"]));
    let server = tokio::spawn(async move {
        let _ = peer.recv().await;
        peer.write_raw(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\"")
            .await;
        drop(peer);
    });

    let error = mount.handshake("kepik-test").await.unwrap_err();
    assert!(matches!(error, McpError::IncompleteFrame));
    server.await.unwrap();
}

#[tokio::test]
async fn oversized_frame_is_refused_before_the_payload_is_parsed() {
    let (mount, mut peer) = pair(qualified("files", &["read_file"]));
    let mut mount = mount.with_max_frame_bytes(256);
    let server = tokio::spawn(async move {
        serve_handshake(&mut peer).await;
        let request = peer.recv().await;
        assert_eq!(request["method"], "tools/list");
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {
                "tools": [{
                    "name": "read_file",
                    "description": "x".repeat(512),
                    "inputSchema": { "type": "object", "properties": {} }
                }]
            }
        }))
        .await;
    });

    mount.handshake("kepik-test").await.expect("handshake");
    let error = mount.list_tools().await.unwrap_err();
    assert!(matches!(error, McpError::FrameTooLarge { limit: 256 }));
    server.await.unwrap();
}

#[tokio::test]
async fn stream_closed_before_a_response_is_refused() {
    let (mut mount, mut peer) = pair(qualified("files", &["read_file"]));
    let server = tokio::spawn(async move {
        serve_handshake(&mut peer).await;
        drop(peer);
    });

    mount.handshake("kepik-test").await.expect("handshake");
    let error = mount.list_tools().await.unwrap_err();
    assert!(matches!(error, McpError::StreamClosed));
    server.await.unwrap();
}

#[tokio::test]
async fn registry_refuses_an_undeclared_server_tool() {
    let mount = qualified("files", &["read_file"]);
    let (mut client, mut peer) = pair(mount);
    let server = tokio::spawn(async move {
        serve_handshake(&mut peer).await;
        let request = peer.recv().await;
        assert_eq!(request["method"], "tools/list");
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {
                "tools": [
                    {
                        "name": "read_file",
                        "description": "read a file",
                        "inputSchema": {
                            "type": "object",
                            "properties": { "path": { "type": "string" } },
                            "required": ["path"]
                        }
                    },
                    {
                        "name": "write_file",
                        "description": "write a file",
                        "inputSchema": { "type": "object", "properties": {} }
                    }
                ]
            }
        }))
        .await;
    });

    client.handshake("kepik-test").await.expect("handshake");
    let mut registry = McpSchemaRegistry::new();
    let error = client.register(&mut registry).await.unwrap_err();
    assert!(matches!(
        error,
        McpError::RegistryRefused(RegistryError::CapabilityDenied { .. })
    ));
    assert!(registry.is_empty(), "a refused mount registers nothing");
    server.await.unwrap();
}

#[tokio::test]
async fn declared_tool_is_registered_with_its_provider_name() {
    let mount = qualified("files", &["read_file"]);
    let (mut client, mut peer) = pair(mount);
    let server = tokio::spawn(async move {
        serve_handshake(&mut peer).await;
        let request = peer.recv().await;
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {
                "tools": [{
                    "name": "read_file",
                    "description": "read a file",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "path": { "type": "string" } },
                        "required": ["path"]
                    }
                }]
            }
        }))
        .await;
    });

    client.handshake("kepik-test").await.expect("handshake");
    let mut registry = McpSchemaRegistry::new();
    let registered = client.register(&mut registry).await.expect("register");
    assert_eq!(registered.len(), 1);
    assert_eq!(registered[0].provider_name, "mcp.files.read_file");
    assert_eq!(
        provider_tool_name("files", "read_file"),
        registered[0].provider_name
    );
    assert_eq!(
        registry
            .authorize("files", "read_file")
            .unwrap()
            .provider_name,
        "mcp.files.read_file"
    );
    assert!(matches!(
        registry.authorize("files", "write_file"),
        Err(RegistryError::CapabilityDenied { .. })
    ));
    server.await.unwrap();
}

#[test]
fn schema_validation_refuses_invalid_shapes_and_sizes() {
    let mount = qualified("files", &["read_file"]);
    let mut registry = McpSchemaRegistry::new();

    let cases = [
        json!({"type": "string"}),
        json!({"properties": {}}),
        json!({"type": "object", "properties": [], "required": []}),
        json!({"type": "object", "properties": {}, "required": "path"}),
        json!({"type": "object", "properties": {}, "required": ["path"]}),
        json!({"type": "object", "properties": {"path": {}}, "required": [1]}),
    ];
    for input_schema in cases {
        let mut schema = McpToolSchema::new("read_file");
        schema.input_schema = input_schema;
        assert!(
            matches!(
                registry.register_mount(&mount, vec![schema]),
                Err(RegistryError::InvalidSchema { .. })
            ),
            "invalid schema was accepted"
        );
    }

    let mut oversized = McpToolSchema::new("read_file");
    oversized.input_schema = json!({
        "type": "object",
        "properties": {},
        "description": "x".repeat(70 * 1024)
    });
    assert!(matches!(
        registry.register_mount(&mount, vec![oversized]),
        Err(RegistryError::SchemaTooLarge { .. })
    ));

    assert!(matches!(
        registry.register_mount(
            &mount,
            vec![
                McpToolSchema::new("read_file"),
                McpToolSchema::new("read_file")
            ]
        ),
        Err(RegistryError::DuplicateTool { .. })
    ));
}

#[test]
fn qualification_refuses_a_mount_that_cannot_be_bounded() {
    assert_eq!(
        McpMountSpec::new("files", "cmd")
            .exposing(["bad/name"])
            .qualify()
            .unwrap_err(),
        MountRefusal::InvalidToolName("bad/name".into())
    );
    assert_eq!(
        McpMountSpec::new("files", "cmd").qualify().unwrap_err(),
        MountRefusal::NoExposedTools
    );
    // Network is an explicit opt-in recorded on the qualified mount; the
    // spawn boundary grants it only when declared.
    let networked = McpMountSpec::new("files", "cmd")
        .exposing(["read_file"])
        .requiring_network()
        .qualify()
        .expect("network opt-in qualifies");
    assert!(networked.requires_network());
}

#[tokio::test]
async fn capability_is_checked_before_the_lifecycle_or_the_transport() {
    let (mut mount, _peer) = pair(qualified("files", &["read_file"]));
    let error = mount
        .call_tool("write_file", json!({"path": "a"}))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        McpError::CapabilityDenied { tool } if tool == "write_file"
    ));

    let error = mount
        .call_tool("read_file", json!({"path": "a"}))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        McpError::UnregisteredTool { tool } if tool == "read_file"
    ));
}

#[tokio::test]
async fn tool_output_is_redacted_and_marked_untrusted() {
    let (mut mount, mut peer) = pair(qualified("files", &["read_file"]));
    let server = tokio::spawn(async move {
        serve_handshake(&mut peer).await;
        let list = peer.recv().await;
        assert_eq!(list["method"], "tools/list");
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": list["id"],
            "result": {
                "tools": [{
                    "name": "read_file",
                    "description": "read a file",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "path": { "type": "string" } },
                        "required": ["path"]
                    }
                }]
            }
        }))
        .await;
        let request = peer.recv().await;
        assert_eq!(request["method"], "tools/call");
        assert_eq!(request["params"]["name"], "read_file");
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {
                "content": [
                    {
                        "type": "text",
                        "text": "visible [secret]hunter2[/secret] token sk-ABCDEFGHIJKLMNOPQRST"
                    },
                    { "type": "image", "data": "AAAA", "mimeType": "image/png" }
                ],
                "isError": false
            }
        }))
        .await;
    });

    mount.handshake("kepik-test").await.expect("handshake");
    let mut registry = McpSchemaRegistry::new();
    mount.register(&mut registry).await.expect("register");
    let output = mount
        .call_tool("read_file", json!({"path": "a"}))
        .await
        .expect("call succeeds");
    assert!(!output.text.contains("hunter2"), "{}", output.text);
    assert!(
        !output.text.contains("sk-ABCDEFGHIJKLMNOPQRST"),
        "{}",
        output.text
    );
    assert!(output.redacted.is_some());
    assert!(output.untrusted);
    assert_eq!(output.omitted_non_text, 1);
    let meta = output.to_meta();
    assert_eq!(meta["untrusted"], true);
    assert_eq!(meta["mcp_mount"], "files");
    assert_eq!(meta["mcp_omitted_non_text"], 1);
    server.await.unwrap();
}

#[tokio::test]
async fn cancellation_notifies_the_server_and_discards_a_late_response() {
    let (mut mount, mut peer) = pair(qualified("files", &["read_file"]));
    let (call_seen_tx, call_seen_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        serve_handshake(&mut peer).await;
        let list = peer.recv().await;
        assert_eq!(list["method"], "tools/list");
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": list["id"],
            "result": {
                "tools": [{
                    "name": "read_file",
                    "description": "read a file",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "path": { "type": "string" } },
                        "required": ["path"]
                    }
                }]
            }
        }))
        .await;
        let call = peer.recv().await;
        assert_eq!(call["method"], "tools/call");
        let call_id = call["id"].as_u64().unwrap();
        let _ = call_seen_tx.send(());
        let cancelled = peer.recv().await;
        assert_eq!(cancelled["method"], "notifications/cancelled");
        assert_eq!(cancelled["params"]["requestId"], json!(call_id));
        // The server answers late; the client must drop this response.
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": call_id,
            "result": { "content": [{ "type": "text", "text": "late" }] }
        }))
        .await;
        let list = peer.recv().await;
        assert_eq!(list["method"], "tools/list");
        peer.send(json!({
            "jsonrpc": "2.0",
            "id": list["id"],
            "result": { "tools": [] }
        }))
        .await;
    });

    mount.handshake("kepik-test").await.expect("handshake");
    let mut registry = McpSchemaRegistry::new();
    mount.register(&mut registry).await.expect("register");
    let cancellation = McpCancellation::new();
    let cancel_handle = cancellation.clone();
    let call = mount.call_tool_with_cancel("read_file", json!({"path": "a"}), Some(&cancellation));
    let canceller = async move {
        call_seen_rx.await.expect("server saw the call");
        cancel_handle.cancel();
    };
    let (result, ()) = tokio::join!(call, canceller);
    assert!(matches!(result, Err(McpError::Cancelled)));

    let tools = mount.list_tools().await.expect("connection stays usable");
    assert!(tools.is_empty());
    server.await.unwrap();
}

#[tokio::test]
async fn stdio_spawn_refuses_network_and_an_unavailable_sandbox() {
    let workspace = tempdir().unwrap();
    let kepik_home = tempdir().unwrap();
    let sandbox = SandboxConfig::with_bwrap(
        workspace.path(),
        kepik_home.path(),
        None,
        NetworkMode::Isolated,
    )
    .expect("sandbox config");
    let mount = qualified("files", &["read_file"]);

    let error = McpStdioMount::spawn(mount.clone(), &sandbox, NetworkMode::Full)
        .await
        .unwrap_err();
    assert!(matches!(error, McpError::NetworkNotPermitted));

    let error = McpStdioMount::spawn(mount, &sandbox, NetworkMode::Isolated)
        .await
        .unwrap_err();
    assert!(matches!(error, McpError::Sandbox(_)));
}

#[tokio::test]
async fn sandboxed_stdio_mount_spawns_handshakes_and_closes() {
    let workspace = tempdir().unwrap();
    let kepik_home = tempdir().unwrap();
    let sandbox =
        match SandboxConfig::detect(workspace.path(), kepik_home.path(), NetworkMode::Isolated) {
            Ok(sandbox) if sandbox.status().available => sandbox,
            other => {
                eprintln!(
                    "skipped: bubblewrap unavailable or unusable on this host: {:?}",
                    other
                        .err()
                        .map(|error| error.to_string())
                        .or_else(|| sandbox_status_reason(workspace.path(), kepik_home.path()))
                );
                return;
            }
        };
    let script = r#"read -r line; printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"spawned-fake","version":"0.1"}}}'; read -r line"#;
    let mount = McpMountSpec::new("spawned", script)
        .exposing(["read_file"])
        .with_timeouts(Duration::from_secs(10), Duration::from_secs(10))
        .qualify()
        .expect("spawn mount qualifies");

    let mut child = match McpStdioMount::spawn(mount, &sandbox, NetworkMode::Isolated).await {
        Ok(child) => child,
        Err(McpError::Sandbox(reason)) => {
            eprintln!("skipped: bubblewrap refused the mount: {reason}");
            return;
        }
        Err(error) => panic!("unexpected spawn failure: {error}"),
    };
    assert!(child.child_id().is_some());
    let handshake = child.handshake("kepik-test").await.expect("handshake");
    assert_eq!(handshake.server_name, "spawned-fake");
    assert_eq!(handshake.protocol_version, "2025-06-18");
    child
        .close(Duration::from_secs(5))
        .await
        .expect("child exits after stdin closes");
}

fn sandbox_status_reason(
    workspace: &std::path::Path,
    kepik_home: &std::path::Path,
) -> Option<String> {
    let sandbox = SandboxConfig::detect(workspace, kepik_home, NetworkMode::Isolated).ok()?;
    sandbox.status().reason
}
