//! Explicit-root engine evidence collector. Only loopback fixture endpoints
//! are accepted. Effects stay limited to the normal capability-rooted ToolHost.
use kepik_core::tools::{ApprovalDecision, PolicyContext, RuntimeToolHost};
use kepik_core::{Engine, Journal};
use serde_json::{json, Value};
use std::io::{self, Read};

#[tokio::main]
async fn main() {
    match run().await {
        Ok(value) => println!("{value}"),
        Err(error) => {
            eprintln!("engine fixture failed: {error}");
            std::process::exit(1);
        }
    }
}

async fn run() -> Result<Value, Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let request: Value = serde_json::from_str(&input)?;
    let field = |key: &str| {
        request[key]
            .as_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("missing {key}")))
    };
    let root = std::fs::canonicalize(field("root")?)?;
    let workspace = std::fs::canonicalize(field("workspace")?)?;
    if !workspace.starts_with(&root) {
        return Err("workspace must be inside declared root".into());
    }
    let endpoint = field("endpoint")?;
    let authority = endpoint
        .strip_prefix("http://127.0.0.1:")
        .ok_or("only explicit loopback fixture endpoint is allowed")?;
    if authority
        .parse::<u16>()
        .ok()
        .filter(|port| *port > 0)
        .is_none()
    {
        return Err("invalid fixture port".into());
    }
    let receipts = std::sync::Arc::new(std::sync::Mutex::new(Journal::new(&root, "rust-engine")?));
    let host =
        RuntimeToolHost::new(receipts, &workspace, "rust-engine")?.with_context(PolicyContext {
            // This probe exercises the Python fixture's approval-denial path.
            // Read-only structural rejection is covered by the core policy
            // tests; using readonly=true here would compare different gates.
            workspace_write: false,
            ..PolicyContext::default()
        });
    let approvals = host.approvals();
    let mut requests = approvals.subscribe();
    let deny_all = tokio::spawn(async move {
        while let Ok(request) = requests.recv().await {
            let _ = approvals.respond(&request.approval_id, ApprovalDecision::Deny);
        }
    });
    let mut engine = Engine::new_with_tool_host(
        &root,
        "rust-engine",
        &workspace,
        endpoint,
        "",
        "fixture-model",
        host,
    )?;
    let mut frames = Vec::new();
    let outcome = engine
        .chat_events(field("prompt")?, |event| {
            frames.push(format!("{event:?}"));
        })
        .await;
    deny_all.abort();
    let error = outcome.err().map(|error| error.to_string());
    let journal = Journal::open_existing(&root, "rust-engine")?;
    Ok(json!({"schema":"kepik.engine-probe/1","error":error,
        "journal":journal.read_all()?.iter().map(|event|event.to_value()).collect::<Vec<_>>(),"frames":frames}))
}
