mod diagnostics;

use kepik_daemon::{Daemon, DaemonConfig};
use std::future::Future;
use std::io;
use std::task::Poll;

#[tokio::main]
async fn main() -> io::Result<()> {
    let config = DaemonConfig::from_environment()?;
    // `tokio::signal::ctrl_c()` only installs the OS handler on its first
    // poll, so the handler must be armed before any startup diagnostic can be
    // used as a signal-readiness barrier by an operator or a test harness.
    // The same future is kept alive and awaited later: an interrupt observed
    // during initialization is not lost, and one that arrives during the
    // serve phase still reaches the graceful drain path.
    let shutdown = tokio::signal::ctrl_c();
    tokio::pin!(shutdown);
    let interrupted = std::future::poll_fn(|cx| match shutdown.as_mut().poll(cx) {
        Poll::Pending => Poll::Ready(Ok(false)),
        Poll::Ready(result) => Poll::Ready(result.map(|()| true)),
    })
    .await
    .map_err(|error| {
        diagnostics::stderr(format_args!(
            "kepik-daemon failed to install shutdown signal handler: {error}"
        ));
        error
    })?;
    diagnostics::stderr(format_args!(
        "kepik-daemon starting on {} effects_posture={} approval_timeout_s={}",
        config.bind,
        config.effects_posture(),
        config.approval_timeout_secs(),
    ));
    diagnostics::stderr(format_args!(
        "kepik-daemon shutdown signal handler: installed"
    ));
    // Fail-closed control-plane posture: the resolved sandbox/network mode and
    // the MCP quarantine state are logged at startup so an operator can see
    // what the daemon actually resolved, not what the environment suggests.
    diagnostics::stderr(format_args!(
        "kepik-daemon sandbox posture: network={:?} bubblewrap_available={} mcp_disabled={}",
        config.sandbox_exec_net(),
        config.sandbox_status().available,
        config.mcp_disabled(),
    ));
    if config.read_only_slice {
        diagnostics::stderr(format_args!("kepik-daemon read-only slice: enabled"));
    }
    let daemon = Daemon::new(config)?;
    daemon.warm_model_catalog_in_background();
    daemon
        .serve_until(
            async {
                // A completed ctrl_c future must not be polled again. When the
                // first poll already observed the interrupt, the shutdown
                // future resolves immediately and the daemon still drains.
                if interrupted {
                    return;
                }
                if let Err(error) = shutdown.await {
                    diagnostics::stderr(format_args!(
                        "kepik-daemon shutdown signal handler failed: {error}"
                    ));
                }
            },
            std::time::Duration::from_secs(30),
        )
        .await
}
