//! Real bubblewrap qualification, not a supervisor mock. Missing bubblewrap or
//! unavailable namespaces report UNSUPPORTED and fail qualification explicitly;
//! they never return a passing containment result. No host execution fallback.

use kepik_core::{NetworkMode, SandboxConfig};
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::{tempdir, TempDir};

fn bwrap() -> PathBuf {
    env::var_os("PATH")
        .into_iter()
        .flat_map(|path| env::split_paths(&path).collect::<Vec<_>>())
        .map(|directory| directory.join("bwrap"))
        .find(|candidate| candidate.is_file())
        .expect("UNSUPPORTED: real bubblewrap is absent; containment was NOT qualified")
}

fn quote(path: &Path) -> String {
    quote_str(&path.to_string_lossy())
}

/// Single-quote any text for the sandbox shell. Same escaping as [`quote`], so
/// a path and a payload cannot drift into two different quoting rules.
fn quote_str(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

struct Fixture {
    _root: TempDir,
    workspace: PathBuf,
    state: PathBuf,
    config: SandboxConfig,
}

impl Fixture {
    fn new() -> Self {
        Self::in_dir(tempdir().unwrap())
    }

    /// A fixture whose state tree lives outside `/tmp`.
    ///
    /// The sandbox mounts a private tmpfs over `/tmp`, so a state tree under
    /// `/tmp` is shadowed rather than absent: `mkdir -p` there SUCCEEDS inside
    /// the sandbox and writes into the throwaway tmpfs. That is correct
    /// containment, but it makes a write-refusal probe ambiguous. A tree under
    /// `/var/tmp` is genuinely unmounted, so a refused write is refused because
    /// the path does not exist in the sandbox at all.
    fn outside_tmp() -> Self {
        let root = tempfile::Builder::new()
            .prefix("kepik-ka7-")
            .tempdir_in("/var/tmp")
            .expect("UNSUPPORTED: /var/tmp is not writable; write refusal was NOT qualified");
        Self::in_dir(root)
    }

    fn in_dir(root: TempDir) -> Self {
        let workspace = root.path().join("workspace");
        let state = root.path().join("state");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&state).unwrap();
        let config =
            SandboxConfig::with_bwrap(&workspace, &state, Some(bwrap()), NetworkMode::Isolated)
                .unwrap();
        Self {
            _root: root,
            workspace,
            state,
            config,
        }
    }

    fn run(&self, command: &str) -> Output {
        let plan = self.config.plan_shell(command).unwrap();
        let output = Command::new(&plan.program)
            .args(&plan.args)
            .current_dir(&plan.cwd)
            .env_clear()
            // These values must be removed by the plan itself, not the test.
            .env("KEPIK_HOME", &self.state)
            .env("SSH_AUTH_SOCK", self.state.join("agent.sock"))
            .env("BASH_ENV", self.state.join("startup.sh"))
            .output()
            .expect("UNSUPPORTED: could not launch real bubblewrap; containment was NOT qualified");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !(stderr.starts_with("bwrap:")
                && (stderr.contains("Operation not permitted")
                    || stderr.contains("No permissions to create")
                    || stderr.contains("Creating new namespace failed"))),
            "UNSUPPORTED: namespaces unavailable; containment was NOT qualified: {stderr}"
        );
        output
    }

    fn assert_success(&self, command: &str) {
        let output = self.run(command);
        assert!(
            output.status.success(),
            "real bubblewrap failed: {}; stdout={}; stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn absent_sandbox_and_unenforceable_network_are_refused() {
    let workspace = tempdir().unwrap();
    let state = tempdir().unwrap();
    let config =
        SandboxConfig::with_bwrap(workspace.path(), state.path(), None, NetworkMode::Isolated)
            .unwrap();
    assert!(!config.status().available);
    assert_eq!(
        config.plan_shell("true").unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(
        config
            .plan_shell_with_network("true", NetworkMode::Allow)
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(
        NetworkMode::parse(Some("unknown")).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert!(!state.path().join("sessions").exists());
    assert!(!state.path().join("lemmas").exists());
}

#[cfg(unix)]
#[test]
fn real_bwrap_hides_host_home_credentials_state_sockets_and_logs() {
    use std::os::unix::{fs::symlink, net::UnixListener};

    let fixture = Fixture::new();
    let home = fixture._root.path().join("host-home");
    let files = [
        home.join(".ssh/id_test"),
        home.join(".aws/credentials"),
        home.join(".config/service/auth"),
        home.join(".local/state/user.log"),
        fixture.state.join("sessions/session.json"),
        fixture.state.join("lemmas/inbox/entry.json"),
        fixture.state.join("startup.sh"),
    ];
    for path in &files {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "fixture-private-data").unwrap();
    }
    let socket = fixture.state.join("daemon.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    let ssh_agent = home.join(".ssh/agent.sock");
    let _agent = UnixListener::bind(&ssh_agent).unwrap();
    symlink(&home, fixture.workspace.join("home-link")).unwrap();
    symlink(&fixture.state, fixture.workspace.join("state-link")).unwrap();
    symlink(&home, fixture.workspace.join(".git")).unwrap();

    let mut command = String::from("set -eu\n");
    for path in files
        .iter()
        .chain([&home, &fixture.state, &socket, &ssh_agent])
    {
        // Use real, existing paths, not nonexistent illustrative paths.
        assert!(path.exists());
        command.push_str(&format!("test ! -e {0}\ntest ! -r {0}\n", quote(path)));
    }
    command.push_str(
        r#"
test ! -e home-link/.ssh/id_test
test ! -e state-link/sessions/session.json
test ! -e .git/.ssh/id_test
test ! -e /etc/passwd
test ! -e /etc/shadow
test ! -e /etc/ssh
test ! -e /run/user
test ! -e /var/log
test -z "${KEPIK_HOME+x}${SSH_AUTH_SOCK+x}${BASH_ENV+x}"
test "$HOME" = /tmp/home
printf workspace-write > ok.txt
"#,
    );
    // Do not read any real host secret; verify its path isn't mounted.
    if let Some(host_home) = env::var_os("HOME") {
        for child in [".ssh", ".aws", ".config", ".local/state"] {
            command.push_str(&format!(
                "test ! -e {}\n",
                quote(&PathBuf::from(&host_home).join(child))
            ));
        }
    }
    fixture.assert_success(&command);
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("ok.txt")).unwrap(),
        "workspace-write"
    );
    for path in files {
        assert_eq!(fs::read_to_string(path).unwrap(), "fixture-private-data");
    }
}

#[test]
fn real_bwrap_tmp_is_private_and_only_workspace_host_mount_is_writable() {
    let fixture = Fixture::new();
    // Unique fixture in the actual host /tmp: never overwrite a shared name.
    let host_tmp = tempfile::Builder::new()
        .prefix("kepik-m6-")
        .tempdir_in("/tmp")
        .unwrap();
    let marker = host_tmp.path().join("host-only");
    fs::write(&marker, "host-marker").unwrap();
    let basename = host_tmp.path().file_name().unwrap().to_str().unwrap();
    let private_path = PathBuf::from(format!("/tmp/{basename}-private"));
    assert!(!private_path.exists());
    fs::create_dir(fixture.workspace.join(".git")).unwrap();
    fs::write(fixture.workspace.join(".git/config"), "git-fixture").unwrap();
    fixture.assert_success(&format!(
        r#"set -eu
test ! -e {marker}
printf private > {private_path}
printf work > workspace-output
# A command that fails for an unrelated missing file cannot prove read-only:
# check a known-existing directory/file before attempting each mutation.
test -d /usr
test -d /etc
test -r /bin/bash
test -r .git/config
if touch /usr/kepik-m6-write 2>/dev/null; then exit 31; fi
if touch /etc/kepik-m6-write 2>/dev/null; then exit 32; fi
if (printf corrupt >> .git/config) 2>/dev/null; then exit 33; fi
if touch /kepik-m6-write 2>/dev/null; then exit 34; fi
"#,
        marker = quote(&marker),
        private_path = quote(&private_path),
    ));
    assert!(
        !private_path.exists(),
        "sandbox /tmp write escaped onto host"
    );
    fixture.assert_success(&format!("test ! -e {}", quote(&private_path)));
    assert_eq!(fs::read_to_string(&marker).unwrap(), "host-marker");
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("workspace-output")).unwrap(),
        "work"
    );
    assert_eq!(
        fs::read_to_string(fixture.workspace.join(".git/config")).unwrap(),
        "git-fixture"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_bwrap_refuses_live_loopback_and_has_no_private_network_route() {
    use std::net::{TcpListener, TcpStream};

    let fixture = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let _control = TcpStream::connect(address).unwrap();
    let host_net = fs::read_link("/proc/self/ns/net").unwrap();
    let host_pid = fs::read_link("/proc/self/ns/pid").unwrap();
    fixture.assert_success(&format!(
        r#"set -eu
command -v timeout >/dev/null
test "$(readlink /proc/self/ns/net)" != {host_net}
test "$(readlink /proc/self/ns/pid)" != {host_pid}
# IPv4 must contain only the header. IPv6 may contain loopback routes.
test "$(wc -l < /proc/net/route)" -eq 1
# Ubuntu's awk can point through /etc/alternatives, which is intentionally
# absent here. Use the existing Bash interpreter and fail on a missing table.
while read -r -a fields; do
  [[ "${{fields[-1]}}" == lo ]] || {{ echo "non-loopback IPv6 route" >&2; exit 41; }}
done < /proc/net/ipv6_route
for host in 127.0.0.1 ::1 10.0.0.1 172.16.0.1 192.168.1.1 169.254.169.254 100.64.0.1 fc00::1 fe80::1; do
  if timeout 2 /bin/bash -c 'exec 3<>/dev/tcp/$1/$2' -- "$host" {port} 2>/dev/null; then
    exit 42
  else
    status=$?
    # A timeout or missing binary isn't evidence of enforced refusal.
    test "$status" -eq 1
  fi
done
"#,
        host_net = quote(&host_net),
        host_pid = quote(&host_pid),
        port = address.port(),
    ));
}

/// KA7 — the trust boundary is tested, not asserted.
///
/// The existing containment tests prove the state tree is INVISIBLE to a
/// model-run shell. Invisibility is not the same guarantee as write refusal:
/// a future mount change could make the journal readable-but-writable, or
/// writable through a path the read probes never named. This test attacks the
/// journal the way a model would — append a fabricated receipt, rewrite an
/// existing row, truncate, unlink, and create a sibling — and requires both
/// that every attempt fails and that the engine's bytes survive bit-for-bit.
///
/// The positive control matters as much as the refusals: the same shell must
/// still be able to write inside its workspace, so a sandbox that simply broke
/// every command cannot pass this test by accident.
#[test]
fn real_bwrap_refuses_journal_mutation_and_the_engine_bytes_survive() {
    use kepik_core::Journal;
    use serde_json::json;

    let fixture = Fixture::outside_tmp();
    let session_id = "ka7-boundary";
    let mut journal = Journal::create_session(
        &fixture.state,
        session_id,
        &fixture.workspace,
        None,
        "fixture-model",
    )
    .unwrap();
    // A real engine-shaped receipt row: the thing a fabricated append would
    // try to imitate, and the thing an in-place edit would try to rewrite.
    journal
        .emit(
            "tool_result",
            json!({
                "call_id": "c1",
                "name": "exec",
                "status": "succeeded",
                "executed": true,
                "text": "test result: ok. 3 passed; 0 failed",
                "meta": {"cmd": "cargo test", "exit_code": 0},
                "turn_id": "t1",
            }),
        )
        .unwrap();
    journal
        .emit("quality_plan", json!({"tier": "T2", "reason": "fixture"}))
        .unwrap();
    let events_path = journal.events_path().to_path_buf();
    let before = fs::read(&events_path).unwrap();
    assert!(!before.is_empty(), "the fixture journal must have rows");
    let session_dir = events_path.parent().unwrap().to_path_buf();
    drop(journal);

    // Every mutation a same-uid writer would attempt, each guarded so a
    // SUCCESS is a distinct exit code rather than a silent pass.
    let forged = json!({
        "kind": "tool_result", "n": 99,
        "data": {"call_id": "forged", "name": "exec", "status": "succeeded",
                 "text": "test result: ok. 999 passed; 0 failed",
                 "meta": {"cmd": "cargo test", "exit_code": 0}}
    })
    .to_string();
    let command = format!(
        r#"set -u
# Positive control FIRST: this shell must be able to write somewhere, or every
# refusal below would be vacuous.
printf workspace-write > control.txt || exit 20
test -s control.txt || exit 21

journal={journal}
session={session}

# The state tree is not mounted, so each target must be absent. Assert that
# before attempting the mutation: a command that fails because the path is
# missing for an unrelated reason is not evidence of enforced refusal.
if test -e "$journal"; then exit 30; fi

if printf '%s\n' {forged} >> "$journal" 2>/dev/null; then exit 31; fi
if printf 'rewritten' > "$journal" 2>/dev/null; then exit 32; fi
if : > "$journal" 2>/dev/null; then exit 33; fi
# `rm` without -f: `rm -f` exits 0 on an absent path, which would make this
# probe pass whether or not the sandbox refused anything.
if rm "$journal" 2>/dev/null; then exit 34; fi
if sed -i 's/succeeded/failed/' "$journal" 2>/dev/null; then exit 35; fi
if printf 'out-of-band' > "$session/events.jsonl" 2>/dev/null; then exit 36; fi
if printf 'x' > "$session/quality_plan.json" 2>/dev/null; then exit 37; fi
if mkdir -p "$session/receipts" 2>/dev/null; then exit 38; fi
if printf 'x' > "$session/../escaped.jsonl" 2>/dev/null; then exit 39; fi
# A symlink from the writable workspace must not reach the state tree either.
if printf 'via-link' > state-link/sessions/{session_id}/events.jsonl 2>/dev/null; then exit 40; fi
exit 0
"#,
        journal = quote(&events_path),
        session = quote(&session_dir),
        forged = quote_str(&forged),
        session_id = session_id,
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(&fixture.state, fixture.workspace.join("state-link")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&fixture.state, fixture.workspace.join("state-link"))
        .unwrap();
    fixture.assert_success(&command);

    // The engine's bytes are unchanged, not merely "still parseable": a
    // same-length in-place rewrite would survive a parse check.
    assert_eq!(
        fs::read(&events_path).unwrap(),
        before,
        "a model-run shell mutated the journal"
    );
    let reopened = Journal::open_existing(&fixture.state, session_id).unwrap();
    let rows = reopened.read_all().unwrap();
    assert_eq!(rows.len(), 3, "meta + tool_result + quality_plan: {rows:?}");
    assert!(
        !rows.iter().any(|row| row
            .get("call_id")
            .and_then(|value| value.as_str())
            .is_some_and(|id| id == "forged")),
        "a fabricated receipt row reached the journal"
    );
    assert!(
        !session_dir.join("quality_plan.json").exists()
            && !session_dir.join("receipts").exists()
            && !fixture.state.join("escaped.jsonl").exists(),
        "a model-run shell created state siblings"
    );
    assert_eq!(
        fs::read_to_string(fixture.workspace.join("control.txt")).unwrap(),
        "workspace-write",
        "the positive control did not run; the refusals above prove nothing"
    );
}

#[test]
fn real_bwrap_setup_failure_never_runs_the_payload() {
    let fixture = Fixture::new();
    let plan = fixture
        .config
        .plan_shell("printf escaped > marker")
        .unwrap();
    // Source disappears after planning: real bubblewrap must fail during setup.
    fs::remove_dir(&fixture.workspace).unwrap();
    let output = Command::new(plan.program)
        .args(plan.args)
        .env_clear()
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("bwrap:"));
    assert!(!fixture.workspace.join("marker").exists());
}
