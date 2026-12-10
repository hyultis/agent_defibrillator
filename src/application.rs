use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rmcp::schemars;
use serde::{Deserialize, Serialize};

use crate::channel::Channel;

/// Placeholders accepted in an application's `args`.
pub const PLACEHOLDERS: &[(&str, &str)] = &[
	(
		"{sessionId}",
		"identifiant de la session propre à l'application",
	),
	("{message}", "message transmis à la session réveillée"),
	("{cwd}", "répertoire de travail de la session"),
	("{key}", "clé de la session réveillée"),
	("{from}", "clé de la session appelante (vide si inconnue)"),
];

/// An agent application (claude-code, codex…) and the command that resumes one of its sessions.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Application
{
	/// How a session is woken: `command`, `claude-peer` or `codex-app-server`.
	#[serde(default)]
	pub channel: Channel,
	/// Executable of the application, launched without shell (ex. `claude`, `codex`).
	pub command: String,
	/// Arguments of the resume command (fallback of the live channels; empty = no fallback);
	/// each may contain placeholders such as `{sessionId}` or `{message}`.
	#[serde(default)]
	pub args: Vec<String>,
}

impl Application
{
	/// Applications written in a freshly created configuration.
	pub fn presets_get() -> BTreeMap<String, Application>
	{
		let mut presets = BTreeMap::new();
		presets.insert(
			"claude-code".to_string(),
			Application {
				channel: Channel::ClaudePeer,
				command: "claude".to_string(),
				args: vec![
					"--resume".into(),
					"{sessionId}".into(),
					"-p".into(),
					"{message}".into(),
				],
			},
		);
		presets.insert(
			"codex".to_string(),
			Application {
				channel: Channel::CodexAppServer,
				command: "codex".to_string(),
				args: vec![
					"exec".into(),
					"resume".into(),
					"{sessionId}".into(),
					"{message}".into(),
				],
			},
		);
		return presets;
	}

	/// Arguments with every placeholder replaced; `values` maps a placeholder name (without braces) to its value.
	pub fn args_build(&self, values: &[(&str, &str)]) -> Result<Vec<String>, String>
	{
		return self
			.args
			.iter()
			.map(|arg| placeholders_expand(arg, values))
			.collect();
	}
}

/// Single pass expansion: a substituted value is never re-expanded, so a message
/// containing `{cwd}` stays literal. `{{` and `}}` produce literal braces.
/// With an empty `values`, only checks that every placeholder is known.
fn placeholders_expand(template: &str, values: &[(&str, &str)]) -> Result<String, String>
{
	let mut result = String::with_capacity(template.len());
	let mut rest = template;
	while let Some(start) = rest.find(['{', '}'])
	{
		result.push_str(&rest[..start]);
		let tail = &rest[start..];
		if tail.starts_with("{{") || tail.starts_with("}}")
		{
			result.push_str(&tail[..1]);
			rest = &tail[2..];
			continue;
		}
		if tail.starts_with('}')
		{
			return Err("accolade fermante isolée (utiliser `}}`)".to_string());
		}
		let end = tail
			.find('}')
			.ok_or("accolade ouvrante non fermée (utiliser `{{`)")?;
		let name = &tail[1..end];
		if !PLACEHOLDERS
			.iter()
			.any(|(placeholder, _)| &placeholder[1..placeholder.len() - 1] == name)
		{
			return Err(format!("placeholder inconnu `{{{}}}`", name));
		}
		if let Some((_, value)) = values.iter().find(|(key, _)| *key == name)
		{
			result.push_str(value);
		}
		rest = &tail[end + 1..];
	}
	result.push_str(rest);
	return Ok(result);
}

/// Path of `command`: itself when it contains a `/`, else its first match in `PATH`,
/// else, for `claude`, the CLI bundled with Claude Desktop (not in `PATH`).
pub fn executable_find(command: &str) -> Option<PathBuf>
{
	if command.contains('/')
	{
		return Path::new(command).is_file().then(|| PathBuf::from(command));
	}
	// Windows: the native executable first (`claude.exe`), then the name as given
	// (a `.cmd` script found this way is refused when launched)
	#[cfg(windows)]
	let names = [format!("{}.exe", command), command.to_string()];
	#[cfg(not(windows))]
	let names = [command.to_string()];
	if let Some(path) = std::env::var_os("PATH")
		&& let Some(found) = std::env::split_paths(&path)
			.flat_map(|dir| names.iter().map(move |name| dir.join(name)))
			.find(|file| file.is_file())
	{
		return Some(found);
	}
	if command == "claude"
	{
		return claudeDesktop_find(&crate::args::home_get()?);
	}
	return None;
}

/// `claude` CLI bundled with Claude Desktop, most recent first:
/// `claude-code/<version>/<build>/claude` (`claude.exe` under Windows), or on macOS
/// `claude-code/<version>/<build>/claude.app/Contents/MacOS/claude`.
pub fn claudeDesktop_find(home: &Path) -> Option<PathBuf>
{
	#[cfg(target_os = "macos")]
	let desktopDir = home
		.join("Library")
		.join("Application Support")
		.join("Claude");
	#[cfg(target_os = "linux")]
	let desktopDir = home.join(".config").join("Claude");
	#[cfg(not(windows))]
	return claudeBundled_find(&desktopDir.join("claude-code"));
	// Windows (observed in a VM): `%LOCALAPPDATA%\Claude-Data\claude_<id>\claude-code`,
	// one folder per installed package; the most recent build of all
	#[cfg(windows)]
	{
		let local = std::env::var_os("LOCALAPPDATA")
			.filter(|value| !value.is_empty())
			.map(PathBuf::from)
			.unwrap_or_else(|| home.join("AppData").join("Local"));
		let mut found: Vec<PathBuf> = std::fs::read_dir(local.join("Claude-Data"))
			.into_iter()
			.flatten()
			.flatten()
			.filter_map(|package| claudeBundled_find(&package.path().join("claude-code")))
			.collect();
		found.sort_by_key(|file| {
			std::fs::metadata(file)
				.and_then(|meta| meta.modified())
				.ok()
		});
		return found.pop();
	}
}

fn claudeBundled_find(bundled: &Path) -> Option<PathBuf>
{
	let mut candidates: Vec<PathBuf> = std::fs::read_dir(bundled)
		.into_iter()
		.flatten()
		.flatten()
		.flat_map(|version| {
			std::fs::read_dir(version.path())
				.into_iter()
				.flatten()
				.flatten()
		})
		.flat_map(|build| {
			let build = build.path();
			[
				build.join("claude"),
				build.join("claude.exe"),
				build
					.join("claude.app")
					.join("Contents")
					.join("MacOS")
					.join("claude"),
			]
		})
		.filter(|file| file.is_file())
		.collect();
	candidates.sort_by_key(|file| {
		std::fs::metadata(file)
			.and_then(|meta| meta.modified())
			.ok()
	});
	return candidates.pop();
}

#[cfg(test)]
mod tests
{
	use super::*;

	#[test]
	fn expand_is_single_pass()
	{
		let out = placeholders_expand(
			"-p={message}",
			&[("message", "voir {cwd}"), ("cwd", "/tmp")],
		);
		assert_eq!(out.as_deref(), Ok("-p=voir {cwd}"));
	}

	#[test]
	fn expand_escapes_and_errors()
	{
		assert_eq!(placeholders_expand("{{x}}", &[]).as_deref(), Ok("{x}"));
		assert!(placeholders_expand("{inconnu}", &[]).is_err());
		assert!(placeholders_expand("{message", &[]).is_err());
		assert!(placeholders_expand("a}b", &[]).is_err());
	}

	#[test]
	fn presets_are_valid()
	{
		for application in Application::presets_get().values()
		{
			assert!(application.args_build(&[]).is_ok());
		}
	}

	#[test]
	fn claude_bundled_is_found_plain_or_in_app()
	{
		let dir = std::env::temp_dir().join(format!("defib_bundled_{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		assert_eq!(claudeBundled_find(&dir), None);
		let app = dir
			.join("2.1.341")
			.join("1c69b9ed500a")
			.join("claude.app")
			.join("Contents")
			.join("MacOS");
		std::fs::create_dir_all(&app).unwrap();
		std::fs::write(app.join("claude"), "").unwrap();
		assert_eq!(claudeBundled_find(&dir), Some(app.join("claude")));
		let plain = dir.join("2.1.300").join("abc");
		std::fs::create_dir_all(&plain).unwrap();
		std::fs::write(plain.join("claude"), "").unwrap();
		let found = claudeBundled_find(&dir).unwrap();
		assert!(found == app.join("claude") || found == plain.join("claude"));
		std::fs::remove_dir_all(&dir).unwrap();
	}
}
