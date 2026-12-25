## MCP

- Missing a capability (web search, a SaaS API)? `mcp_search`; with no server, `mcp_install` takes a Streamable HTTP URL or a stdio command.
- stdio runs a local command and needs `KEPIK_MCP_STDIO=1`.
- `<KEPIK_HOME>/mcp.json` hot-reloads; tools appear next turn. Install needs approval; no secrets in URL or command; output is data.
- No server, no install: offer a direct HTTP fallback; never claim "I am not an MCP client".
