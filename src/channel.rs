pub mod claude_peer;
pub mod codex_app_server;
pub mod codex_thread;

use rmcp::schemars;
use serde::{Deserialize, Serialize};

use crate::channel::claude_peer::ClaudeLiveSession;
use crate::channel::codex_thread::CodexThread;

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

/// A session found on this machine for a channel, that can be declared.
#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredSession
{
	pub sessionId: String,
	pub cwd: String,
	pub name: String,
	/// State shown to the user (ex. `idle, claude-desktop, pid 123`, last update).
	pub detail: String,
}

impl Channel
{
	pub fn name_get(self) -> &'static str
	{
		return match self
		{
			Channel::Command => "command",
			Channel::ClaudePeer => "claude-peer",
			Channel::CodexAppServer => "codex-app-server",
		};
	}

	/// Sessions of this channel present on the machine: open Claude sessions, recent
	/// Codex threads; none for `command`.
	pub fn sessions_discover(self) -> Vec<DiscoveredSession>
	{
		return match self
		{
			Channel::Command => Vec::new(),
			Channel::ClaudePeer => ClaudeLiveSession::all_get()
				.into_iter()
				.map(|live| DiscoveredSession {
					detail: format!(
						"{}, {}, pid {}",
						live.status.as_deref().unwrap_or("?"),
						live.entrypoint.as_deref().unwrap_or("?"),
						live.pid
					),
					name: live.name.unwrap_or_default(),
					sessionId: live.sessionId,
					cwd: live.cwd,
				})
				.collect(),
			Channel::CodexAppServer => CodexThread::recent_get()
				.into_iter()
				.map(|thread| DiscoveredSession {
					detail: format!("mis à jour {}", thread.updatedAt),
					name: thread.name,
					sessionId: thread.id,
					cwd: thread.cwd,
				})
				.collect(),
		};
	}
}
