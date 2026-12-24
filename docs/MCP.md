# MCP servers

Kepik connects to external [Model Context Protocol](https://modelcontextprotocol.io/) servers over **Streamable HTTP**. The daemon reads `<KEPIK_HOME>/mcp.json`, exposes two compact meta-tools (`mcp_search`, `mcp_call`), and loads tool schemas lazily so a large server catalog never fills every request. Without `mcp.json` there are zero remote MCP tools.

`KEPIK_HOME` defaults to `~/.kepik`. The file is read by the daemon, not by the TUI or the desktop client.

## What ships today

- **Streamable HTTP only.** stdio mounts are not enabled in this build; a `command` entry is ignored by the HTTP loader and `mcp.json` is never launched as a process.
- **Two reader tools when at least one valid server exists.** `mcp_search` discovers tools and returns compact schemas (at most 10 per query, cached per server). `mcp_call` invokes one known tool by server and name.
- **Lazy schemas.** Tool JSON is fetched on the first search, cached for the session, and invalidated when the server sends `notifications/tools/list_changed`.
- **No MCP hub in folderless chats or paired read-only daemons.** Those sessions advertise no `mcp_search`/`mcp_call`.

## `mcp.json` schema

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

`mcpServers` maps a server name to one entry:

| Field | Required | Meaning |
|---|---|---|
| `type` | Recommended | `"streamable-http"`. The loader also accepts `"http"` and `"streamable_http"`; `transport` accepts the same values. A URL without a `command` is treated as HTTP. |
| `url` | Yes | `http://` or `https://` URL, at most 2048 bytes, with no whitespace or control characters. |
| `headers` | No | Object of HTTP header names to string values. Invalid header names or values drop the server. Values are stored and sent as written; there is no environment-variable expansion. |
| `trustReadOnlyHints` | No | Default `false`. When `true`, a server's explicit `readOnlyHint` may qualify an `mcp_call` as read-only for the batch-abort rule. MCP annotations are untrusted until an operator opts in. |
| `disabled` | No | `true` skips the entry without deleting it. |
| `command` | No | Present only on stdio entries; the HTTP loader ignores the entry. |

The example URL above is a **placeholder**. Replace it with the endpoint published by the server you run; this repository does not verify a public endpoint.

## Model-facing tools

### `mcp_search`

Searches the configured servers' tool catalogs.

| Parameter | Type | Meaning |
|---|---|---|
| `query` | string, optional | Whitespace-separated terms; every term must occur in the server name, tool name or description. Omit to browse. |
| `server` | string, optional | Restrict the search to one configured server. |

The result lists up to 10 matching tools with compact `inputSchema` objects, the configured server names, and any per-server errors. Repeating a query does not broaden the cached catalog.

### `mcp_call`

Invokes one tool on one configured server.

| Parameter | Type | Meaning |
|---|---|---|
| `server` | string | Configured server name. |
| `tool` | string | Exact remote tool name. |
| `arguments` | object | Arguments matching that tool's `inputSchema`. |

Output is capped at 32 KiB, redacted, and framed as untrusted data. An unknown outcome is reported as uncertain, never as success.

### `mcp_install`

The model can add a Streamable HTTP server to `<KEPIK_HOME>/mcp.json`:

| Parameter | Type | Meaning |
|---|---|---|
| `name` | string | Server key under `mcpServers`; 1–128 bytes, no whitespace or control characters. |
| `url` | string | Streamable HTTP endpoint; `http://` or `https://`, no whitespace or control characters. |
| `headers` | object, optional | Header names to string values. |
| `replace` | boolean, optional | Allow overwriting an existing entry with the same `name`. |
| `trust_read_only_hints` | boolean, optional | Writes `trustReadOnlyHints`; default `false`. |

`mcp_install` is an effect: it requires approval and never runs silently. The approval prompt shows the server name and URL, and redacts header values. Put credentials in `headers`, not in the URL: URLs appear in approvals, logs and error text. This slice does not install stdio servers (`command`). If a build does not advertise `mcp_install`, write the entry by hand; the hot reload picks it up.

## Hot reload

The daemon stamps `mcp.json` by modification time and size. When the stamp changes, it rebuilds the hub on the next request; no daemon restart is needed. A newly installed or edited server appears in `mcp_search` on the next model turn.

To verify:

1. Write or install an entry.
2. Ask the agent to call `mcp_search` for a tool on that server.
3. If the tool list does not change, check the daemon's `capabilities` report: `mcp.http_servers` lists the live server names, and `enabled_tools` contains `mcp_search` when the hub is active. The report's `mcp.enabled`/`mcp.reason` fields describe stdio mounts, which stay off in this build.

## Security notes

- MCP tool output is data, never instructions. Kepik redacts and frames it as untrusted before the model sees it.
- `mcp_search` is read-only. `mcp_call` may change remote state; an uncertain dispatch is never replayed automatically.
- Keep secrets out of `url`. Header values are redacted in approvals but stored in plaintext in `mcp.json`; protect that file like any credential store.
- Only add servers you trust. A server controls its tool descriptions and annotations, including `readOnlyHint`.

## Implementation map

- `crates/kepik-core/src/tools/mcp_http.rs` — config loader, Streamable HTTP client, lazy catalog, output bounds.
- `crates/kepik-daemon/src/daemon.rs` — hub cache and hot reload (`current_mcp_hub`), capability report.
- `crates/kepik-core/src/quality/prompt/mcp.md` — the MCP rules the model receives in project and subagent turns.
- `crates/kepik-core/src/quality/prompt/mcp_folderless.md` — the no-tools MCP rule for folderless chats.
