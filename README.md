# agent_defibrillator

MCP server that lets an AI agent **wake another agent session** (working on
another project), for example after leaving it a request for information in
its Agent Mail inbox.

The server **only wakes**: the woken session receives only the wake message
defined in the configuration, never content supplied by the caller, and no
MCP tool can define a command.

Wakeable sessions are declared under an **explicit unique key**
(e.g. `projet1-agent`) that points to an **application** (`claude-code`,
`codex`…) and a session identifier specific to that application.

## Wake channels

| channel (`channel`) | application | how it works |
|---|---|---|
| `claude-peer` | `claude-code` (Claude Desktop, CLI) | **open** session: the wake is dropped on its local messaging socket, like a message from another Claude session; it is handled as soon as the session is idle. Closed session: falls back to the command (`claude --resume … -p …`). |
| `codex-app-server` | `codex` | `codex app-server` daemon running: new turn on the thread (`thread/resume` + `turn/start`) through its control socket, visible to the daemon's clients. Daemon stopped: falls back to the command (`codex exec resume …`). |
| `command` | any other | runs `command` + `args`. |

For `claude-peer` and `codex-app-server`, empty `args` forbids the fallback.

`claude-peer` relies on Claude Code's **internal, undocumented** protocol
(observed in 2.1.x, `peerProtocol` 1): registry `~/.claude/sessions/<pid>.json`,
`peerToken` from the `<pid>.<sha256>.key` file. A Claude Code update may break
it; the server then refuses a different `peerProtocol`.

With `pulse_wait`:

- `command`: returns the command output;
- `codex-app-server`: returns the agent's last message for that turn;
- `claude-peer`: waits until the session is idle again, with no answer (it
  replies through its own means).

## Installation

```bash
./install.sh
```

It builds the release binary, then for the current user:

- installs `agent_defibrillator` and the `defib` command in `~/.local/bin`;
- creates the HTTP token `~/.config/agent_defibrillator/http-token` (mode 0600);
- installs and starts the systemd user service `agent-defibrillator.service`,
  serving MCP on `http://127.0.0.1:8766/mcp` (Bearer token required);
- declares the server in the MCP clients found, with a backup
  (`*.bak-defib-<timestamp>`) of each modified file:
  - Claude Code / Claude Desktop Code tab: user scope, HTTP (through the
    `claude` CLI, or the one bundled with Claude Desktop);
  - Codex: `[mcp_servers.agent_defibrillator]` in `~/.codex/config.toml`, HTTP;
  - Claude Desktop chat: `claude_desktop_config.json`, stdio (that file only
    takes stdio servers).

Options: `--port <n>`, `--no-service`. Running it again updates everything
(binary, service, client entries) and keeps the token and the configuration.

Then restart Claude Desktop, Codex and the sessions already open: a session
loads its MCP servers only when it starts. Check with `defib doctor`.

Uninstall: `defib uninstall` (service, binary, client entries; the
configuration folder is kept).

## Command line configuration and tests

The `./defib` script (at the root) builds the binary if needed and runs a
command, without an MCP client:

```bash
./defib                                # help
./defib applist                        # applications and their channel
./defib session claude-code list       # declared sessions + found, undeclared sessions
./defib session codex list projet1     # filtered by partial name (key, name, folder, id)
./defib session claude-code add        # declare a found session (interactive choice)
./defib keys list                      # every declared key and its application
./defib keys disable projet1-agent     # stays declared, wake refused (enable to re-enable)
./defib keys remove projet1-agent
./defib pulse projet1-agent --from projet2-agent
./defib pulse-wait projet1-agent --from projet2-agent --timeout 60
./defib doctor                         # checks config, sessions, codex daemon, fallback commands
```

`--from` is mandatory for `pulse` and `pulse-wait`: the caller's own declared
key, so the woken agent knows who woke it. Any declared session may wake any
other one, never itself (same key, or two keys naming the same session).
`keys list` shows only the keys and their application, not the session they
are bound to.

Found sessions: open Claude Code / Claude Desktop sessions (local registry),
recent Codex threads (`~/.codex/session_index.jsonl`, sub-agents excluded).
Other commands: `config`, `session <app> remove|disable|enable <key>` (key
checked against the application),
`session <app> declare <key> <sessionId> <cwd> [description]` (non
interactive). Global option `--config-dir <folder>` before the command
(e.g. `./defib --config-dir /tmp/test doctor`).

## Running

```bash
# stdio (default): the MCP client launches the binary
agent_defibrillator

# streamable HTTP: a resident server, on http://127.0.0.1:8766/mcp
agent_defibrillator --http 127.0.0.1:8766

# explicit configuration folder
agent_defibrillator --config-dir ~/.config/agent_defibrillator
```

HTTP mode accepts only a local address, requires the Bearer token of
`<configuration folder>/http-token` (created if missing) in the
`Authorization` header, and rejects browser requests (`Origin` header). Traces are written only to files
(`traces/`), never to the console.

Manual declaration in Claude Code (stdio), without `install.sh`:

```bash
claude mcp add --scope user agent_defibrillator -- /path/to/agent_defibrillator
```

## MCP tools

| tool | role |
|---|---|
| `guide` | detailed explanation: concepts, placeholders, workflow |
| `session_list` | wakeable sessions (key, application, folder, description) |
| `session_discover` | sessions found on the machine per application (optional `application`): open Claude sessions, recent Codex threads (`sessionId`, folder, name, state, keys already declared) |
| `session_declare` / `session_remove` | declare or remove a session |
| `application_list` | applications and their resume command (read only) |
| `pulse` | **detached** wake (recommended) |
| `pulse_wait` | wake and **wait** for the session to finish (discouraged: token quota) |

`pulse` and `pulse_wait` accept only `key` (session to wake), `from`
(mandatory, the caller's declared key) and, for `pulse_wait`, `timeoutSecs`.

## Configuration

`defibrillator.json` file in the configuration folder
(default: `$XDG_CONFIG_HOME/agent_defibrillator` or `~/.config/agent_defibrillator`),
editable by hand; sessions can also be declared through MCP or `./defib`,
applications **only** in this file:

```json
{
	"applications": {
		"claude-code": { "description": "…", "channel": "claude-peer", "command": "claude", "args": ["--resume", "{sessionId}", "-p", "{message}"] },
		"codex": { "description": "…", "channel": "codex-app-server", "command": "codex", "args": ["exec", "resume", "{sessionId}", "{message}"] }
	},
	"sessions": {
		"projet1-agent": {
			"application": "codex",
			"sessionId": "<codex session identifier>",
			"cwd": "/home/me/projects/projet1",
			"description": "main agent of projet1",
			"enabled": true
		}
	},
	"pulse": {
		"wakeMessage": "[agent_defibrillator] Réveil demandé par la session « {from} ». Consulte ta boîte Agent Mail et traite les messages en attente.",
		"waitTimeoutSecs": 600,
		"maxOutputBytes": 20000
	}
}
```

Placeholders usable in `args`: `{sessionId}`, `{message}` (the wake message
`pulse/wakeMessage`), `{cwd}`, `{key}`, `{from}`; `{{` and `}}` for literal
braces. The command runs **without a shell**, in the session's `cwd`. A
`sessionId` is an identifier (alphanumeric, `-`, `_`, `.`, `:`, no leading
`-`): it cannot inject an option.

The received wake message also carries the wake time (Claude Code ignores a
message identical to the previous one from the same sender).

The `claude-code` and `codex` applications are preset on first run. For the
non-interactive Claude Code fallback, add a `--permission-mode` to `args` if
needed. If `claude` is not in the server's `PATH` (installed through Claude
Desktop only), put its full path in `command` or empty `args`.

Other folders:

- `pulses/`: output of each detached `pulse` (`<key>_<timestamp>.log`);
- `traces/`: server traces (Htrace).
