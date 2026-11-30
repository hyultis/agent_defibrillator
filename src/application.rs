use std::collections::BTreeMap;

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
	/// Free description shown to agents.
	#[serde(default)]
	pub description: String,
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
				description: "Claude Code / Claude Desktop : une session ouverte reçoit le réveil comme un message d'une autre session Claude (socket local). Session fermée : repli sur `claude --resume <id> -p <message>` (ajouter si besoin `--permission-mode` dans args, ou vider args pour interdire le repli).".to_string(),
				channel: Channel::ClaudePeer,
				command: "claude".to_string(),
				args: vec!["--resume".into(), "{sessionId}".into(), "-p".into(), "{message}".into()],
			},
		);
		presets.insert(
			"codex".to_string(),
			Application {
				description: "OpenAI Codex : nouveau tour via le démon `codex app-server` (visible en direct des clients du démon). Démon injoignable : repli sur `codex exec resume <id> <message>` (vider args pour interdire le repli).".to_string(),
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
}
