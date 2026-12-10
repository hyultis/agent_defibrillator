//! Wakes an open Claude Code session (CLI or Claude Desktop) through its local
//! messaging socket, the same channel Claude Code sessions use between themselves.
//!
//! Each running session publishes `<claude dir>/sessions/<pid>.json` (session id,
//! cwd, status, `messagingSocketPath`, `peerProtocol`) and a 0600 key file
//! `<pid>.<sha256(socket)>.key` holding a `peerToken`. A message is two JSON lines:
//! `{"type":"auth","token":…}` then `{"type":"user","message":{"content":…},"session_id":…}`.
//! The receiving session wraps it as a message from another Claude session.
//! Undocumented protocol (observed on Claude Code 2.1.x, `peerProtocol` 1).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

const PEER_PROTOCOL: u64 = 1;
/// Largest session record or key file read (they are a few hundred bytes).
const RECORD_MAX: u64 = 64 * 1024;
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
const STATUS_POLL: Duration = Duration::from_secs(1);
const ACK_POLL: Duration = Duration::from_millis(250);

/// A running Claude Code session, read from its registry record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeLiveSession
{
	pub pid: u32,
	pub sessionId: String,
	#[serde(default)]
	pub cwd: String,
	#[serde(default)]
	pub name: Option<String>,
	/// `busy` or `idle`.
	#[serde(default)]
	pub status: Option<String>,
	/// `claude-desktop`, `cli`…
	#[serde(default)]
	pub entrypoint: Option<String>,
	/// Process start time; only compared on Linux for now (format elsewhere unknown).
	#[serde(default, skip_serializing)]
	#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
	procStart: Option<String>,
	#[serde(default, skip_serializing)]
	messagingSocketPath: Option<String>,
	#[serde(default, skip_serializing)]
	peerProtocol: Option<u64>,
	#[serde(default, skip_serializing)]
	statusUpdatedAt: Option<f64>,
}

#[derive(Deserialize)]
struct PeerKey
{
	peerToken: String,
}

impl ClaudeLiveSession
{
	/// Open sessions that can receive a message (live process, messaging socket).
	pub fn all_get() -> Vec<ClaudeLiveSession>
	{
		let Some(dir) = sessionsDir_get()
		else
		{
			return Vec::new();
		};
		let Ok(entries) = std::fs::read_dir(&dir)
		else
		{
			return Vec::new();
		};
		let mut sessions: Vec<ClaudeLiveSession> = entries
			.flatten()
			.filter_map(|entry| {
				let name = entry.file_name().into_string().ok()?;
				let pid = name.strip_suffix(".json")?.parse::<u32>().ok()?;
				return Self::record_read(&dir, pid);
			})
			.filter(|session| session.messagingSocketPath.is_some() && session.isAlive())
			.collect();
		sessions.sort_by(|a, b| a.cwd.cmp(&b.cwd).then(a.pid.cmp(&b.pid)));
		return sessions;
	}

	/// The open session with this id, if any.
	pub fn find(sessionId: &str) -> Option<ClaudeLiveSession>
	{
		return Self::all_get()
			.into_iter()
			.find(|session| session.sessionId == sessionId);
	}

	fn record_read(dir: &Path, pid: u32) -> Option<ClaudeLiveSession>
	{
		let text = super::text_readBounded(&dir.join(format!("{}.json", pid)), RECORD_MAX)?;
		let session: ClaudeLiveSession = serde_json::from_str(&text).ok()?;
		return (session.pid == pid).then_some(session);
	}

	/// Same process still running (pid not recycled): compares the recorded start time
	/// with field 22 of `/proc/<pid>/stat`.
	#[cfg(target_os = "linux")]
	fn isAlive(&self) -> bool
	{
		let Some(recorded) = &self.procStart
		else
		{
			return Path::new(&format!("/proc/{}", self.pid)).exists();
		};
		let Ok(stat) = std::fs::read_to_string(format!("/proc/{}/stat", self.pid))
		else
		{
			return false;
		};
		// the command name (field 2) may contain spaces: fields after the last ')' start at field 3
		let Some((_, rest)) = stat.rsplit_once(')')
		else
		{
			return false;
		};
		return rest.split_whitespace().nth(19) == Some(recorded.as_str());
	}

	/// A process with this pid is running (`ps`, no `/proc`). The recorded start time is
	/// not compared yet: its format outside Linux is still to be observed. A recycled
	/// pid is caught later anyway: its socket no longer accepts connections.
	#[cfg(target_os = "macos")]
	fn isAlive(&self) -> bool
	{
		return std::process::Command::new("ps")
			.args(["-p", &self.pid.to_string(), "-o", "pid="])
			.stdin(std::process::Stdio::null())
			.stderr(std::process::Stdio::null())
			.output()
			.is_ok_and(|output| {
				output.status.success() && !String::from_utf8_lossy(&output.stdout).trim().is_empty()
			});
	}

	/// Same process still running (pid not recycled): its creation time, as a
	/// FILETIME, compared with the recorded `procStart` (observed format).
	#[cfg(windows)]
	fn isAlive(&self) -> bool
	{
		use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, STILL_ACTIVE};
		use windows_sys::Win32::System::Threading::{
			GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
		};
		let empty = FILETIME {
			dwLowDateTime: 0,
			dwHighDateTime: 0,
		};
		let (mut creation, mut exit, mut kernel, mut user) = (empty, empty, empty, empty);
		let mut code = 0u32;
		// SAFETY: a handle opened here, checked, read through out pointers to locals,
		// then closed
		let (running, timesRead) = unsafe {
			let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, self.pid);
			if handle.is_null()
			{
				return false;
			}
			let running =
				GetExitCodeProcess(handle, &mut code) != 0 && code == STILL_ACTIVE as u32;
			let timesRead =
				GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) != 0;
			CloseHandle(handle);
			(running, timesRead)
		};
		if !running
		{
			return false;
		}
		let Some(recorded) = self.procStart.as_deref().and_then(|text| text.parse::<u64>().ok())
		else
		{
			return true;
		};
		if !timesRead
		{
			return false;
		}
		let started = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
		// FILETIME counts 100 ns: one second of tolerance
		return started.abs_diff(recorded) <= 10_000_000;
	}

	/// Sends `message` as a peer message; the session processes it as soon as it is idle.
	pub async fn wake(&self, message: &str) -> Result<(), String>
	{
		if self.peerProtocol != Some(PEER_PROTOCOL)
		{
			return Err(format!(
				"session Claude pid {} : protocole de messagerie {:?} non pris en charge (attendu {})",
				self.pid, self.peerProtocol, PEER_PROTOCOL
			));
		}
		let socketPath = self
			.messagingSocketPath
			.as_deref()
			.ok_or_else(|| format!("session Claude pid {} sans socket de messagerie", self.pid))?;

		let mut payload = String::new();
		if let Some(token) = self.peerToken_get()
		{
			payload.push_str(&serde_json::json!({ "type": "auth", "token": token }).to_string());
			payload.push('\n');
		}
		let line = serde_json::json!({
			"type": "user",
			"message": { "content": message },
			"session_id": self.sessionId,
			"from": "agent_defibrillator",
			"priority": "next",
		});
		payload.push_str(&line.to_string());
		payload.push('\n');

		return match tokio::time::timeout(SEND_TIMEOUT, socket_send(socketPath, payload.as_bytes())).await
		{
			Ok(Ok(())) => Ok(()),
			Ok(Err(err)) => Err(format!("envoi sur {} impossible : {}", socketPath, err)),
			Err(_) => Err(format!("envoi sur {} : délai dépassé", socketPath)),
		};
	}

	/// Token of `<pid>.<64 hex>.key` next to the record. Without it the message is sent
	/// unauthenticated, which Claude Code accepts on Linux and macOS.
	fn peerToken_get(&self) -> Option<String>
	{
		let dir = sessionsDir_get()?;
		let prefix = format!("{}.", self.pid);
		for entry in std::fs::read_dir(&dir).ok()?.flatten()
		{
			let Ok(name) = entry.file_name().into_string()
			else
			{
				continue;
			};
			let Some(hash) = name
				.strip_prefix(&prefix)
				.and_then(|rest| rest.strip_suffix(".key"))
			else
			{
				continue;
			};
			if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit())
			{
				continue;
			}
			let key: PeerKey =
				serde_json::from_str(&super::text_readBounded(&entry.path(), RECORD_MAX)?).ok()?;
			let valid =
				key.peerToken.len() == 32 && key.peerToken.chars().all(|c| c.is_ascii_hexdigit());
			return valid.then_some(key.peerToken);
		}
		return None;
	}

	/// The socket never answers: a refused message (bad token, unknown protocol) looks
	/// like a success. An idle session that takes the message starts a turn, so its
	/// record turns `busy` after `sinceMs` (unix milliseconds): waits for that, at most
	/// `limit`. False: no reaction seen.
	pub async fn wakeAck_wait(&self, sinceMs: f64, limit: Duration) -> bool
	{
		let Some(dir) = sessionsDir_get()
		else
		{
			return false;
		};
		let deadline = tokio::time::Instant::now() + limit;
		while tokio::time::Instant::now() < deadline
		{
			tokio::time::sleep(ACK_POLL).await;
			let reacted = Self::record_read(&dir, self.pid).is_some_and(|current| {
				current.sessionId == self.sessionId
					&& current.status.as_deref() == Some("busy")
					&& current.statusUpdatedAt.is_some_and(|at| at >= sinceMs)
			});
			if reacted
			{
				return true;
			}
		}
		return false;
	}

	/// Waits until the session reports `idle` after `sinceMs` (unix milliseconds), i.e.
	/// its turn triggered by the wake ended. No output: this channel does not carry the answer.
	pub async fn turnEnd_wait(&self, sinceMs: f64) -> Result<(), String>
	{
		let dir = sessionsDir_get().ok_or("dossier des sessions Claude introuvable")?;
		loop
		{
			tokio::time::sleep(STATUS_POLL).await;
			let Some(current) = Self::record_read(&dir, self.pid)
				.filter(|current| current.sessionId == self.sessionId && current.isAlive())
			else
			{
				return Err(format!("la session Claude pid {} s'est fermée", self.pid));
			};
			let idleSince = current.status.as_deref() == Some("idle")
				&& current.statusUpdatedAt.is_some_and(|at| at > sinceMs);
			if idleSince
			{
				return Ok(());
			}
		}
	}
}

/// Writes `payload` to the session's messaging socket, then closes it.
#[cfg(unix)]
async fn socket_send(path: &str, payload: &[u8]) -> std::io::Result<()>
{
	use tokio::io::AsyncWriteExt;
	let mut stream = tokio::net::UnixStream::connect(path).await?;
	stream.write_all(payload).await?;
	stream.shutdown().await?;
	return Ok(());
}

/// Writes `payload` to the session's messaging pipe (`\\.\pipe\LOCAL\cc-msg-…`,
/// observed in a Windows VM), then closes it. A busy pipe is retried briefly.
#[cfg(windows)]
async fn socket_send(path: &str, payload: &[u8]) -> std::io::Result<()>
{
	use tokio::io::AsyncWriteExt;
	use tokio::net::windows::named_pipe::ClientOptions;
	// only a named pipe: the path comes from a file, never open anything else
	if !path.starts_with(r"\\.\pipe\")
	{
		return Err(std::io::Error::new(
			std::io::ErrorKind::InvalidInput,
			"chemin de messagerie qui n'est pas un pipe nommé",
		));
	}
	const ERROR_PIPE_BUSY: i32 = 231;
	let mut attempt = 0;
	let mut pipe = loop
	{
		match ClientOptions::new().read(false).open(path)
		{
			Ok(pipe) => break pipe,
			Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < 20 =>
			{
				attempt += 1;
				tokio::time::sleep(std::time::Duration::from_millis(50)).await;
			}
			Err(err) => return Err(err),
		}
	};
	pipe.write_all(payload).await?;
	pipe.flush().await?;
	return Ok(());
}

/// `$CLAUDE_CONFIG_DIR/sessions`, or `~/.claude/sessions`.
fn sessionsDir_get() -> Option<PathBuf>
{
	if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|value| !value.is_empty())
	{
		return Some(PathBuf::from(dir).join("sessions"));
	}
	return Some(crate::args::home_get()?.join(".claude").join("sessions"));
}
