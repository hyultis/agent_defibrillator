//! Who calls: the agent session behind an MCP request, recognized by its process
//! instead of a secret it would have to keep in its context (lost on compaction).
//!
//! HTTP: the loopback TCP connection leads to the process owning its client end;
//! stdio: the parent process. From that process (or one of its parents), the session
//! is read from what the agent application itself publishes:
//! - Claude Code: `~/.claude/sessions/<pid>.json` (session id, directory);
//! - Codex: the rollout file `rollout-…-<thread id>.jsonl` the process keeps open
//!   (only when it holds a single one: a daemon serving several threads stays
//!   anonymous).
//!
//! Linux only for now (`/proc`); elsewhere nothing is recognized and the caller
//! proves itself with its secret.

use std::net::SocketAddr;

use crate::channel::Channel;

/// Parents walked up from the calling process to find the agent session.
#[cfg(target_os = "linux")]
const ANCESTORS_MAX: usize = 4;

/// An agent session recognized from the calling process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identified
{
	/// Wake channel of the application owning the session.
	pub channel: Channel,
	pub sessionId: String,
	pub cwd: String,
	/// Process the session was read from (for the traces only: never stored).
	pub pid: u32,
}

/// The session behind an HTTP request from `peer` to the local `serverPort`.
pub fn http_identify(peer: SocketAddr, serverPort: u16) -> Option<Identified>
{
	if !peer.ip().is_loopback()
	{
		return None;
	}
	return pid_fromConnection(peer, serverPort).and_then(session_fromProcess);
}

/// The session behind a stdio server: the process that started it.
pub fn stdio_identify() -> Option<Identified>
{
	#[cfg(unix)]
	{
		return session_fromProcess(std::os::unix::process::parent_id());
	}
	#[cfg(not(unix))]
	{
		return None;
	}
}

/// The process (or the closest parent) that is an agent session.
#[cfg(target_os = "linux")]
fn session_fromProcess(pid: u32) -> Option<Identified>
{
	let claude = crate::channel::claude_peer::ClaudeLiveSession::all_get();
	let mut current = pid;
	for _ in 0..=ANCESTORS_MAX
	{
		if let Some(session) = claude.iter().find(|session| session.pid == current)
		{
			return Some(Identified {
				channel: Channel::ClaudePeer,
				sessionId: session.sessionId.clone(),
				cwd: session.cwd.clone(),
				pid: current,
			});
		}
		if let Some((sessionId, cwd)) = codexThread_fromProcess(current)
		{
			return Some(Identified {
				channel: Channel::CodexAppServer,
				sessionId,
				cwd,
				pid: current,
			});
		}
		current = parent_get(current)?;
		if current <= 1
		{
			return None;
		}
	}
	return None;
}

#[cfg(not(target_os = "linux"))]
fn session_fromProcess(_pid: u32) -> Option<Identified>
{
	return None;
}

/// The Codex thread whose rollout the process keeps open, when it holds exactly one.
#[cfg(target_os = "linux")]
fn codexThread_fromProcess(pid: u32) -> Option<(String, String)>
{
	let mut threads: Vec<(String, String)> = std::fs::read_dir(format!("/proc/{}/fd", pid))
		.ok()?
		.flatten()
		.filter_map(|fd| std::fs::read_link(fd.path()).ok())
		.filter(|target| {
			target
				.file_name()
				.and_then(|name| name.to_str())
				.is_some_and(|name| name.starts_with("rollout-") && name.ends_with(".jsonl"))
		})
		.filter_map(|target| crate::channel::codex_thread::rollout_thread(&target))
		.collect();
	threads.sort();
	threads.dedup();
	return match threads.len()
	{
		1 => threads.pop(),
		_ => None,
	};
}

/// Parent pid (field 4 of `/proc/<pid>/stat`, after the command name in parentheses).
#[cfg(target_os = "linux")]
fn parent_get(pid: u32) -> Option<u32>
{
	let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?;
	let (_, rest) = stat.rsplit_once(')')?;
	return rest.split_whitespace().nth(1)?.parse().ok();
}

/// Pid of the process owning the client end `peer` of a connection to `serverPort`.
#[cfg(target_os = "linux")]
fn pid_fromConnection(peer: SocketAddr, serverPort: u16) -> Option<u32>
{
	let inode = ["/proc/net/tcp", "/proc/net/tcp6"]
		.iter()
		.find_map(|table| inode_find(table, peer.port(), serverPort))?;
	let target = format!("socket:[{}]", inode);
	for entry in std::fs::read_dir("/proc").ok()?.flatten()
	{
		let Some(pid) = entry
			.file_name()
			.to_str()
			.and_then(|name| name.parse::<u32>().ok())
		else
		{
			continue;
		};
		// processes of other users are not readable: skipped
		let Ok(fds) = std::fs::read_dir(entry.path().join("fd"))
		else
		{
			continue;
		};
		if fds.flatten().any(|fd| {
			std::fs::read_link(fd.path()).is_ok_and(|link| link.as_os_str() == target.as_str())
		})
		{
			return Some(pid);
		}
	}
	return None;
}

#[cfg(not(target_os = "linux"))]
fn pid_fromConnection(_peer: SocketAddr, _serverPort: u16) -> Option<u32>
{
	return None;
}

/// Inode of the loopback socket whose local port is `peerPort` and remote port
/// `serverPort` (the client end of the connection).
#[cfg(target_os = "linux")]
fn inode_find(table: &str, peerPort: u16, serverPort: u16) -> Option<u64>
{
	let text = std::fs::read_to_string(table).ok()?;
	return text.lines().skip(1).find_map(|line| {
		let fields: Vec<&str> = line.split_whitespace().collect();
		if fields.len() < 10
		{
			return None;
		}
		let (localAddress, localPort) = endpoint_split(fields[1])?;
		let (_, remotePort) = endpoint_split(fields[2])?;
		if localPort != peerPort || remotePort != serverPort || !address_isLoopback(localAddress)
		{
			return None;
		}
		return fields[9].parse().ok();
	});
}

/// `0100007F:DFFF` → (`0100007F`, port).
#[cfg(target_os = "linux")]
fn endpoint_split(endpoint: &str) -> Option<(&str, u16)>
{
	let (address, port) = endpoint.rsplit_once(':')?;
	return Some((address, u16::from_str_radix(port, 16).ok()?));
}

/// 127.0.0.0/8 (first byte last in `/proc` order), `::1`, or IPv4-mapped loopback.
#[cfg(target_os = "linux")]
fn address_isLoopback(address: &str) -> bool
{
	return match address.len()
	{
		8 => address.ends_with("7F"),
		32 => address == "00000000000000000000000001000000" || address.ends_with("7F"),
		_ => false,
	};
}

#[cfg(all(test, target_os = "linux"))]
mod tests
{
	use super::*;

	#[test]
	fn proc_net_endpoints_are_read()
	{
		assert_eq!(endpoint_split("0100007F:223E"), Some(("0100007F", 8766)));
		assert!(address_isLoopback("0100007F"));
		assert!(address_isLoopback("0000000000000000FFFF00000100007F"));
		assert!(!address_isLoopback("0101A8C0"));
	}

	#[test]
	fn own_connection_leads_to_own_process()
	{
		let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
		let server = listener.local_addr().expect("addr");
		let client = std::net::TcpStream::connect(server).expect("connect");
		let peer = client.local_addr().expect("peer");
		assert_eq!(pid_fromConnection(peer, server.port()), Some(std::process::id()));
	}
}
