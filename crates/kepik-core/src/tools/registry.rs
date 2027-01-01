use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const GATE_INCOMPLETE: &str = "M6 tool security gate is not complete";
const READ_HANDLES: &str =
    " Retained kepik-scratch://... handles are accepted. Use kepik-output://... only when exec is advertised.";

// Windows passes the script in one NAME=value environment entry. Count the
// ASCII name, '=' and trailing NUL against the 32,767 UTF-16 unit limit.
pub(super) const WINDOWS_EXEC_SOURCE: &str = "KEPIK_EXEC_SOURCE";
const WINDOWS_EXEC_UNITS: usize = 32_767 - WINDOWS_EXEC_SOURCE.len() - 2;
const EXEC_BYTES: usize = 256 * 1024;

/// JSON Schema maxLength counts Unicode scalars. The transport limit uses
/// different units, so check the actual encoding before approval and launch.
pub(super) fn validate_exec_length(command: &str, windows: bool) -> Result<(), String> {
    if windows && command.encode_utf16().nth(WINDOWS_EXEC_UNITS).is_some() {
        return Err(format!(
            "Windows command too long. Maximum {WINDOWS_EXEC_UNITS} UTF-16 code units. Write a project script first."
        ));
    }
    if command.len() > EXEC_BYTES {
        return Err(format!(
            "Command too long. Maximum {EXEC_BYTES} UTF-8 bytes."
        ));
    }
    Ok(())
}

/// The exact refusal text for a `spawn` call when the subagent executor is not
/// wired into this build (B4(b1)). One source, cited by the host and tests.
pub const SUBAGENT_EXECUTOR_DISABLED: &str = "subagent executor is not enabled in this build";

/// A read-only parent (scope `None`) may never spawn a writing child. This is
/// the cheap b1 refusal; the full mode cap is enforced by the child runner in
/// B4(b2).
pub const SUBAGENT_READ_ONLY_PARENT_RW_REFUSAL: &str =
    "subagent mode=rw is refused: a read-only parent cannot spawn a writing child";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolEffect {
    ReadOnly,
    WorkspaceMutation,
    Process,
    Network,
    Interaction,
    /// A child agent turn. Effectful by definition: a spawn may read and (in
    /// `rw` mode) write through the child, so it is never treated as an
    /// observation.
    SubAgent,
}

impl ToolEffect {
    pub fn is_effectful(self) -> bool {
        self != Self::ReadOnly
    }
}

/// The explicit, closed set of effect families a session may enable.
///
/// A scope is selected by the trusted daemon boundary, never derived from
/// untrusted model output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EffectsScope {
    /// Read-only file and directory inspection.
    #[default]
    None,
    /// Read-only inspection plus rooted writes and edits.
    WriteEdit,
    /// Project effects: rooted filesystem effects plus bounded isolated exec.
    WriteEditExec,
}

/// Explicit capability gates resolved once by the trusted product boundary.
///
/// Default = every gate OFF, so the default descriptor catalog is byte-for-byte
/// the pre-B4 catalog. `kepik-core` never reads the environment for these: the
/// daemon resolves them and hands the decision in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolGates {
    /// Advertise the model-facing `spawn` tool. The executor is a later slice;
    /// with the gate ON a spawn call is refused with a named durable receipt.
    pub subagents: bool,
}

impl EffectsScope {
    /// Probe native Windows process isolation before advertising commands.
    pub fn project() -> Self {
        Self::project_for(super::sandbox::NetworkMode::Isolated)
    }

    /// Probe the effective process execution surface for `access` and `network`.
    /// Probe direct Windows PowerShell only for a machine command grant with
    /// full network access. Isolated machine commands still require MXC.
    pub fn for_workspace(
        access: super::machine::WorkspaceAccess,
        network: super::sandbox::NetworkMode,
    ) -> Self {
        Self::for_workspace_with_probes(
            access,
            network,
            |mode| {
                #[cfg(windows)]
                {
                    super::sandbox::SandboxStatus::windows_for_mode(mode).available
                }
                #[cfg(not(windows))]
                {
                    let _ = mode;
                    true
                }
            },
            || {
                #[cfg(windows)]
                {
                    super::windows_exec::trusted_status().available
                }
                #[cfg(not(windows))]
                {
                    true
                }
            },
        )
    }

    fn for_workspace_with_probes(
        access: super::machine::WorkspaceAccess,
        network: super::sandbox::NetworkMode,
        mxc_probe: impl Fn(super::sandbox::NetworkMode) -> bool,
        trusted_probe: impl Fn() -> bool,
    ) -> Self {
        #[cfg(windows)]
        if access.uses_windows_host_shell(network) {
            return if trusted_probe() {
                Self::WriteEditExec
            } else {
                Self::WriteEdit
            };
        }
        let _ = (access, &trusted_probe);
        Self::project_for_with_probe(network, mxc_probe)
    }

    /// [`Self::project`] qualified for the mode actually configured: the
    /// Full policy needs its own MXC probe to advertise exec.
    pub fn project_for(network: super::sandbox::NetworkMode) -> Self {
        Self::project_for_with_probe(network, |mode| {
            #[cfg(windows)]
            {
                super::sandbox::SandboxStatus::windows_for_mode(mode).available
            }
            #[cfg(not(windows))]
            {
                let _ = mode;
                true
            }
        })
    }

    /// Probe-injected form of [`Self::project_for`]: the probe is asked
    /// about the configured mode specifically, so divergent isolated/full
    /// probe results decide deterministically in tests. [`Self::project_for`]
    /// is this function with the real Windows probe.
    pub fn project_for_with_probe(
        _network: super::sandbox::NetworkMode,
        probe: impl Fn(super::sandbox::NetworkMode) -> bool,
    ) -> Self {
        #[cfg(windows)]
        if probe(_network) {
            Self::WriteEditExec
        } else {
            Self::WriteEdit
        }
        #[cfg(not(windows))]
        {
            let _ = &probe;
            if cfg!(target_os = "linux") {
                Self::WriteEditExec
            } else {
                Self::WriteEdit
            }
        }
    }

    /// Whether this scope admits the given canonical descriptor. Availability
    /// is checked separately by the caller; this answers only the scope
    /// question, so it is meaningful even for an unavailable descriptor.
    ///
    /// `spawn` is admitted in BOTH scopes: the parent's scope caps the CHILD's
    /// mode through the spawn contract, not through advertisement. The
    /// descriptor is only present when the subagents gate is ON, so this adds
    /// no capability to a gated-off registry.
    pub fn admits(self, descriptor: &ToolDescriptor) -> bool {
        let spawn = matches!(descriptor.name.as_str(), "spawn" | "wait_agent")
            && descriptor.effect == ToolEffect::SubAgent;
        if spawn {
            return true;
        }
        // `ask` is a read-only clarification gate, not an effect: every
        // posture admits it. It is engine-owned and only advertised when a
        // question broker is attached, so this adds no capability to a
        // gated-off registry.
        if descriptor.name == "ask" && descriptor.effect == ToolEffect::ReadOnly {
            return true;
        }
        match self {
            EffectsScope::None => {
                (descriptor.name == "read"
                    || matches!(descriptor.name.as_str(), "glob" | "grep" | "list_dir"))
                    && descriptor.effect == ToolEffect::ReadOnly
            }
            EffectsScope::WriteEdit | EffectsScope::WriteEditExec => {
                ((matches!(descriptor.name.as_str(), "read" | "write" | "edit")
                    && matches!(
                        descriptor.effect,
                        ToolEffect::ReadOnly | ToolEffect::WorkspaceMutation
                    ))
                    || (matches!(descriptor.name.as_str(), "glob" | "grep" | "list_dir")
                        && descriptor.effect == ToolEffect::ReadOnly))
                    || (self == EffectsScope::WriteEditExec
                        && descriptor.name == "exec"
                        && descriptor.effect == ToolEffect::Process)
            }
        }
    }

    /// Name-only form of [`Self::admits`] for hosts that gate dispatch before
    /// a descriptor exists. `spawn` is deliberately not admitted here: it is
    /// gated by the subagent gate and served by the engine, never by the
    /// workspace tool host. `ask` is admitted in every scope for the same
    /// reason: it is a read-only interaction the broker owns.
    pub fn admits_name(self, name: &str) -> bool {
        if name == "ask" {
            return true;
        }
        match self {
            EffectsScope::None => matches!(name, "read" | "glob" | "grep" | "list_dir"),
            EffectsScope::WriteEdit => matches!(
                name,
                "read" | "write" | "edit" | "glob" | "grep" | "list_dir"
            ),
            EffectsScope::WriteEditExec => matches!(
                name,
                "read" | "write" | "edit" | "glob" | "grep" | "list_dir" | "exec"
            ),
        }
    }

    /// Stable lowercase label for capability reports and diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            EffectsScope::None => "none",
            EffectsScope::WriteEdit => "write_edit",
            EffectsScope::WriteEditExec => "write_edit_exec",
        }
    }
}

impl From<bool> for EffectsScope {
    /// Legacy compatibility shim for the pre-scope `builtin_descriptors(bool)`
    /// call sites owned by already-merged lanes. BOTH boolean values map to
    /// [`EffectsScope::None`]; a boolean can never select or widen to
    /// [`EffectsScope::WriteEdit`]. Real scope selection goes through the
    /// `EffectsScope` variant directly at the trusted daemon boundary.
    fn from(_legacy_effectful_flag: bool) -> Self {
        EffectsScope::None
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub effect: ToolEffect,
    pub available: bool,
    pub approval_required: bool,
    pub reason: Option<String>,
}

impl ToolDescriptor {
    /// Provider advertisement and validation deliberately use the same value.
    /// Availability must still be checked by the host; this is not permission.
    pub fn provider_schema(&self) -> crate::provider::ToolSchema {
        crate::provider::ToolSchema {
            name: self.name.clone(),
            description: self.description.clone(),
            input_schema: self.input_schema.clone(),
        }
    }

    /// Validate only the canonical builtin schema subset below, not arbitrary
    /// JSON Schema. This is structural validation, not path/network authority.
    /// The host must call it on provider arguments before canonicalization.
    pub fn validate_arguments(&self, arguments: &Value) -> Result<(), String> {
        validate_schema(&self.input_schema, arguments)
    }

    pub fn validate_result(&self, result: &super::model::ToolResult) -> Result<(), String> {
        if result.name != self.name {
            return Err("result tool does not match descriptor".into());
        }
        validate_schema(
            &self.output_schema,
            &serde_json::to_value(result).map_err(|_| "result is not serializable")?,
        )
    }
}

/// Canonical replacement for the engine's local read schema. Engine adoption
/// is a separate integration step; this function does not enable any tool.
pub fn read_tool_schema() -> crate::provider::ToolSchema {
    builtin_descriptor("read")
        .expect("read is a builtin descriptor")
        .provider_schema()
}

pub fn validate_builtin_arguments(name: &str, arguments: &Value) -> Result<(), String> {
    builtin_descriptor(name)
        .ok_or_else(|| "tool is not registered".to_owned())?
        .validate_arguments(arguments)
}

/// Return the one canonical descriptor source for provider advertisement,
/// capability reporting, and boundary validation.
///
/// The default catalog assumes project file access and isolated networking.
/// Hosts with explicit grants use [`builtin_descriptors_for_access`].
pub fn builtin_descriptors(scope: impl Into<EffectsScope>) -> Vec<ToolDescriptor> {
    builtin_descriptors_with(
        scope,
        ToolGates::default(),
        crate::tools::sandbox::NetworkMode::Isolated,
    )
}

/// Gated form of [`builtin_descriptors`]. The only difference is that the
/// model-facing `spawn` descriptor is appended when `gates.subagents` is ON;
/// with the gate OFF the returned catalog is exactly `builtin_descriptors`.
/// `network` is the operator-configured exec network ceiling resolved at
/// daemon startup; it only changes the exec descriptor's network clause.
pub fn builtin_descriptors_with(
    scope: impl Into<EffectsScope>,
    gates: ToolGates,
    network: crate::tools::sandbox::NetworkMode,
) -> Vec<ToolDescriptor> {
    builtin_descriptors_for_access(scope, gates, network, super::WorkspaceAccess::Project)
}

/// Use the same capability descriptions in the daemon report and model request.
pub fn builtin_descriptors_for_access(
    scope: impl Into<EffectsScope>,
    gates: ToolGates,
    network: super::NetworkMode,
    access: super::WorkspaceAccess,
) -> Vec<ToolDescriptor> {
    let scope = scope.into();
    let write_edit = matches!(scope, EffectsScope::WriteEdit | EffectsScope::WriteEditExec);
    let exec = scope == EffectsScope::WriteEditExec;
    let mut descriptors = vec![
        descriptor(
            "read",
            "Read numbered lines. Reuse visible lines unless stale. Use offset and limit for missing ranges.",
            object_schema(
                &["path"],
                json!({
                    "path": bounded_string(1, 4096, &format!("Workspace-relative file path.{READ_HANDLES}")),
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 8388608,
                        "description": "First line to return (1-based, default 1)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 20000,
                        "description": "Maximum number of lines."
                    }
                }),
            ),
            tool_result_schema(),
            ToolEffect::ReadOnly,
            true,
            false,
            None,
        ),
        descriptor(
            "glob",
            "Find files by glob (*, **, ?).",
            object_schema(
                &["pattern"],
                json!({
                    "pattern": bounded_string(1, 1024, "Rooted-relative glob pattern; ** spans directories. Matched against the path relative to the search directory; a pattern without / also matches the basename at any depth. Absolute and .. patterns are refused; at most 64 components."),
                    "path": bounded_string(1, 4096, "Rooted-relative search directory; the workspace root when omitted."),
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum number of matches reported."
                    }
                }),
            ),
            tool_result_schema(),
            ToolEffect::ReadOnly,
            true,
            false,
            None,
        ),
        descriptor(
            "grep",
            "Search files or a kepik-scratch:// handle by regular expression. For omitted text, search the episode source. Indexes search their verified parts. Use read with the matching part handle and offset.",
            object_schema(
                &["pattern"],
                json!({
                    "pattern": bounded_string(1, 1024, "Regular expression matched against each line."),
                    "path": bounded_string(1, 4096, "Rooted-relative directory or file, or a retained kepik-scratch:// handle. Defaults to the workspace root."),
                    "glob": bounded_string(1, 1024, "Optional include filter using glob syntax; matched against the path relative to the search directory, and a filter without / also matches the basename at any depth. Absolute and .. filters are refused; at most 64 components."),
                    "case_insensitive": {"type": "boolean"},
                    "max_matches": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum matching lines in files or excerpts in retained text. Distant hits on one long retained line can return separate read offsets."
                    }
                }),
            ),
            tool_result_schema(),
            ToolEffect::ReadOnly,
            true,
            false,
            None,
        ),
        descriptor(
            "list_dir",
            "List one directory level inside the workspace without modifying anything.",
            object_schema(
                &[],
                json!({
                    "path": bounded_string(1, 4096, "Rooted-relative directory; the workspace root when omitted.")
                }),
            ),
            tool_result_schema(),
            ToolEffect::ReadOnly,
            true,
            false,
            None,
        ),
        descriptor(
            "edit",
            "Replace one exact, unique text span in a workspace file. Include surrounding text if old_str is ambiguous.",
            object_schema(
                &["path", "old_str", "new_str"],
                json!({
                    "path": bounded_string(1, 4096, "Workspace-relative file path."),
                    "old_str": bounded_string(1, 8 * 1024 * 1024, "Exact non-empty text to match once, including whitespace."),
                    "new_str": bounded_string(0, 8 * 1024 * 1024, "Replacement content.")
                }),
            ),
            tool_result_schema(),
            ToolEffect::WorkspaceMutation,
            write_edit,
            true,
            (!write_edit).then(|| GATE_INCOMPLETE.to_owned()),
        ),
        descriptor(
            "write",
            "Create a file with path and content. To replace a nonempty file, supply its exact current text in expected or use edit for a small change. Reserve cited_paths for exec.",
            object_schema(
                &["path", "content"],
                json!({
                    "path": bounded_string(1, 4096, "Workspace-relative file path."),
                    "content": bounded_string(0, 8 * 1024 * 1024, "Complete replacement content."),
                    "expected": bounded_string(0, 8 * 1024 * 1024, "Entire current text including the final newline. Omitting it requires an absent or empty file.")
                }),
            ),
            tool_result_schema(),
            ToolEffect::WorkspaceMutation,
            write_edit,
            true,
            (!write_edit).then(|| GATE_INCOMPLETE.to_owned()),
        ),
        exec_descriptor(exec, network, access),
        descriptor(
            "proc",
            "Inspect or stop a session-owned supervised process handle.",
            object_schema(
                &["handle", "op"],
                json!({
                    "handle": bounded_string(1, 256, "Session-owned process handle."),
                    "op": {"type": "string", "enum": ["status", "logs", "kill"]},
                    "max_chars": {"type": "integer", "minimum": 1, "maximum": 100000}
                }),
            ),
            tool_result_schema(),
            ToolEffect::Process,
            false,
            false,
            Some("process handle control is not enabled in the daemon runtime".into()),
        ),
        descriptor(
            "fetch",
            "Fetch public web content as untrusted observation data.",
            object_schema(
                &["url"],
                json!({
                    "url": bounded_string(1, 8192, "Absolute HTTP or HTTPS URL.")
                }),
            ),
            tool_result_schema(),
            ToolEffect::Network,
            false,
            false,
            Some("web tool is not implemented in this runtime".into()),
        ),
    ];
    if gates.subagents {
        descriptors.push(descriptor(
            "spawn",
            "Start a subagent in the background and get its id at once. Any number can run together while you keep working. Collect reports with wait_agent. Work alone when the user requests it, and on simple tasks unless asked for help. Give each child a distinct question, exact source paths and a deliverable, and give writing children separate files. Adjacent mode=ro calls can exchange messages. Verify decisive evidence and resolve disagreements without repeating the entire investigation. A read-only parent may request mode=ro only. For a short answer, specify its length in deliverable. Limit work with steps_cap.",
            object_schema(
                &["objective"],
                json!({
                    "objective": bounded_string(1, 8192, "The child's task. Specify any specialty, perspective and sources here or in constraints."),
                    "task": bounded_string(1, 8192, "Legacy v1 alias for objective; objective wins when both are present."),
                    "deliverable": bounded_string(0, 4096, "What the child must return; defaults to the final report answering the task."),
                    "method": {
                        "type": "string",
                        "enum": ["trace", "challenge", "verify", "synthesize"],
                        "description": "Optional working method. Trace a causal path, challenge a hypothesis, verify against original evidence or synthesize findings. Permissions stay unchanged."
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["ro", "rw"],
                        "description": "Use ro for research. Use rw only for authorized file changes. Defaults to ro, including under full access."
                    },
                    "constraints": {
                        "type": "array",
                        "items": bounded_string(1, 4096, "One constraint line."),
                        "maxItems": 64
                    },
                    "steps_cap": {
                        "type": "integer", "minimum": 1, "maximum": 1000,
                        "description": "Model iterations, default 80. Values below 5 become 5 and values above 300 become 300. One iteration may use several tools."
                    },
                    "timeout_ms": {"type": "integer", "minimum": 1, "maximum": 300000}
                }),
            ),
            tool_result_schema(),
            ToolEffect::SubAgent,
            true,
            false,
            None,
        ));
        descriptors.push(descriptor(
            "wait_agent",
            "Wait for subagent reports: id for one, ids for several, neither for every report not yet collected. Only this tool waits, so call it when you need the answers. With timeout_ms, or when the user writes, it returns early with the pending ids and those children keep running.",
            object_schema(&[],json!({
                "id":{"type":"string","minLength":1},
                "ids":{"type":"array","minItems":1,"items":{"type":"string","minLength":1}},
                "timeout_ms":{"type":"integer","minimum":1,"maximum":300000}
            })),
            tool_result_schema(),
            ToolEffect::SubAgent,
            true,
            false,
            None,
        ));
    }
    if access != super::WorkspaceAccess::Project {
        let absolute_scope = if cfg!(windows) {
            super::machine::WINDOWS_ABSOLUTE_FILE_SCOPE
        } else {
            "Use a local absolute path outside it."
        };
        for tool in &mut descriptors {
            match tool.name.as_str() {
                "read" | "write" | "edit" | "list_dir" | "glob" | "grep" => {
                    let location = match tool.name.as_str() {
                        "list_dir" => {
                            tool.description = "List one local directory level. Omitted path lists the starting project only.".into();
                            "Directory."
                        }
                        "glob" | "grep" => {
                            tool.description
                                .push_str(" Omitting path searches the starting project only.");
                            if tool.name == "grep" {
                                "Directory or file."
                            } else {
                                "Directory."
                            }
                        }
                        _ => "File.",
                    };
                    let handle_note = match tool.name.as_str() {
                        "read" => READ_HANDLES,
                        "grep" => " A single retained kepik-scratch:// handle is also accepted without glob.",
                        _ => "",
                    };
                    tool.input_schema["properties"]["path"]["description"] = json!(format!(
                        "{location} Relative paths start in the project. {absolute_scope} Protected state, links and parent traversal are refused.{handle_note}"
                    ));
                }
                "spawn" => {
                    tool.description.push_str(" Children inherit local file access without a shell. Give them the exact absolute directory when the work is outside the project.");
                }
                _ => {}
            }
        }
    }
    descriptors
}

/// Describe only the environment of the command itself. An independent grant
/// to the file tools changes neither the shell's view nor its output probes.
fn exec_descriptor(
    available: bool,
    network: super::NetworkMode,
    access: super::WorkspaceAccess,
) -> ToolDescriptor {
    let machine = access == super::WorkspaceAccess::MachineCommands;
    let direct = access.uses_windows_host_shell(network);
    let (max_chars, limit) = if machine || cfg!(windows) {
        (WINDOWS_EXEC_UNITS, "UTF-16 code units")
    } else {
        (EXEC_BYTES, "UTF-8 bytes")
    };
    let ps_tip = "For 5.1 compatibility, chain with ';' instead of '&&'. Use full cmdlet names and avoid naming functions after aliases. Use straight quotes in code and -Encoding UTF8 for UTF-8 files without a BOM. Keep script policies intact unless asked to change them. \
                  Run optional probes and checks that may require administrator rights separately. A Kepik approval does not elevate Windows privileges. \
                  An unhandled native failure can stop the script. After a script block, check $LASTEXITCODE for native failures. An immediate $LASTEXITCODE check allows continuation but does not clear the code. Keep native diagnostics separate; 2>&1 can corrupt text. \
                  For finite native output, Select-Object -First 10 -Wait lets the program finish. Without -Wait, -First can leave a stale exit code. \
                  Robocopy codes 1-7 are below its failure threshold of 8. Check the destination before retrying.";
    let (shell, profile) = if direct {
        (
            "PowerShell (direct host, pwsh preferred, Windows PowerShell 5.1 fallback)",
            format!(
                "Commands use this Windows account's rights, normal HOME, USERPROFILE, tools and services. They can reach private files. {ps_tip}"
            ),
        )
    } else if machine || cfg!(windows) {
        (
            "Windows PowerShell 5.1 in MXC",
            format!(
                "HOME, USERPROFILE and AppData are sandbox paths. TEMP and TMP expire after each call. Host services, credentials and tools may be unavailable. Check the target directly before inferring absence. {ps_tip}"
            ),
        )
    } else {
        (
            "Bash (-e -o pipefail)",
            "HOME is project-specific. TMPDIR and /tmp expire after each call. Host profiles and services may be unavailable.".to_owned(),
        )
    };
    let connectivity = match network {
        super::NetworkMode::Full => "network enabled by operator configuration",
        super::NetworkMode::Isolated if !machine => "offline project only",
        super::NetworkMode::Isolated => "offline",
        super::NetworkMode::Allow | super::NetworkMode::Invalid => "unsupported network policy",
    };
    let (files, output) = if machine {
        (
            "Use absolute paths for other permitted local folders. File tools and cited_paths exclude protected Kepik state.",
            "Project-relative path or absolute path in a writable local folder.",
        )
    } else {
        (
            "Keep commands in the project.",
            "Project-relative file path.",
        )
    };
    let description = format!(
        "{shell}, {connectivity}. Each call starts a fresh shell in the project. Project files and HOME persist. Use project-relative paths to reuse files. {profile} \
         {files} Keep project .git read-only. Use list_dir, scoped glob, grep or read before slow commands. If the user excludes shell commands, never use exec, even for file inspection."
    );
    descriptor(
        "exec",
        &description,
        object_schema(
            &["cmd"],
            json!({
                "cmd": bounded_string(1, max_chars, &format!("Maximum {max_chars} {limit}. For longer input, write a project script first. Use separate batches for shell commands. After an ordinary failure, read-only tools can continue until the next potential change, including any exec. Diagnose each error from its own output. Reuse earlier results and verify partial effects before retrying.")),
                "timeout_ms": {
                    "type": "integer", "minimum": 1, "maximum": super::process::MAX_TIMEOUT_MS,
                    "description": format!("Milliseconds, including shell startup. Omit for {} ms. Example: 30000 means 30 seconds. A timeout may leave partial changes.", super::process::DEFAULT_TIMEOUT_MS)
                },
                "cited_paths": {
                    "description": "Only files expected to change, including redirected logs. Exclude inputs, directories and mount points. Omit for read-only checks. An invalid path prevents launch. File changes and exit status are reported separately.",
                    "type": "array",
                    "items": bounded_string(1, 4096, output),
                    "maxItems": 32
                }
            }),
        ),
        tool_result_schema(),
        ToolEffect::Process,
        available,
        true,
        (!available).then(|| "bounded exec is available only in project effects".into()),
    )
}

/// Engine-owned session state. Only enabled sessions append this tool to their catalog.
pub fn plan_descriptor() -> ToolDescriptor {
    use super::plan::{
        MAX_NOTE_TEXT_CHARS, MAX_STEP_ID_CHARS, MAX_STEP_TEXT_CHARS, MAX_WORKING_NOTES,
    };

    let note_max_chars = MAX_NOTE_TEXT_CHARS.max(600);
    let note_kind = json!({
        "type": "string",
        "maxLength": 32,
        "description": "decision, finding, hypothesis, ruled_out, constraint, or pitfall"
    });
    let step = object_schema(
        &["text", "status"],
        json!({
            "id": bounded_string(1, MAX_STEP_ID_CHARS, "Stable step ID. Defaults to s1, s2, etc."),
            "text": bounded_string(1, MAX_STEP_TEXT_CHARS, "One concrete task."),
            "status": {"type": "string", "enum": ["pending", "active", "in_progress", "done", "blocked"]},
            "done_when": bounded_string(1, MAX_STEP_TEXT_CHARS, "Observable completion criterion.")
        }),
    );
    let note = object_schema(
        &["text"],
        json!({
            "text": bounded_string(1, note_max_chars, "A concise note visible to the user."),
            "kind": note_kind.clone()
        }),
    );
    let add_note = object_schema(
        &["text"],
        json!({
            "id": {"type": "integer", "minimum": 1, "description": "Optional note ID to update in place; omit to append a new note."},
            "kind": note_kind,
            "text": bounded_string(1, note_max_chars, "A concise note visible to the user.")
        }),
    );
    descriptor(
        "update_plan",
        "Track work in the user's language with a visible checklist and durable notes. Skip for casual chat, direct answers and requests to write a plan or list in the reply. Supply steps, notes, add_notes or retire_notes. Steps and notes each replace their list (omit to keep, [] to clear). add_notes appends or updates by ID. retire_notes removes obsolete note IDs. Never include secrets or private reasoning.",
        object_schema(&[], json!({
            "steps": {"type": "array", "items": step},
            "notes": {"type": "array", "maxItems": MAX_WORKING_NOTES, "items": note},
            "add_notes": {"type": "array", "maxItems": MAX_WORKING_NOTES, "items": add_note, "description": "Append new notes or upsert existing notes by id without erasing existing notes."},
            "retire_notes": {"type": "array", "maxItems": MAX_WORKING_NOTES, "items": {"type": "integer", "minimum": 1}, "description": "Integer IDs of obsolete notes to remove."}
        })),
        tool_result_schema(),
        ToolEffect::ReadOnly,
        true,
        false,
        None,
    )
}

/// Engine-owned clarification gate (research 05, design §3.3).
///
/// Advertised only when the installed tool host can actually ask (a
/// [`super::question::QuestionBroker`] is attached), and pushed AFTER the
/// effects-scope filter exactly like [`plan_descriptor`]: asking is not an
/// effect, so no effects posture can remove it. The broker, not this schema,
/// enforces the question budget and the unattended rule.
pub fn ask_descriptor() -> ToolDescriptor {
    let option = object_schema(
        &["label", "consequence"],
        json!({
            "label": bounded_string(1, 160, "Button label the user picks."),
            "consequence": bounded_string(1, 480, "What changes if this option is chosen.")
        }),
    );
    descriptor(
        "ask",
        "Ask one question only the user can answer, then continue. Use only if the answer changes a requirement, public API, schema, user-visible behaviour or dependency policy and the default is costly to reverse. Check the conversation and relevant sources first. Supply a safe default and its consequence. With no client attached or after 90 seconds, Kepik takes that default and records an assumption. At most 3 questions per turn, one at a time. Never invent an API, path, schema or acceptance criterion. If no safe default exists, stop and report the missing decision.",
        object_schema(
            &[
                "question",
                "why_blocking",
                "default",
                "consequence_of_default",
                "evidence_of_investigation",
            ],
            json!({
                "question": bounded_string(1, 2000, "The one decision only the user can make."),
                "why_blocking": bounded_string(1, 1000, "What changes with the answer and why the default is costly to reverse."),
                "options": {
                    "type": "array",
                    "maxItems": 6,
                    "items": option,
                    "description": "Optional choices, each with its consequence. Omit for a free-text answer."
                },
                "default": bounded_string(1, 1000, "The safe default taken when nobody answers. Smallest scope, no new dependency, no invented identifier."),
                "consequence_of_default": bounded_string(1, 1000, "What the user gives up by letting the default stand."),
                "evidence_of_investigation": bounded_string(1, 2000, "What you checked and which decision remains open.")
            }),
        ),
        tool_result_schema(),
        ToolEffect::ReadOnly,
        true,
        false,
        None,
    )
}

pub fn builtin_descriptor(name: &str) -> Option<ToolDescriptor> {
    builtin_descriptors(EffectsScope::None)
        .into_iter()
        .find(|descriptor| descriptor.name == name)
}

fn object_schema(required: &[&str], properties: Value) -> Value {
    json!({
        "type": "object",
        "required": required,
        "properties": properties,
        "additionalProperties": false
    })
}

fn bounded_string(min_length: usize, max_length: usize, description: &str) -> Value {
    json!({
        "type": "string",
        "minLength": min_length,
        "maxLength": max_length,
        "description": description
    })
}

/// One result contract for every builtin tool: the same closed status and
/// error vocabulary that the receipt/result protocol already enforces.
pub(crate) fn tool_result_schema() -> Value {
    json!({
        "type": "object",
        "required": ["protocol", "call_id", "tool", "status", "executed", "text", "meta"],
        "properties": {
            "protocol": {"const": "kepik.tool-result.v1"},
            "call_id": {"type": "string", "minLength": 1},
            "tool": {"type": "string", "minLength": 1},
            "status": {
                "type": "string",
                "enum": [
                    "succeeded", "benign_no_match", "failed", "denied", "rejected",
                    "uncertain", "running", "cached", "slate", "dry_run",
                    "inconclusive", "not_started", "aborted", "not_executed"
                ]
            },
            "executed": {"type": "boolean"},
            "text": {"type": "string"},
            "receipt_id": {"type": "string", "minLength": 1},
            "error_kind": {
                "type": "string",
                "enum": [
                    "arguments", "input", "permission", "approval", "constraint", "timeout",
                    "network", "environment", "protocol", "cancelled", "uncertain", "unknown"
                ]
            },
            "meta": {}
        },
        "additionalProperties": false
    })
}

fn validate_schema(schema: &Value, value: &Value) -> Result<(), String> {
    if let Some(constant) = schema.get("const") {
        if value != constant {
            return Err(format!("value must equal {constant}"));
        }
    }
    if let Some(variants) = schema.get("enum").and_then(Value::as_array) {
        if !variants.contains(value) {
            return Err(format!("value {value} is not an allowed enum variant"));
        }
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("object") => {
            let object = value
                .as_object()
                .ok_or_else(|| "expected a JSON object".to_owned())?;
            let properties = schema
                .get("properties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for required in schema
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let required = required.as_str().unwrap_or_default();
                if !object.contains_key(required) {
                    return Err(format!("missing required argument '{required}'"));
                }
            }
            if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                for key in object.keys() {
                    if !properties.contains_key(key) {
                        return Err(format!("unknown argument '{key}'"));
                    }
                }
            }
            for (key, child) in object {
                if let Some(property_schema) = properties.get(key) {
                    validate_schema(property_schema, child)?;
                }
            }
            Ok(())
        }
        Some("array") => {
            let array = value
                .as_array()
                .ok_or_else(|| "expected a JSON array".to_owned())?;
            if let Some(maximum) = schema.get("maxItems").and_then(Value::as_u64) {
                if array.len() as u64 > maximum {
                    return Err(format!("array exceeds maxItems {maximum}"));
                }
            }
            if let Some(items) = schema.get("items") {
                for item in array {
                    validate_schema(items, item)?;
                }
            }
            Ok(())
        }
        Some("string") => {
            let text = value
                .as_str()
                .ok_or_else(|| "expected a string".to_owned())?;
            let length = text.chars().count() as u64;
            if let Some(minimum) = schema.get("minLength").and_then(Value::as_u64) {
                if length < minimum {
                    return Err(format!("string shorter than minLength {minimum}"));
                }
            }
            if let Some(maximum) = schema.get("maxLength").and_then(Value::as_u64) {
                if length > maximum {
                    return Err(format!("string exceeds maxLength {maximum}"));
                }
            }
            Ok(())
        }
        Some("integer") => {
            let number = value
                .as_u64()
                .ok_or_else(|| "expected a non-negative integer".to_owned())?;
            if let Some(minimum) = schema.get("minimum").and_then(Value::as_u64) {
                if number < minimum {
                    return Err(format!("integer below minimum {minimum}"));
                }
            }
            if let Some(maximum) = schema.get("maximum").and_then(Value::as_u64) {
                if number > maximum {
                    return Err(format!("integer exceeds maximum {maximum}"));
                }
            }
            Ok(())
        }
        Some("boolean") => value
            .is_boolean()
            .then_some(())
            .ok_or_else(|| "expected a boolean".to_owned()),
        Some(other) => Err(format!("unsupported canonical schema type '{other}'")),
        None => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
fn descriptor(
    name: &str,
    description: &str,
    input_schema: Value,
    output_schema: Value,
    effect: ToolEffect,
    available: bool,
    approval_required: bool,
    reason: Option<String>,
) -> ToolDescriptor {
    ToolDescriptor {
        name: name.into(),
        description: description.into(),
        input_schema,
        output_schema,
        effect,
        available,
        approval_required,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_descriptor_is_opt_in_and_closes_nested_objects() {
        let plan = plan_descriptor();
        assert!(plan.available && !plan.approval_required);
        assert_eq!(plan.name, "update_plan");
        plan.validate_arguments(&json!({
            "steps": vec![json!({"text": "Test", "status":"pending"}); 64]
        }))
        .unwrap();
        assert_eq!(plan.effect, ToolEffect::ReadOnly);
        assert!(builtin_descriptors(EffectsScope::WriteEditExec)
            .iter()
            .all(|tool| tool.name != plan.name));
        plan.validate_arguments(&json!({
            "steps": [{"text": "Test", "status": "in_progress"}],
            "notes": [{"text": "Tests run offline."}],
            "add_notes": [
                {"kind": "ruled_out", "text": "x".repeat(600)},
                {"id": 2, "kind": "decision", "text": "Updated note"}
            ],
            "retire_notes": [1, 3]
        }))
        .unwrap();
        for invalid in [
            json!({"steps": [{"text": "Test"}]}),
            json!({"steps": [{"text":"Test","status":"done","verified":true}]}),
            json!({"notes": [{"text": "Test", "reasoning": "private"}]}),
            json!({"notes": [{"text": "x".repeat(601)}]}),
            json!({"add_notes": [{"kind": "finding"}]}),
            json!({"add_notes": [{"id": 0, "text": "Bad id"}]}),
            json!({"add_notes": [{"text": "Extra", "unknown": true}]}),
            json!({"retire_notes": [0]}),
            json!({"notes": [], "other": true}),
        ] {
            assert!(plan.validate_arguments(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn write_contract_distinguishes_creating_from_replacing_a_file() {
        let version = builtin_descriptors(EffectsScope::WriteEditExec);
        let write = version.iter().find(|t| t.name == "write").unwrap();
        assert!(write.description.contains("replace a nonempty file"));
        assert!(write.input_schema["properties"]["expected"]["description"]
            .as_str()
            .unwrap()
            .contains("absent or empty"));
        write
            .validate_arguments(&json!({"path":"guide","content":"new"}))
            .unwrap();
        assert!(write
            .validate_arguments(&json!({
                "path":"guide","content":"new","cited_paths":["guide"]
            }))
            .is_err());
    }

    #[test]
    fn read_path_description_mentions_retained_handles_in_all_access_modes() {
        for access in [
            crate::tools::WorkspaceAccess::Project,
            crate::tools::WorkspaceAccess::MachineFiles,
            crate::tools::WorkspaceAccess::MachineCommands,
        ] {
            let tools = builtin_descriptors_for_access(
                EffectsScope::WriteEditExec,
                ToolGates::default(),
                crate::tools::sandbox::NetworkMode::Isolated,
                access,
            );
            let read = tools.iter().find(|d| d.name == "read").unwrap();
            let path_desc = read.input_schema["properties"]["path"]["description"]
                .as_str()
                .unwrap();
            assert!(path_desc.contains("kepik-scratch://"), "{path_desc}");
            assert!(path_desc.contains("kepik-output://"), "{path_desc}");
            let grep = tools.iter().find(|d| d.name == "grep").unwrap();
            let path = grep.input_schema["properties"]["path"]["description"]
                .as_str()
                .unwrap();
            assert!(path.contains("kepik-scratch://") && !path.contains("kepik-output://"));
        }
    }

    #[test]
    fn read_handles_and_single_file_search_reflect_command_and_file_scope() {
        use crate::tools::{NetworkMode, WorkspaceAccess};
        for access in [
            WorkspaceAccess::Project,
            WorkspaceAccess::MachineFiles,
            WorkspaceAccess::MachineCommands,
        ] {
            for scope in [
                EffectsScope::None,
                EffectsScope::WriteEdit,
                EffectsScope::WriteEditExec,
            ] {
                let tools = builtin_descriptors_for_access(
                    scope,
                    ToolGates::default(),
                    NetworkMode::Isolated,
                    access,
                );
                let path = |name| {
                    let tool = tools
                        .iter()
                        .find(|t| t.name == name && t.available)
                        .unwrap();
                    tool.input_schema["properties"]["path"]["description"]
                        .as_str()
                        .unwrap()
                };
                assert!(path("read").contains("kepik-scratch://"));
                assert!(path("read").contains("kepik-output://... only when exec is advertised"));
                assert!(
                    path("grep").contains("directory or file")
                        || path("grep").contains("Directory or file")
                );
                assert!(!path("glob").contains("or file"));
            }
        }
    }

    #[test]
    fn exec_source_limits_match_each_shell_and_count_encoded_text() {
        use crate::tools::{NetworkMode, WorkspaceAccess};
        for mode in [NetworkMode::Full, NetworkMode::Isolated] {
            for access in [
                WorkspaceAccess::Project,
                WorkspaceAccess::MachineFiles,
                WorkspaceAccess::MachineCommands,
            ] {
                let exec = exec_descriptor(true, mode, access);
                let windows = cfg!(windows) || access == WorkspaceAccess::MachineCommands;
                let (max, units) = if windows {
                    (32_748, "UTF-16 code units")
                } else {
                    (262_144, "UTF-8 bytes")
                };
                let schema = exec.provider_schema();
                let cmd = &schema.input_schema["properties"]["cmd"];
                assert_eq!(cmd["maxLength"], max);
                assert!(cmd["description"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("{max} {units}")));
                assert!(exec
                    .validate_arguments(&json!({"cmd":"a".repeat(max)}))
                    .is_ok());
                assert!(exec
                    .validate_arguments(&json!({"cmd":"a".repeat(max + 1)}))
                    .is_err());
            }
        }
        for (windows, max, units) in [
            (true, 32_748, "UTF-16 code units"),
            (false, 262_144, "UTF-8 bytes"),
        ] {
            let width = if windows { 2 } else { 4 };
            for mut text in ["a".repeat(max), "🦔".repeat(max / width)] {
                assert!(validate_exec_length(&text, windows).is_ok());
                text.push('x');
                let error = validate_exec_length(&text, windows).unwrap_err();
                assert!(error.contains(&format!("{max} {units}")), "{error}");
            }
        }
    }

    #[test]
    fn only_windows_machine_file_tools_advertise_the_fixed_drive_limit() {
        use crate::tools::WorkspaceAccess;
        for access in [
            WorkspaceAccess::Project,
            WorkspaceAccess::MachineFiles,
            WorkspaceAccess::MachineCommands,
        ] {
            let tools = builtin_descriptors_for_access(
                EffectsScope::WriteEditExec,
                ToolGates::default(),
                crate::tools::sandbox::NetworkMode::Isolated,
                access,
            );
            for name in ["read", "write", "edit", "list_dir", "glob", "grep"] {
                let tool = tools.iter().find(|t| t.name == name).unwrap();
                let path = tool.input_schema["properties"]["path"]["description"]
                    .as_str()
                    .unwrap();
                let fixed = cfg!(windows) && access != WorkspaceAccess::Project;
                assert_eq!(path.contains("local fixed drives"), fixed, "{name}: {path}");
                assert_eq!(path.contains("mounted ISO"), fixed, "{name}: {path}");
            }
        }
    }

    #[test]
    fn default_scope_is_deterministic_and_quarantines_every_effect() {
        let first = builtin_descriptors(EffectsScope::None);
        let second = builtin_descriptors(EffectsScope::None);
        assert_eq!(first, second);
        // The legacy boolean call sites still compile and never widen scope.
        assert_eq!(first, builtin_descriptors(false));
        assert_eq!(first, builtin_descriptors(true));
        assert!(first.iter().all(|tool| {
            tool.effect == ToolEffect::ReadOnly || (!tool.available && tool.reason.is_some())
        }));
        assert!(first
            .iter()
            .any(|tool| tool.name == "read" && tool.available));
        // Slice 1.1: the read-only discovery family rides with `read` in the
        // default scope; it is available and carries no approval.
        assert_eq!(
            first
                .iter()
                .filter(|tool| matches!(tool.name.as_str(), "glob" | "grep" | "list_dir"))
                .map(|tool| (tool.name.as_str(), tool.available, tool.approval_required))
                .collect::<Vec<_>>(),
            [
                ("glob", true, false),
                ("grep", true, false),
                ("list_dir", true, false)
            ],
            "the discovery family must be available and approval-free in the default scope"
        );
    }

    #[test]
    fn spawn_descriptor_is_absent_by_default_and_exactly_one_when_gated_on() {
        let off = builtin_descriptors_with(
            EffectsScope::None,
            ToolGates::default(),
            crate::tools::sandbox::NetworkMode::Isolated,
        );
        assert_eq!(off, builtin_descriptors(EffectsScope::None));
        assert!(off.iter().all(|descriptor| descriptor.name != "spawn"));

        let gates = ToolGates { subagents: true };
        for scope in [EffectsScope::None, EffectsScope::WriteEdit] {
            let descriptors = builtin_descriptors_with(
                scope,
                gates,
                crate::tools::sandbox::NetworkMode::Isolated,
            );
            let spawns: Vec<_> = descriptors
                .iter()
                .filter(|descriptor| descriptor.name == "spawn")
                .collect();
            assert_eq!(spawns.len(), 1, "scope {scope:?}");
            let spawn = spawns[0];
            assert!(spawn.available, "scope {scope:?}");
            assert_eq!(spawn.effect, ToolEffect::SubAgent, "scope {scope:?}");
            assert!(spawn.effect.is_effectful(), "spawn must be effectful");
            assert!(
                scope.admits(spawn),
                "spawn must be admitted in scope {scope:?}"
            );

            let required = spawn.input_schema["required"]
                .as_array()
                .expect("required array");
            assert!(
                required
                    .iter()
                    .any(|name| name == "objective" || name == "task"),
                "spawn must require objective (or task): {required:?}"
            );
            let modes = spawn.input_schema["properties"]["mode"]["enum"]
                .as_array()
                .expect("mode enum");
            assert!(modes.contains(&json!("ro")) && modes.contains(&json!("rw")));
            for method in ["trace", "challenge", "verify", "synthesize"] {
                spawn
                    .validate_arguments(&json!({"objective":"inspect", "method":method}))
                    .unwrap();
            }
            for method in [
                Value::Null,
                json!(""),
                json!("other"),
                json!({"name":"trace"}),
            ] {
                assert!(spawn
                    .validate_arguments(&json!({"objective":"inspect", "method":method}))
                    .is_err());
            }

            spawn
                .validate_arguments(&json!({"objective": "inspect the fixture", "mode": "ro"}))
                .expect("ro spawn arguments validate");
            spawn
                .validate_arguments(&json!({"objective": "write the fixture", "mode": "rw"}))
                .expect("rw spawn arguments validate");
            assert!(spawn
                .validate_arguments(&json!({"objective": "x", "mode": "escalate"}))
                .is_err());
            assert!(spawn.validate_arguments(&json!({"mode": "ro"})).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn project_scope_queries_the_probe_for_the_configured_mode() {
        use super::super::sandbox::NetworkMode;
        // Divergent probes: only Full is available.
        let full_only = |mode: NetworkMode| mode == NetworkMode::Full;
        assert_eq!(
            EffectsScope::project_for_with_probe(NetworkMode::Full, full_only),
            EffectsScope::WriteEditExec
        );
        assert_eq!(
            EffectsScope::project_for_with_probe(NetworkMode::Isolated, full_only),
            EffectsScope::WriteEdit
        );
        // And the mirror image: only Isolated is available.
        let isolated_only = |mode: NetworkMode| mode == NetworkMode::Isolated;
        assert_eq!(
            EffectsScope::project_for_with_probe(NetworkMode::Full, isolated_only),
            EffectsScope::WriteEdit
        );
        assert_eq!(
            EffectsScope::project_for_with_probe(NetworkMode::Isolated, isolated_only),
            EffectsScope::WriteEditExec
        );
        // A working direct shell cannot stand in for the isolated backend.
        assert_eq!(
            EffectsScope::for_workspace_with_probes(
                crate::tools::WorkspaceAccess::MachineCommands,
                NetworkMode::Isolated,
                |_| false,
                || panic!("isolation cannot use a direct shell"),
            ),
            EffectsScope::WriteEdit
        );
        assert_eq!(
            EffectsScope::for_workspace_with_probes(
                crate::tools::WorkspaceAccess::MachineCommands,
                NetworkMode::Isolated,
                isolated_only,
                || false,
            ),
            EffectsScope::WriteEditExec
        );
        // Full access still works even if MXC is unavailable.
        assert_eq!(
            EffectsScope::for_workspace_with_probes(
                crate::tools::WorkspaceAccess::MachineCommands,
                NetworkMode::Full,
                |_| false,
                || true,
            ),
            EffectsScope::WriteEditExec
        );
        assert_eq!(
            EffectsScope::for_workspace_with_probes(
                crate::tools::WorkspaceAccess::MachineCommands,
                NetworkMode::Full,
                |_| true,
                || false,
            ),
            EffectsScope::WriteEdit
        );
    }

    #[test]
    fn machine_commands_prefer_native_file_discovery() {
        let tools = builtin_descriptors_for_access(
            EffectsScope::WriteEditExec,
            ToolGates::default(),
            crate::tools::sandbox::NetworkMode::Isolated,
            crate::tools::WorkspaceAccess::MachineCommands,
        );
        let exec = tools.iter().find(|d| d.name == "exec").unwrap();
        assert!(exec
            .description
            .contains("list_dir, scoped glob, grep or read"));
        assert!(exec.description.contains("before slow commands"));
        assert!(exec
            .description
            .contains("never use exec, even for file inspection"));
        assert!(exec.description.contains("stale exit code"));
    }

    #[test]
    fn exec_contract_tracks_command_authority_independently_of_files_and_network() {
        use crate::tools::{NetworkMode, WorkspaceAccess};
        let advertised = |access, network| {
            builtin_descriptors_for_access(
                EffectsScope::WriteEditExec,
                ToolGates::default(),
                network,
                access,
            )
            .into_iter()
            .find(|tool| tool.name == "exec" && tool.available)
            .unwrap()
            .provider_schema()
        };
        for mode in [NetworkMode::Isolated, NetworkMode::Full] {
            let project = advertised(WorkspaceAccess::Project, mode);
            let files = advertised(WorkspaceAccess::MachineFiles, mode);
            let machine = advertised(WorkspaceAccess::MachineCommands, mode);
            assert_eq!(files.description, project.description);
            assert_eq!(files.input_schema, project.input_schema);
            assert!(files.description.contains("Keep commands in the project"));
            assert!(machine.description.contains("absolute paths"));
            assert!(machine.description.contains("USERPROFILE"));
            assert!(machine.description.contains("services"));
            let direct = mode == NetworkMode::Full;
            assert_eq!(machine.description.contains("direct host"), direct);
            assert_eq!(machine.description.contains("pwsh preferred"), direct);
            assert_eq!(
                machine.description.contains("can reach private files"),
                direct
            );
            assert!(machine.description.contains("File tools and cited_paths"));
            assert!(!machine.description.contains("Kepik state is denied"));
            assert!(machine
                .description
                .contains("does not elevate Windows privileges"));
            assert!(machine
                .description
                .contains("administrator rights separately"));
            assert!(machine.description.contains("chain with ';'"));
            for detail in [
                "optional probes",
                "avoid naming functions after aliases",
                "straight quotes in code",
                "-Encoding UTF8 for UTF-8 files without a BOM",
                "After a script block, check $LASTEXITCODE",
                "Keep script policies intact",
                "stop the script",
                "$LASTEXITCODE",
                "does not clear the code",
                "2>&1 can corrupt text",
                "Select-Object -First 10 -Wait",
                "Robocopy codes 1-7",
            ] {
                assert!(machine.description.contains(detail));
                assert_eq!(project.description.contains(detail), cfg!(windows));
            }
            assert_eq!(machine.description.contains("in MXC"), !direct);
            assert_eq!(machine.description.contains("sandbox paths"), !direct);
            assert!(project.description.contains("expire after each call"));
            assert_eq!(
                machine.description.contains("offline"),
                mode == NetworkMode::Isolated
            );
            assert!(!machine.description.contains("offline project only"));
            for schema in [&project, &machine] {
                assert!(schema.description.contains("HOME"));
                assert!(schema.description.contains("fresh shell in the project"));
                assert!(schema.description.contains("project-relative paths"));
                let fields = &schema.input_schema["properties"];
                let timeout = &fields["timeout_ms"];
                assert_eq!(timeout["maximum"], 300_000);
                let help = timeout["description"].as_str().unwrap();
                assert!(help.contains("120000 ms") && help.contains("30 seconds"));
                let output = fields["cited_paths"]["items"]["description"]
                    .as_str()
                    .unwrap();
                assert_eq!(
                    output.contains("absolute path"),
                    schema.description.contains("absolute paths")
                );
                let citations = fields["cited_paths"]["description"].as_str().unwrap();
                assert!(citations.contains("Exclude inputs"));
                assert!(citations.contains("Omit for read-only checks"));
                assert!(citations.contains("prevents launch"));
                assert!(fields["cmd"]["description"]
                    .as_str()
                    .unwrap()
                    .contains("separate batches"));
            }
        }
    }

    #[test]
    fn exec_descriptor_network_clause_follows_the_configured_mode() {
        let isolated = builtin_descriptors_with(
            EffectsScope::WriteEditExec,
            ToolGates::default(),
            crate::tools::sandbox::NetworkMode::Isolated,
        );
        let full = builtin_descriptors_with(
            EffectsScope::WriteEditExec,
            ToolGates::default(),
            crate::tools::sandbox::NetworkMode::Full,
        );
        let text = |descriptors: &[ToolDescriptor]| {
            descriptors
                .iter()
                .find(|d| d.name == "exec")
                .unwrap()
                .description
                .clone()
        };
        assert!(
            text(&isolated).contains("offline project only"),
            "{}",
            text(&isolated)
        );
        assert!(
            text(&full).contains("network enabled by operator configuration"),
            "{}",
            text(&full)
        );
        assert!(!text(&full).contains("offline project only"));
    }

    #[test]
    fn project_log_paging_does_not_add_a_tool_or_expand_the_read_schema() {
        let project = builtin_descriptors(EffectsScope::WriteEditExec);
        let names = project
            .iter()
            .filter(|d| d.available)
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            ["read", "glob", "grep", "list_dir", "edit", "write", "exec"]
        );
        let command = project.iter().find(|d| d.name == "exec").unwrap();
        let keys = command.input_schema["properties"].as_object().unwrap();
        assert_eq!(keys.len(), 3);
        assert!(!keys.contains_key("net") && !keys.contains_key("background"));
        let read = project.iter().find(|d| d.name == "read").unwrap();
        assert_eq!(
            read.input_schema,
            builtin_descriptor("read").unwrap().input_schema
        );
    }

    #[test]
    fn write_edit_scope_enables_exactly_write_and_edit() {
        let descriptors = builtin_descriptors(EffectsScope::WriteEdit);
        let available: Vec<&str> = descriptors
            .iter()
            .filter(|tool| tool.available)
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(
            available,
            ["read", "glob", "grep", "list_dir", "edit", "write"]
        );
        // Process and network families stay unavailable in every scope.
        for name in ["exec", "proc", "fetch"] {
            let descriptor = builtin_descriptor(name).expect("registered");
            assert!(!descriptor.available, "{name} became available");
            assert!(
                descriptor.reason.is_some(),
                "{name} lacks a quarantine reason"
            );
        }
    }
}
