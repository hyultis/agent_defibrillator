# Changelog

## 1.2.1 — 2026-12-14

- Windows: reinstalling or upgrading over a running server no longer leaves the
  service stopped (the new server was started before the old one had released
  its port), and `install` no longer reports a stopped service as active.
- Dependencies updated; `chrono` (unmaintained, RUSTSEC-2026-0543) is gone, now
  that `rmcp` 3.14 makes it optional.

## 1.2.0 — 2026-12-10

- Windows 10/11 (x86_64), experimental: Claude Code / Claude Desktop sessions
  woken through their named pipe, Codex through its daemon's AF_UNIX socket;
  install in `%LOCALAPPDATA%\Programs\agent_defibrillator` (added to the user
  PATH), server started at logon by a scheduled task (no administrator
  rights), configuration in `%APPDATA%\agent_defibrillator`; release zip.
  Tested in a Windows VM.
- Claude Code caller recognized from its process on Windows too.
- Resume commands run without a console window on Windows; `.cmd` / `.bat`
  scripts are refused (they would go through `cmd.exe`).
- CI on Windows (clippy and tests).

## 1.1.0 — 2026-12-10

- The server recognizes the calling agent session: the Codex thread named in
  each request (`_meta.threadId`, Codex 0.160 and later), or the Claude Code
  session found from its process (Linux and macOS: the local connection, or
  the parent of a stdio server). `from` is no longer needed, so an agent no
  longer loses its identity when it compacts its context. Otherwise, the
  secret still works and the error says to register again. A recognized
  caller can only register for its own session and directory.
- macOS (Apple Silicon), experimental: launchd user agent, configuration in
  `~/Library/Application Support/agent_defibrillator`, release binary. Install
  and waking between Codex and Claude Desktop tested in a macOS VM.
- The resume fallback finds the `claude` bundled with Claude Desktop when it is
  not in `PATH` (on macOS, inside `claude.app`).
- CI on Linux and macOS, with an end-to-end install in a throwaway HOME.

## 1.0.0 — 2026-12-07

First release, Linux only.

- MCP server (stdio, or local streamable HTTP with a Bearer token) that wakes
  another agent's session without passing it any content.
- Wake channels: open Claude Code / Claude Desktop sessions (local peer
  messaging), Codex threads (`codex app-server` daemon), and a configurable
  resume command as fallback.
- Self registration (`session_register`): an agent declares its own running
  session and gets a private secret, used as `from` and for its own settings.
- Per session IN / OUT flags, at most one wake every 30 s per session, no
  self-wake, quick failure report.
- Linux x86_64 binary attached to each GitHub release (see `RELEASING.md`); `./install.sh` from the
  sources. `install`: user systemd service, token, Claude Code / Claude Desktop and
  Codex declarations (with backups); `defib uninstall`.
- `defib` command line for manual fixes and tests (`defib --help`).
- `pulse/wakeBack` (`NO`, `YES`, `ONLY_ASK_OR_USER` by default): whether a woken
  agent may wake its caller back, told in the wake message.
- `defib version`: software version, git tag and commit of the build.
- ChatGPT Desktop is not supported yet
  ([openai/codex#54683](https://github.com/openai/codex/issues/54683)).
