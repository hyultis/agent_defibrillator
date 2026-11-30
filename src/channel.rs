pub mod claude_peer;
pub mod codex_app_server;

use rmcp::schemars;
use serde::{Deserialize, Serialize};

/// How a session of an application is woken.
#[derive(
	Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum Channel
{
	/// Run `command` + `args` (ex. `claude --resume … -p …`).
	#[default]
	Command,
	/// Open Claude Code session (CLI or Claude Desktop): message on its local
	/// messaging socket. Falls back to `command` + `args` when the session is not open.
	ClaudePeer,
	/// Codex app-server daemon (local control socket): `thread/resume` + `turn/start`.
	/// Falls back to `command` + `args` when the daemon is not running.
	CodexAppServer,
}
