//! Windows service: not available yet (jalon 3 of the `windows` plan). The
//! installer stops with a clear message; `install --no-service` works.

use std::path::{Path, PathBuf};

/// Name shown in messages.
pub const NAME: &str = "agent_defibrillator";

pub fn file_get(home: &Path) -> PathBuf
{
	return home
		.join("AppData")
		.join("Roaming")
		.join("agent_defibrillator")
		.join("service.txt");
}

pub fn pathEntry_isValid(entry: &str) -> bool
{
	return Path::new(entry).is_absolute() && !entry.contains(['\n', '\r', '"']);
}

/// Placeholder definition, so the port can be read back like on other systems.
pub fn content_get(binary: &Path, configDir: &Path, port: u16, _path: &str) -> String
{
	return format!(
		"\"{}\" --config-dir \"{}\" --http 127.0.0.1:{}\n",
		binary.display(),
		configDir.display(),
		port
	);
}

pub fn start(_file: &Path) -> Result<(), String>
{
	return Err(
		"service Windows pas encore pris en charge : relancer avec --no-service".to_string(),
	);
}

pub fn remove(file: &Path) -> Result<(), String>
{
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

pub fn isActive() -> bool
{
	return false;
}

pub fn statusHint() -> String
{
	return "service Windows pas encore pris en charge".to_string();
}
