//! Linux service: systemd user unit `~/.config/systemd/user/agent-defibrillator.service`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Name shown in messages (and given to systemctl).
pub const NAME: &str = "agent-defibrillator.service";

pub fn file_get(home: &Path) -> PathBuf
{
	return home
		.join(".config")
		.join("systemd")
		.join("user")
		.join(NAME);
}

/// PATH entry kept in the unit: absolute, without characters systemd would interpret.
pub fn pathEntry_isValid(entry: &str) -> bool
{
	return entry.starts_with('/') && !entry.contains(['"', '\\', '%', '$', '\n', '\r']);
}

pub fn content_get(binary: &Path, configDir: &Path, port: u16, path: &str) -> String
{
	return format!(
		"[Unit]\nDescription=agent_defibrillator : réveil de sessions d'agent (MCP HTTP local)\nAfter=network.target\n\n[Service]\nType=simple\nExecStart=\"{}\" --config-dir \"{}\" --http 127.0.0.1:{}\nRestart=on-failure\nRestartSec=5\nTimeoutStopSec=10\n# PATH de l'installation : commandes de repli (claude, codex) comme dans le shell\nEnvironment=\"PATH={}\"\n\n[Install]\nWantedBy=default.target\n",
		binary.display(),
		configDir.display(),
		port,
		path
	);
}

/// (Re)starts the service from its freshly written unit file.
pub fn start(_file: &Path, _port: u16) -> Result<(), String>
{
	systemctl(&["daemon-reload"])?;
	systemctl(&["enable", NAME])?;
	return systemctl(&["restart", NAME]);
}

/// Stops and disables the service, then removes its unit file.
pub fn remove(file: &Path) -> Result<(), String>
{
	let _ = systemctl(&["disable", "--now", NAME]);
	std::fs::remove_file(file)
		.map_err(|err| format!("suppression de {} impossible : {}", file.display(), err))?;
	let _ = systemctl(&["daemon-reload"]);
	return Ok(());
}

pub fn isActive() -> bool
{
	return systemctl(&["is-active", "--quiet", NAME]).is_ok();
}

/// Command that shows the service state and its last errors.
pub fn statusHint() -> String
{
	return format!("systemctl --user status {}", NAME);
}

fn systemctl(args: &[&str]) -> Result<(), String>
{
	let output = Command::new("systemctl")
		.arg("--user")
		.args(args)
		.stdin(Stdio::null())
		.output()
		.map_err(|err| format!("systemctl introuvable : {}", err))?;
	if !output.status.success()
	{
		return Err(format!(
			"systemctl --user {} : {}",
			args.join(" "),
			String::from_utf8_lossy(&output.stderr).trim()
		));
	}
	return Ok(());
}
