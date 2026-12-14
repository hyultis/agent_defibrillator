//! macOS service: launchd agent `~/Library/LaunchAgents/<label>.plist`, loaded in the
//! user's GUI domain (`gui/<uid>`), started at login and restarted after a failure.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// launchd label, also the name shown in messages.
pub const NAME: &str = "io.github.hyultis.agent_defibrillator";

pub fn file_get(home: &Path) -> PathBuf
{
	return home
		.join("Library")
		.join("LaunchAgents")
		.join(format!("{}.plist", NAME));
}

/// PATH entry kept in the agent: absolute (XML escaping handles the rest).
pub fn pathEntry_isValid(entry: &str) -> bool
{
	return entry.starts_with('/') && !entry.contains(['\n', '\r']);
}

pub fn content_get(binary: &Path, configDir: &Path, port: u16, path: &str) -> String
{
	let log = configDir.join("traces").join("service.log");
	return format!(
		r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{label}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{binary}</string>
		<string>--config-dir</string>
		<string>{configDir}</string>
		<string>--http</string>
		<string>127.0.0.1:{port}</string>
	</array>
	<key>EnvironmentVariables</key>
	<dict>
		<!-- PATH de l'installation : commandes de repli (claude, codex) comme dans le shell -->
		<key>PATH</key>
		<string>{path}</string>
	</dict>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>ThrottleInterval</key>
	<integer>5</integer>
	<key>ExitTimeOut</key>
	<integer>10</integer>
	<key>ProcessType</key>
	<string>Background</string>
	<key>StandardOutPath</key>
	<string>{log}</string>
	<key>StandardErrorPath</key>
	<string>{log}</string>
</dict>
</plist>
"#,
		label = NAME,
		binary = xml_escape(&binary.display().to_string()),
		configDir = xml_escape(&configDir.display().to_string()),
		port = port,
		path = xml_escape(path),
		log = xml_escape(&log.display().to_string()),
	);
}

/// (Re)loads the agent from its freshly written plist; `RunAtLoad` starts it.
pub fn start(file: &Path, _port: u16) -> Result<(), String>
{
	let domain = domain_get()?;
	// an agent already loaded keeps its old definition: unload it first
	let target = format!("{}/{}", domain, NAME);
	let _ = launchctl(&["bootout", &target]);
	// bootout returns before the agent is gone: bootstrapping meanwhile fails
	// with "5: Input/output error", so wait for it, then retry a few times
	let mut waited = 0;
	while isLoaded(&target) && waited < 100
	{
		std::thread::sleep(std::time::Duration::from_millis(100));
		waited += 1;
	}
	let file = file.display().to_string();
	let mut result = launchctl(&["bootstrap", &domain, &file]);
	for _ in 0..5
	{
		if result.is_ok()
		{
			break;
		}
		std::thread::sleep(std::time::Duration::from_secs(1));
		result = launchctl(&["bootstrap", &domain, &file]);
	}
	return result;
}

/// The agent is still known to launchd (loaded, possibly stopping).
fn isLoaded(target: &str) -> bool
{
	return Command::new("launchctl")
		.args(["print", target])
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.is_ok_and(|status| status.success());
}

/// Unloads (stops) the agent, then removes its plist.
pub fn remove(file: &Path) -> Result<(), String>
{
	if let Ok(domain) = domain_get()
	{
		let _ = launchctl(&["bootout", &format!("{}/{}", domain, NAME)]);
	}
	return std::fs::remove_file(file)
		.map_err(|err| format!("suppression de {} impossible : {}", file.display(), err));
}

pub fn isActive() -> bool
{
	let Ok(domain) = domain_get()
	else
	{
		return false;
	};
	let Ok(output) = Command::new("launchctl")
		.args(["print", &format!("{}/{}", domain, NAME)])
		.stdin(Stdio::null())
		.output()
	else
	{
		return false;
	};
	return output.status.success()
		&& String::from_utf8_lossy(&output.stdout)
			.lines()
			.any(|line| line.trim() == "state = running");
}

/// Command that shows the agent state and its last exit.
pub fn statusHint() -> String
{
	return match domain_get()
	{
		Ok(domain) => format!("launchctl print {}/{}", domain, NAME),
		Err(_) => format!("launchctl list {}", NAME),
	};
}

/// `gui/<uid>`: the domain of the logged-in user, from the owner of `$HOME`.
fn domain_get() -> Result<String, String>
{
	let home = std::env::var_os("HOME").ok_or("HOME n'est pas défini")?;
	let uid = std::fs::metadata(&home)
		.map_err(|err| format!("dossier personnel : {}", err))?
		.uid();
	return Ok(format!("gui/{}", uid));
}

fn launchctl(args: &[&str]) -> Result<(), String>
{
	let output = Command::new("launchctl")
		.args(args)
		.stdin(Stdio::null())
		.output()
		.map_err(|err| format!("launchctl introuvable : {}", err))?;
	if !output.status.success()
	{
		return Err(format!(
			"launchctl {} : {}",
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

#[cfg(test)]
mod tests
{
	use super::*;

	#[test]
	fn plist_escapes_paths_and_keeps_the_port()
	{
		let plist = content_get(
			Path::new("/Users/a&b/.local/bin/agent_defibrillator"),
			Path::new("/Users/a&b/Library/Application Support/agent_defibrillator"),
			8766,
			"/usr/bin:/bin",
		);
		assert!(plist.contains("<string>/Users/a&amp;b/.local/bin/agent_defibrillator</string>"));
		assert!(plist.contains("<string>127.0.0.1:8766</string>"));
		assert!(!plist.contains("a&b"));
	}
}
