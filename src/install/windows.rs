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
pub fn start(file: &Path) -> Result<(), String>
{
	let _ = schtasks(&["/End", "/TN", NAME]);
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
/// not parsed).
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
			output.status.success()
				&& String::from_utf8_lossy(&output.stdout)
					.to_ascii_lowercase()
					.contains(&format!("\"{}\"", image))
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
