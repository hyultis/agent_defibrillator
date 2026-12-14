//! Windows service: a scheduled task of the user, started at logon and restarted
//! after a failure, without administrator rights. The server detaches from its
//! console window (`--background`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Task name, also the name shown in messages.
pub const NAME: &str = "agent_defibrillator";

/// `%LOCALAPPDATA%\Programs\agent_defibrillator`: binaries and task definition.
pub fn programDir_get(home: &Path) -> PathBuf
{
	let local = std::env::var_os("LOCALAPPDATA")
		.filter(|value| !value.is_empty())
		.map(PathBuf::from)
		.unwrap_or_else(|| home.join("AppData").join("Local"));
	return local.join("Programs").join("agent_defibrillator");
}

pub fn file_get(home: &Path) -> PathBuf
{
	return programDir_get(home).join("agent_defibrillator-task.xml");
}

/// The task inherits the user's environment: PATH is not written in it.
pub fn pathEntry_isValid(_entry: &str) -> bool
{
	return false;
}

pub fn content_get(binary: &Path, configDir: &Path, port: u16, _path: &str) -> String
{
	let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME"))
	{
		(Ok(domain), Ok(name)) if !domain.is_empty() => format!("{}\\{}", domain, name),
		(_, Ok(name)) => name,
		_ => String::new(),
	};
	// the binary itself, detached from its console window (`--background`): the task
	// then stops the server itself
	let arguments = format!(
		"--background --config-dir \"{}\" --http 127.0.0.1:{}",
		configDir.display(),
		port
	);
	return format!(
		r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
	<RegistrationInfo>
		<Description>agent_defibrillator : réveil de sessions d'agent (MCP HTTP local)</Description>
	</RegistrationInfo>
	<Triggers>
		<LogonTrigger>
			<Enabled>true</Enabled>
			<UserId>{user}</UserId>
		</LogonTrigger>
	</Triggers>
	<Principals>
		<Principal id="Author">
			<UserId>{user}</UserId>
			<LogonType>InteractiveToken</LogonType>
			<RunLevel>LeastPrivilege</RunLevel>
		</Principal>
	</Principals>
	<Settings>
		<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
		<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
		<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
		<StartWhenAvailable>true</StartWhenAvailable>
		<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
		<RestartOnFailure>
			<Interval>PT1M</Interval>
			<Count>999</Count>
		</RestartOnFailure>
		<IdleSettings>
			<StopOnIdleEnd>false</StopOnIdleEnd>
			<RestartOnIdle>false</RestartOnIdle>
		</IdleSettings>
		<Hidden>true</Hidden>
	</Settings>
	<Actions Context="Author">
		<Exec>
			<Command>{command}</Command>
			<Arguments>{arguments}</Arguments>
		</Exec>
	</Actions>
</Task>
"#,
		user = xml_escape(&user),
		command = xml_escape(&binary.display().to_string()),
		arguments = xml_escape(&arguments),
	);
}

/// (Re)registers the task from its definition, then starts it. A running server
/// (previous install) is stopped first, so the port is free.
pub fn start(file: &Path, port: u16) -> Result<(), String>
{
	let _ = schtasks(&["/End", "/TN", NAME]);
	// `/End` returns before the previous server has exited: started too early, the
	// new one finds the port taken, stops on error and the task does not restart it
	portFree_wait(port)?;
	// schtasks reads task XML as UTF-16: a converted copy next to the definition
	let definition = std::fs::read_to_string(file)
		.map_err(|err| format!("lecture de {} impossible : {}", file.display(), err))?;
	let utf16 = file.with_extension("utf16.xml");
	let mut bytes = vec![0xFF, 0xFE];
	bytes.extend(definition.encode_utf16().flat_map(u16::to_le_bytes));
	std::fs::write(&utf16, bytes)
		.map_err(|err| format!("écriture de {} impossible : {}", utf16.display(), err))?;
	let created = schtasks(&[
		"/Create",
		"/TN",
		NAME,
		"/XML",
		&utf16.display().to_string(),
		"/F",
	]);
	let _ = std::fs::remove_file(&utf16);
	created?;
	return schtasks(&["/Run", "/TN", NAME]);
}

/// Waits (10 s at most) until nothing listens on the local service port.
fn portFree_wait(port: u16) -> Result<(), String>
{
	for _ in 0..50
	{
		if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
		{
			return Ok(());
		}
		std::thread::sleep(std::time::Duration::from_millis(200));
	}
	return Err(format!(
		"le port {} reste occupé après l'arrêt de la tâche {} (un autre agent_defibrillator lancé à la main ?)",
		port, NAME
	));
}

/// Stops and deletes the task, then removes its definition.
pub fn remove(file: &Path) -> Result<(), String>
{
	let _ = schtasks(&["/End", "/TN", NAME]);
	if isRegistered()
	{
		schtasks(&["/Delete", "/TN", NAME, "/F"])?;
	}
	return match std::fs::remove_file(file)
	{
		Ok(()) => Ok(()),
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
		Err(err) => Err(format!(
			"suppression de {} impossible : {}",
			file.display(),
			err
		)),
	};
}

/// Task registered and a server process running (the task status is localized:
/// not parsed). The process running `install` has the same image name: not counted.
pub fn isActive() -> bool
{
	if !isRegistered()
	{
		return false;
	}
	let image = format!("{}.exe", NAME);
	return Command::new("tasklist")
		.args([
			"/FI",
			&format!("IMAGENAME eq {}", image),
			"/FO",
			"CSV",
			"/NH",
		])
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.is_ok_and(|output| {
			let own = format!("\"{}\"", std::process::id());
			output.status.success()
				&& String::from_utf8_lossy(&output.stdout)
					.lines()
					.map(|line| line.split(',').collect::<Vec<_>>())
					// CSV row: "image","pid",…
					.any(|fields| {
						fields.len() > 1
							&& fields[0].eq_ignore_ascii_case(&format!("\"{}\"", image))
							&& fields[1] != own
					})
		});
}

/// Command that shows the task state and its last result.
pub fn statusHint() -> String
{
	return format!("schtasks /Query /TN {} /V /FO LIST", NAME);
}

fn isRegistered() -> bool
{
	return Command::new("schtasks")
		.args(["/Query", "/TN", NAME])
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.is_ok_and(|status| status.success());
}

fn schtasks(args: &[&str]) -> Result<(), String>
{
	let output = Command::new("schtasks")
		.args(args)
		.stdin(Stdio::null())
		.output()
		.map_err(|err| format!("schtasks introuvable : {}", err))?;
	if !output.status.success()
	{
		return Err(format!(
			"schtasks {} : {}",
			args.join(" "),
			String::from_utf8_lossy(&output.stderr).trim()
		));
	}
	return Ok(());
}

fn xml_escape(text: &str) -> String
{
	return text
		.replace('&', "&amp;")
		.replace('<', "&lt;")
		.replace('>', "&gt;")
		.replace('"', "&quot;");
}

/// Adds `dir` to the user's PATH (`HKCU\Environment`), unless already there.
/// `Ok(true)` when added. Running programs keep their PATH: new terminals see it.
pub fn userPath_add(dir: &Path) -> Result<bool, String>
{
	let entry = dir.display().to_string();
	let (current, kind) = userPath_read()?;
	if current
		.split(';')
		.any(|existing| pathEntry_same(existing, &entry))
	{
		return Ok(false);
	}
	let updated = if current.trim().is_empty()
	{
		entry
	}
	else
	{
		format!("{};{}", current.trim_end_matches(';'), entry)
	};
	userPath_write(&updated, kind)?;
	return Ok(true);
}

/// Removes `dir` from the user's PATH. `Ok(true)` when it was there.
pub fn userPath_remove(dir: &Path) -> Result<bool, String>
{
	let entry = dir.display().to_string();
	let (current, kind) = userPath_read()?;
	let kept: Vec<&str> = current
		.split(';')
		.filter(|existing| !pathEntry_same(existing, &entry))
		.collect();
	let updated = kept.join(";");
	if updated == current
	{
		return Ok(false);
	}
	userPath_write(&updated, kind)?;
	return Ok(true);
}

/// Same PATH entry: case and trailing separators ignored.
fn pathEntry_same(a: &str, b: &str) -> bool
{
	let clean = |text: &str| text.trim().trim_end_matches(['\\', '/']).to_lowercase();
	return !a.trim().is_empty() && clean(a) == clean(b);
}

fn wide(text: &str) -> Vec<u16>
{
	return text.encode_utf16().chain(std::iter::once(0)).collect();
}

/// Raw user PATH (variables not expanded) and its registry type; empty if unset.
fn userPath_read() -> Result<(String, u32), String>
{
	use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
	use windows_sys::Win32::System::Registry::{
		HKEY, HKEY_CURRENT_USER, KEY_READ, REG_EXPAND_SZ, RegCloseKey, RegOpenKeyExW,
		RegQueryValueExW,
	};
	let subkey = wide("Environment");
	let name = wide("Path");
	let mut key: HKEY = std::ptr::null_mut();
	// SAFETY: null-terminated UTF-16 strings, out pointers to locals, key closed
	unsafe {
		if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS
		{
			return Err("lecture du PATH utilisateur impossible".to_string());
		}
		let mut kind = 0u32;
		let mut size = 0u32;
		let status = RegQueryValueExW(
			key,
			name.as_ptr(),
			std::ptr::null(),
			&mut kind,
			std::ptr::null_mut(),
			&mut size,
		);
		if status == ERROR_FILE_NOT_FOUND
		{
			RegCloseKey(key);
			return Ok((String::new(), REG_EXPAND_SZ));
		}
		let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
		let mut bytes = (buffer.len() * 2) as u32;
		let status = RegQueryValueExW(
			key,
			name.as_ptr(),
			std::ptr::null(),
			&mut kind,
			buffer.as_mut_ptr().cast(),
			&mut bytes,
		);
		RegCloseKey(key);
		if status != ERROR_SUCCESS
		{
			return Err("lecture du PATH utilisateur impossible".to_string());
		}
		buffer.truncate(bytes as usize / 2);
		while buffer.last() == Some(&0)
		{
			buffer.pop();
		}
		return Ok((String::from_utf16_lossy(&buffer), kind));
	}
}

/// Writes the user PATH with its type, then tells running programs (Explorer) that
/// the environment changed.
fn userPath_write(value: &str, kind: u32) -> Result<(), String>
{
	use windows_sys::Win32::Foundation::ERROR_SUCCESS;
	use windows_sys::Win32::System::Registry::{
		HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, RegCloseKey, RegOpenKeyExW, RegSetValueExW,
	};
	use windows_sys::Win32::UI::WindowsAndMessaging::{
		HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
	};
	let subkey = wide("Environment");
	let name = wide("Path");
	let data = wide(value);
	let mut key: HKEY = std::ptr::null_mut();
	// SAFETY: null-terminated UTF-16 strings, sizes in bytes of the buffers passed,
	// key closed
	unsafe {
		if RegOpenKeyExW(
			HKEY_CURRENT_USER,
			subkey.as_ptr(),
			0,
			KEY_SET_VALUE,
			&mut key,
		) != ERROR_SUCCESS
		{
			return Err("écriture du PATH utilisateur impossible".to_string());
		}
		let status = RegSetValueExW(
			key,
			name.as_ptr(),
			0,
			kind,
			data.as_ptr().cast(),
			(data.len() * 2) as u32,
		);
		RegCloseKey(key);
		if status != ERROR_SUCCESS
		{
			return Err("écriture du PATH utilisateur impossible".to_string());
		}
		let environment = wide("Environment");
		let mut result = 0usize;
		SendMessageTimeoutW(
			HWND_BROADCAST,
			WM_SETTINGCHANGE,
			0,
			environment.as_ptr() as isize,
			SMTO_ABORTIFHUNG,
			5000,
			&mut result,
		);
	}
	return Ok(());
}
