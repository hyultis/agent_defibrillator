# agent_defibrillator

Local MCP server that lets an AI agent **wake another agent's session**, for
example after leaving it a message in its Agent Mail inbox.

It **only wakes**: the woken session receives a fixed wake message from the
configuration, never content from the caller.

## Supported applications

| application | OS | supported? | how a session is woken |
|---|---|---|---|
| Claude Code / Claude Desktop | Linux, macOS ¹, Windows ¹ | ⚠️ workaround | open session: message on its local socket (named pipe on Windows), like one from another Claude session. Relies on an internal, undocumented protocol that an update may break |
| Codex | Linux, macOS ¹, Windows ¹ | ✅ yes | new turn on the thread through the `codex app-server` daemon |
| ChatGPT Desktop | all | ❌ no, waiting for [openai/codex#54683](https://github.com/openai/codex/issues/54683) | it keeps its Codex threads to itself, so the daemon refuses to write to them |

¹ Experimental. macOS (Apple Silicon): tested in a macOS VM (install, waking
between Codex and Claude Desktop), not yet on a real Apple Silicon Mac.
Windows 10/11 (x86_64): tested in a Windows VM with Claude Desktop and Codex.

A closed session falls back to a resume command (`claude --resume …`,
`codex exec resume …`) when one is configured.

## Installation

From a [release](https://github.com/hyultis/agent_defibrillator/releases)
(Linux x86_64, macOS Apple Silicon or Windows x86_64 binary), for example on Linux:

```bash
tar xzf agent_defibrillator-*-x86_64-linux.tar.gz
./agent_defibrillator-*-x86_64-linux/agent_defibrillator install
```

The macOS binary is not signed: after extracting it, allow it once with
`xattr -d com.apple.quarantine agent_defibrillator-*-aarch64-macos/agent_defibrillator`.

On Windows, extract the zip and run, in PowerShell,
`.\agent_defibrillator-<version>-x86_64-windows\agent_defibrillator.exe install`.
The binary is not signed: SmartScreen or your antivirus may warn about it
(it is a program that opens a local port).

Or from the sources (Rust 1.97 or later; on Windows, `cargo run -- install`):

```bash
./install.sh
```

Either way, this installs the `agent_defibrillator` binary and the `defib` command in
`~/.local/bin` (Windows: `%LOCALAPPDATA%\Programs\agent_defibrillator`, added to
your user PATH). It starts a local user service (systemd on Linux, launchd on
macOS, a scheduled task at logon on Windows, no administrator rights needed) on
`http://127.0.0.1:8766/mcp`, protected by a token. It also declares the server
in Claude Code / Claude Desktop and Codex, backing up each file it changes.

Restart your agents afterwards, then check with `defib doctor`. Uninstall with
`defib uninstall`.

## Usage

Each session is known by a public **key** (e.g. `projet1-agent`). An agent
registers itself once per session. The server then recognizes it, so the
agent has nothing to remember, even after compacting its context: Codex names
the calling thread in each request, and a Claude Code session is found from
its process.
When it cannot, the agent proves itself with the private **secret** returned
at registration. Add this to the agent instructions of each project
(`AGENTS.md`, `CLAUDE.md`…):

```markdown
At the start of each session, call the agent_defibrillator `session_register`
tool with your application (`claude-code` or `codex`) and this project's
absolute directory. If the server ever asks for your secret `from`, pass the
one registration returned; if you lost it, register again.

To ask another agent something:
1. Leave the message through the usual channel (Agent Mail…).
2. Wake it: call `pulse` with `key` (the agent to wake, see `session_list`).
   The answer says right away if the wake failed, without waiting for the
   woken agent to finish.

When an agent_defibrillator wake-up arrives, check your Agent Mail inbox and
handle pending messages.
```

Every agent can wake every other one, never itself, and a session is woken at
most once every 30 s (`pulse/minIntervalSecs`). A woken agent answers by
message; whether it may also wake the caller back is set by `pulse/wakeBack`:

| `wakeBack` | the woken agent wakes its caller back |
|---|---|
| `NO` | never, even if asked |
| `YES` | whenever its answer needs the caller's attention |
| `ONLY_ASK_OR_USER` (default) | only if the caller asks for it, or once its own human user has stepped in since the wake-up |

The rule is written into the wake message: the agent follows it, the server
cannot check it.

Each session has two flags, both on by default: **IN** (others may wake it) and
**OUT** (it may wake others). An agent sets its own with `session_flags`; you
set any of them from a shell.

```bash
defib keys list                        # declared keys and their flags
defib keys in projet1-agent off        # nobody can wake projet1-agent
defib keys out projet1-agent off       # projet1-agent can't wake anyone
defib session codex list               # declared and found sessions
defib version                          # version, git tag and commit of the build
defib --help                           # every command and option
```

## Configuration

`defibrillator.json` holds the applications (resume command), the declared
sessions, the wake message and the wake-back rule. It contains only what is
meant to be changed. `defib config` shows it. It lives in
`~/.config/agent_defibrillator/` on Linux, in
`~/Library/Application Support/agent_defibrillator/` on macOS and in
`%APPDATA%\agent_defibrillator\` on Windows.

## Security

- Local only: HTTP on a loopback address with a token, browser requests refused.
- Wake only: no MCP tool can send content or define a command, and commands run
  without a shell.
- Agents only manage themselves: they register their own running session and
  change only their own flags or registration. A caller recognized by its
  process can only register for its own session and directory; otherwise its
  secret proves who it is. Other sessions are managed from the command line.
- Only a hash of each secret is stored. This guards against agents misusing the
  MCP tools, not against a process that can run commands as you: anything with
  a shell can edit the configuration.
- Configuration folder readable by the user only; the token never appears on a
  command line or in the traces.
- If a Claude Code update changes its peer protocol, the server refuses to wake
  rather than guessing.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
