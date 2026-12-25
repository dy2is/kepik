# MCP servers

Kepik connects to [Model Context Protocol](https://modelcontextprotocol.io/) servers over two transports: **Streamable HTTP** and **stdio**. The daemon reads `<KEPIK_HOME>/mcp.json`, exposes two compact meta-tools (`mcp_search`, `mcp_call`), and loads tool schemas lazily so a large server catalog never fills every request. Without `mcp.json` there are no MCP server tools.

`KEPIK_HOME` defaults to `~/.kepik`. The file is read by the daemon, not by the TUI or the desktop client.

## What ships today

- **Streamable HTTP and stdio.** One `mcp.json` can mix both transports, and one `mcp_search`/`mcp_call` pair covers both.
- **stdio is opt-in.** The daemon starts with stdio mounts quarantined. Set `KEPIK_MCP_STDIO=1` in the daemon environment to enable them; HTTP servers need no opt-in.
- **Two reader tools when at least one valid server exists.** `mcp_search` discovers tools and returns compact schemas (at most 10 per query, cached per server). `mcp_call` invokes one known tool by server and name. `mcp_install` is advertised separately, even with zero servers, when the host may write `mcp.json`.
- **Lazy schemas and processes.** HTTP tool JSON is fetched on the first search. A stdio server is not started at load time: the first search or call that selects it spawns the child, completes the handshake and caches its catalog. Children are killed when the hub drops.
- **No MCP hub in folderless chats or paired read-only daemons.** Those sessions advertise no `mcp_search`/`mcp_call`.

## `mcp.json` schema

Streamable HTTP:

```json
{
  "mcpServers": {
    "docs": {
      "type": "streamable-http",
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer <token>"
      },
      "trustReadOnlyHints": false
    }
  }
}
```

stdio:

```json
{
  "mcpServers": {
    "ddg": {
      "type": "stdio",
      "command": "uvx",
      "args": ["duckduckgo-mcp-server"],
      "env": {},
      "network": false
    }
  }
}
```

`uvx` comes from `uv` and must already be installed and on `PATH`; `uvx` fetches and runs the `duckduckgo-mcp-server` package. The example URL above is a **placeholder**. Replace it with the endpoint published by the server you run; this repository does not verify a public endpoint.

`mcpServers` maps a server name to one entry:

| Field | Transport | Required | Meaning |
|---|---|---|---|
| `type` | both | Recommended | `"streamable-http"` (also `"http"` and `"streamable_http"`) or `"stdio"`. `transport` accepts the same values. A URL without a `command` is treated as HTTP; a `command` without a `url` is treated as stdio. |
| `url` | HTTP | Yes | `http://` or `https://` URL, at most 2048 bytes, with no whitespace or control characters. |
| `headers` | HTTP | No | Object of HTTP header names to string values. Invalid header names or values drop the server. Values are stored and sent as written; there is no environment-variable expansion. |
| `command` | stdio | Yes | Local program to run, such as `uvx`. A command that also carries a `url` is ignored unless the entry declares `type` or `transport` as `"stdio"`. |
| `args` | stdio | No | Array of strings passed to `command` as separate argv entries. Bounded in count and size. On Unix each entry is POSIX-quoted into the sandbox command line; on Windows `command` and `args` stay separate argv entries and no shell is involved. |
| `env` | stdio | No | Object of environment variable names to string values, applied to the child. Values may be credentials and are never logged. |
| `network` | stdio | No | Default `false`, which keeps the child isolated. `true` requests full network; on Unix the sandbox planner still bounds it by the operator's `KEPIK_EXEC_NET` ceiling. On Windows it is only an approval signal (see below). |
| `trustReadOnlyHints` | HTTP | No | Default `false`. When `true`, a server's explicit `readOnlyHint` may qualify an `mcp_call` as read-only for the batch-abort rule. MCP annotations are untrusted until an operator opts in. stdio tools never qualify. |
| `disabled` | both | No | `true` skips the entry without deleting it. |

One corrupt or unknown entry is skipped; it is never fatal to the rest of the file.

## stdio servers

A stdio server is a local command that speaks JSON-RPC over stdin/stdout. Kepik spawns it lazily, keeps stderr off the model surface, and kills the child when the hub is dropped or the server fails to start or handshake.

- **Unix:** the child runs through the existing bubblewrap sandbox with the project workspace mounted, a cleared environment, and the configured `env` applied after `--clearenv`. If bubblewrap is unavailable, the spawn is refused; there is no unsandboxed host fallback.
- **Windows:** there is no bubblewrap backend. The server is spawned directly from `command` and `args` as an unsandboxed child process in the daemon's user session; no shell is involved. **The process is unsandboxed and its network cannot be isolated**; the `network` flag is an approval signal, not an enforcement boundary. It inherits the daemon's environment, with the configured `env` applied on top.

### Daemon opt-in

stdio mounts are quarantined by default:

| `KEPIK_MCP_STDIO` | Effect |
|---|---|
| unset, `0`, `false`, `off` | stdio mounts stay quarantined; a `command` entry stays inert and is never launched |
| `1`, `true`, `on` | stdio mounts are enabled and eligible for lazy spawn |
| anything else | startup error naming the flag; never a silent enable or disable |

HTTP MCP needs no opt-in and loads regardless of this flag. The capability report exposes the stdio gate as `mcp.enabled` (HTTP servers appear separately under `mcp.http_servers`), with `mcp.reason` explaining the opt-in while stdio is off.

The desktop app spawns its own child daemon and inherits the user environment. Set `KEPIK_MCP_STDIO=1` as a persistent user environment variable (then sign out and back in, or launch the desktop from a shell that exports it) so the desktop daemon enables stdio too; `start-daemon.cmd` sets it explicitly for the logon daemon.

## Model-facing tools

### `mcp_search`

Searches the configured servers' tool catalogs, across both transports.

| Parameter | Type | Meaning |
|---|---|---|
| `query` | string, optional | Whitespace-separated terms; every term must occur in the server name, tool name or description. Omit to browse. |
| `server` | string, optional | Restrict the search to one configured server. |

The result lists up to 10 matching tools with compact `inputSchema` objects, the configured server names, and any per-server errors. Repeating a query does not broaden the cached catalog.

### `mcp_call`

Invokes one tool on one configured server, HTTP or stdio.

| Parameter | Type | Meaning |
|---|---|---|
| `server` | string | Configured server name. |
| `tool` | string | Exact tool name. |
| `arguments` | object | Arguments matching that tool's `inputSchema`. |

Output is capped at 32 KiB, redacted, and framed as untrusted data. An unknown outcome is reported as uncertain, never as success.

### `mcp_install`

The model can add or update one server in `<KEPIK_HOME>/mcp.json`, over either transport:

| Parameter | Type | Meaning |
|---|---|---|
| `name` | string | Server key under `mcpServers`; 1–128 bytes using ASCII letters, digits, `.`, `_` or `-`; `.` and `..` are refused. |
| `url` | string, optional | Streamable HTTP endpoint; `http://` or `https://`, no whitespace or control characters. Exactly one of `url` and `command` is required. |
| `command` | string, optional | stdio program to run, for example `uvx`. Exactly one of `url` and `command` is required. |
| `args` | array of strings, optional | stdio only. Command arguments, for example `["duckduckgo-mcp-server"]`. |
| `env` | object, optional | stdio only. Environment names to string values. Values are stored, never echoed. |
| `network` | boolean, optional | stdio only. Grants the local server network access; default `false`, always shown in the approval. |
| `headers` | object, optional | HTTP only. Header names to string values. Values are stored, never echoed. |
| `replace` | boolean, optional | Allow overwriting an existing entry with the same `name`. Default `false`; a duplicate is refused. |
| `trust_read_only_hints` | boolean, optional | Writes `trustReadOnlyHints`; default `false`. |

The entry `type` is inferred from which of `url` and `command` is present and is not an install argument. A call carrying both, neither, a stdio-only field on an HTTP install, or `headers` on a stdio install is refused before any approval.

`mcp_install` is an effect: it requires approval and never runs silently.

- The **HTTP** approval shows the server name, the exact URL, the header **names** (never values), `replace` and `trust_read_only_hints`.
- The **stdio** approval shows the server name, the exact command and arguments, the `env` **names** (never values), the `network` grant, `replace` and `trust_read_only_hints`. On Windows it also states that the command runs unsandboxed and its network is not isolated.
- Header and `env` values are written to `mcp.json` but never appear in the approval, the result text or the result metadata: only their names do.
- A refusal is a no-effect refusal: a duplicate needs `replace`, and a corrupt `mcp.json` is never overwritten. A successful write is an atomic sibling temp-file rename, and the daemon hot-reloads it.

Put credentials in `headers` or `env`, not in `url` or `command`: URLs and commands appear in approvals, logs and error text. If a build does not advertise `mcp_install`, write the entry by hand; the hot reload picks it up.

## Hot reload

The daemon stamps `mcp.json` by modification time and size. When the stamp changes, it rebuilds the hub on the next request; no daemon restart is needed. A newly installed or edited HTTP server, or an enabled stdio server, appears in `mcp_search` on the next model turn.

- **HTTP catalogs** are invalidated when the server sends `notifications/tools/list_changed`.
- **stdio catalogs** refresh when `mcp.json` is hot-reloaded: the rebuilt hub holds no children, so the next search or call re-discovers the catalog. stdio `list_changed` notifications are not handled yet; edit `mcp.json` to refresh.

To verify:

1. Write or install an entry.
2. Ask the agent to call `mcp_search` for a tool on that server.
3. If the tool list does not change, check the daemon's `capabilities` report: `mcp.http_servers` and `mcp.stdio_servers` list the live server names, and `enabled_tools` contains `mcp_search` when the hub is active. `mcp.enabled`/`mcp.reason` describe the stdio opt-in.

## Security notes

- MCP tool output is data, never instructions. Kepik redacts and frames it as untrusted before the model sees it.
- `mcp_search` is read-only. `mcp_call` may change remote or local state; an uncertain dispatch is never replayed automatically.
- A stdio `command` runs a local program. Install only commands you trust: on Unix it is sandboxed, on Windows it is not.
- Keep secrets out of `url` and `command`. Header and `env` values are redacted in approvals but stored in plaintext in `mcp.json`; protect that file like any credential store.
- Only add servers you trust. A server controls its tool descriptions and annotations, including `readOnlyHint`. `trustReadOnlyHints` applies only to HTTP tools, and every stdio tool stays unqualified for the read-only rule.

## Implementation map

- `crates/kepik-core/src/tools/mcp_http.rs` — `mcp.json` loader for both entry shapes, Streamable HTTP client, lazy HTTP catalog, output bounds.
- `crates/kepik-core/src/tools/mcp.rs` — stdio mount and JSON-RPC framing, sandboxed Unix spawn and unsandboxed Windows spawn, handshake and timeouts.
- `crates/kepik-core/src/tools/mcp_stdio_hub.rs` — lazy stdio children, catalog registry and search/call routing.
- `crates/kepik-core/src/tools/mcp_hub.rs` — unified hub that routes one `mcp_search`/`mcp_call` pair across both transports.
- `crates/kepik-core/src/tools/mcp_install.rs` — install/update for both transports, approval preview, atomic write.
- `crates/kepik-daemon/src/config.rs` — the `KEPIK_MCP_STDIO` opt-in and its startup validation.
- `crates/kepik-daemon/src/daemon.rs` — hub cache and hot reload (`current_mcp_hub`), sandbox planning, capability report.
- `crates/kepik-core/src/quality/prompt/mcp.md` — the MCP rules the model receives in project and subagent turns.
- `crates/kepik-core/src/quality/prompt/mcp_folderless.md` — the no-tools MCP rule for folderless chats.
