//! Who calls: the agent session behind an MCP request, recognized by its process
//! instead of a secret it would have to keep in its context (lost on compaction).
//!
//! - Codex (0.160 and later) names the calling thread in each tool call
//!   (`_meta.threadId`), even when one app-server daemon serves several threads; its
//!   rollout file gives the directory. Any OS.
//! - Claude Code sends nothing of the kind: the process is found instead (HTTP: the
//!   loopback TCP connection leads to the process owning its client end; stdio: the
//!   parent process), then the session in `~/.claude/sessions/<pid>.json`. Linux
//!   (`/proc`) and macOS (`lsof`, `ps`); not Windows yet.
//!
//! Otherwise nothing is recognized and the caller proves itself with its secret.

use std::net::SocketAddr;

use crate::channel::Channel;

/// Parents walked up from the calling process to find the agent session.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
const ANCESTORS_MAX: usize = 4;

/// An agent session recognized from the calling process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identified
{
	/// Wake channel of the application owning the session.
	pub channel: Channel,
	pub sessionId: String,
	pub cwd: String,
	/// How it was recognized, for the traces only (never stored).
	pub source: String,
}

/// The Codex thread named by the client in the request `_meta` (`threadId`).
pub fn codex_identify(threadId: &str) -> Option<Identified>
{
	if threadId.len() != 36 || !threadId.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
	{
		return None;
	}
	let (root, cwd) = crate::channel::codex_thread::thread_root(threadId)?;
	let source = match root == threadId
	{
		true => "thread Codex".to_string(),
		false => format!("sous-agent {} du thread Codex", threadId),
	};
	return Some(Identified {
		channel: Channel::CodexAppServer,
		sessionId: root,
		cwd,
		source,
	});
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
	#[cfg(windows)]
	{
		return parent_get(std::process::id()).and_then(session_fromProcess);
	}
}

/// The process (or the closest parent) that is an agent session.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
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
				source: format!("processus {}", current),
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

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn session_fromProcess(_pid: u32) -> Option<Identified>
{
	return None;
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

/// Pid of the process owning the client end `peer` of a connection to `serverPort`:
/// `lsof` lists both ends of the connection, the client one is kept.
#[cfg(target_os = "macos")]
fn pid_fromConnection(peer: SocketAddr, serverPort: u16) -> Option<u32>
{
	let output = std::process::Command::new("/usr/sbin/lsof")
		.args(["-nP", "-sTCP:ESTABLISHED", "-Fpn"])
		.arg(format!("-iTCP:{}", peer.port()))
		.stdin(std::process::Stdio::null())
		.stderr(std::process::Stdio::null())
		.output()
		.ok()?;
	return lsof_clientFind(
		&String::from_utf8_lossy(&output.stdout),
		peer.port(),
		serverPort,
	);
}

/// Pid of the process owning the client end `peer` of a loopback IPv4 connection to
/// `serverPort`, from the TCP table with owners (`GetExtendedTcpTable`).
#[cfg(windows)]
fn pid_fromConnection(peer: SocketAddr, serverPort: u16) -> Option<u32>
{
	use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
	use windows_sys::Win32::NetworkManagement::IpHelper::{
		GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
	};
	use windows_sys::Win32::Networking::WinSock::AF_INET;
	if !peer.ip().is_loopback() || !peer.is_ipv4()
	{
		return None;
	}
	let mut size = 0u32;
	let mut buffer: Vec<u32> = Vec::new();
	// the table may grow between the size query and the read: a few attempts
	for _ in 0..4
	{
		// SAFETY: `buffer` holds `size` bytes (u32 aligned, as the table)
		let status = unsafe {
			GetExtendedTcpTable(
				buffer.as_mut_ptr().cast(),
				&mut size,
				0,
				u32::from(AF_INET),
				TCP_TABLE_OWNER_PID_CONNECTIONS,
				0,
			)
		};
		if status == NO_ERROR
		{
			break;
		}
		if status != ERROR_INSUFFICIENT_BUFFER
		{
			return None;
		}
		buffer = vec![0u32; (size as usize).div_ceil(4)];
	}
	let count = *buffer.first()? as usize;
	let rowWords = size_of::<MIB_TCPROW_OWNER_PID>() / 4;
	if buffer.len() < 1 + count * rowWords
	{
		return None;
	}
	// SAFETY: `count` rows follow the count, within the buffer (checked above)
	let rows = unsafe {
		std::slice::from_raw_parts(buffer[1..].as_ptr().cast::<MIB_TCPROW_OWNER_PID>(), count)
	};
	let port = |raw: u32| u16::from_be(raw as u16);
	return rows
		.iter()
		.find(|row| {
			port(row.dwLocalPort) == peer.port()
				&& port(row.dwRemotePort) == serverPort
				&& (row.dwLocalAddr & 0xFF) == 127
		})
		.map(|row| row.dwOwningPid);
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn pid_fromConnection(_peer: SocketAddr, _serverPort: u16) -> Option<u32>
{
	return None;
}

/// Parent pid, from a snapshot of the processes (`CreateToolhelp32Snapshot`).
#[cfg(windows)]
fn parent_get(pid: u32) -> Option<u32>
{
	use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
	use windows_sys::Win32::System::Diagnostics::ToolHelp::{
		CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
		TH32CS_SNAPPROCESS,
	};
	// SAFETY: snapshot handle checked then closed; `entry` sized as required
	unsafe {
		let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
		if snapshot == INVALID_HANDLE_VALUE
		{
			return None;
		}
		let mut entry: PROCESSENTRY32W = std::mem::zeroed();
		entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
		let mut parent = None;
		let mut more = Process32FirstW(snapshot, &mut entry) != 0;
		while more
		{
			if entry.th32ProcessID == pid
			{
				parent = Some(entry.th32ParentProcessID);
				break;
			}
			more = Process32NextW(snapshot, &mut entry) != 0;
		}
		CloseHandle(snapshot);
		return parent;
	}
}

/// Parent pid, from `ps`.
#[cfg(target_os = "macos")]
fn parent_get(pid: u32) -> Option<u32>
{
	let output = std::process::Command::new("/bin/ps")
		.args(["-o", "ppid=", "-p"])
		.arg(pid.to_string())
		.stdin(std::process::Stdio::null())
		.stderr(std::process::Stdio::null())
		.output()
		.ok()?;
	return String::from_utf8_lossy(&output.stdout).trim().parse().ok();
}

/// In `lsof -Fpn` output (`p<pid>` then `n<local>-><remote>` lines), the process
/// whose loopback local port is `peerPort` and remote port `serverPort`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn lsof_clientFind(output: &str, peerPort: u16, serverPort: u16) -> Option<u32>
{
	let mut pid = None;
	for line in output.lines()
	{
		if let Some(value) = line.strip_prefix('p')
		{
			pid = value.parse::<u32>().ok();
			continue;
		}
		let Some((local, remote)) = line
			.strip_prefix('n')
			.and_then(|name| name.split_once("->"))
		else
		{
			continue;
		};
		let port_get = |endpoint: &str| {
			endpoint
				.rsplit_once(':')
				.and_then(|(_, port)| port.parse::<u16>().ok())
		};
		let isLoopback = local.starts_with("127.") || local.starts_with("[::1]");
		if isLoopback && port_get(local) == Some(peerPort) && port_get(remote) == Some(serverPort)
		{
			return pid;
		}
	}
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

#[cfg(test)]
mod tests
{
	use super::*;

	#[test]
	#[cfg(target_os = "linux")]
	fn proc_net_endpoints_are_read()
	{
		assert_eq!(endpoint_split("0100007F:223E"), Some(("0100007F", 8766)));
		assert!(address_isLoopback("0100007F"));
		assert!(address_isLoopback("0000000000000000FFFF00000100007F"));
		assert!(!address_isLoopback("0101A8C0"));
	}

	#[test]
	fn lsof_client_end_is_kept()
	{
		let output = "p100\nf9\nn127.0.0.1:8766->127.0.0.1:52000\np200\nf21\nn127.0.0.1:52000->127.0.0.1:8766\n";
		assert_eq!(lsof_clientFind(output, 52000, 8766), Some(200));
		assert_eq!(
			lsof_clientFind("p300\nf4\nn[::1]:52001->[::1]:8766\n", 52001, 8766),
			Some(300)
		);
		assert_eq!(lsof_clientFind(output, 52000, 9999), None);
	}

	#[test]
	#[cfg(any(target_os = "linux", target_os = "macos", windows))]
	fn own_connection_leads_to_own_process()
	{
		let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
		let server = listener.local_addr().expect("addr");
		let client = std::net::TcpStream::connect(server).expect("connect");
		let peer = client.local_addr().expect("peer");
		assert_eq!(
			pid_fromConnection(peer, server.port()),
			Some(std::process::id())
		);
	}
}
