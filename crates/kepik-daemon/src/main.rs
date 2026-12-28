#[cfg(windows)]
mod desktop_admin;
mod diagnostics;

use kepik_daemon::{Daemon, DaemonConfig};
use std::future::Future;
use std::io;
use std::task::Poll;

fn main() -> io::Result<()> {
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--desktop-admin")) {
        // Never fall back to the public daemon entry point on a pairing error.
        return desktop_admin::run();
    }
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .max_blocking_threads(16)
        .enable_all()
        .build()?;
    let result = runtime.block_on(async_main());
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    result
}

async fn async_main() -> io::Result<()> {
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
        "kepik-daemon starting on {} effects_posture={} approval_timeout_s={} mobile_providers={}",
        config.bind,
        config.effects_posture(),
        config.approval_timeout_secs(),
        Daemon::mobile_providers_from_env(),
    ));
    diagnostics::stderr(format_args!(
        "kepik-daemon shutdown signal handler: installed"
    ));
    // Fail-closed control-plane posture: the resolved sandbox/network mode and
    // the MCP quarantine state are logged at startup so an operator can see
    // what the daemon actually resolved, not what the environment suggests.
    diagnostics::stderr(format_args!(
        "kepik-daemon sandbox posture: network={:?} kind={} available={} mcp_disabled={}",
        config.sandbox_exec_net(),
        config.sandbox_status().kind,
        config.sandbox_status().available,
        config.mcp_disabled(),
    ));
    if config.read_only_slice {
        diagnostics::stderr(format_args!("kepik-daemon read-only slice: enabled"));
    }
    let desktop =
        std::env::var_os("KEPIK_DESKTOP_PIPE").as_deref() == Some(std::ffi::OsStr::new("1"));
    if desktop {
        config.validate_desktop_launch()?;
    }
    let daemon = Daemon::new(config)?;
    daemon.warm_model_catalog_in_background();
    let shutdown = async {
        if interrupted {
            return;
        }
        if let Err(error) = shutdown.await {
            diagnostics::stderr(format_args!(
                "kepik-daemon shutdown signal handler failed: {error}"
            ));
        }
    };
    let drain = std::time::Duration::from_secs(30);
    if !desktop {
        return daemon.serve_until(shutdown, drain).await;
    }

    // Only the owning desktop receives the bound port. It never has to
    // release a probe socket and guess which process won a later bind.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let parent_closed = watch_desktop()?;
    {
        use io::Write;
        let mut out = io::stdout().lock();
        writeln!(out, "{}", listener.local_addr()?.port())?;
        out.flush()?;
    }
    daemon
        .serve_listener_until(
            listener,
            async {
                tokio::select! {
                    _ = shutdown => (),
                    _ = parent_closed => (),
                }
            },
            drain,
        )
        .await
}

// The desktop keeps the write end open for its lifetime. A dedicated
// thread avoids making runtime shutdown wait on an uncancellable stdin read.
fn watch_desktop() -> io::Result<tokio::sync::oneshot::Receiver<()>> {
    let (closed, parent_closed) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("desktop-lifetime".into())
        .spawn(move || {
            use io::Read;
            // EOF, an invalid byte or a pipe error all end the lease.
            let _ = io::stdin().read_exact(&mut [0]);
            let _ = closed.send(());
        })?;
    Ok(parent_closed)
}
