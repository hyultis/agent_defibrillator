use std::path::Path;

use rmcp::schemars;
use serde::{Deserialize, Serialize};

/// A resumable agent session, reached through its unique explicit key (ex. `projet1-agent`).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Session
{
	/// Name of the declared application (ex. `codex`, `claude-code`).
	pub application: String,
	/// Session identifier specific to the application (ex. the uuid given by `claude --resume`).
	pub sessionId: String,
	/// Absolute working directory of the session (the project the agent works on).
	pub cwd: String,
	/// Free description: project, role of the agent, what it can answer.
	#[serde(default)]
	pub description: String,
	/// A disabled session stays declared but cannot be woken.
	#[serde(default = "enabled_default")]
	pub enabled: bool,
}

fn enabled_default() -> bool
{
	return true;
}

impl Session
{
	pub fn validate(&self) -> Result<(), String>
	{
		// sessionId becomes a command argument: an identifier only, never an option (`-…`) or free text.
		let sessionIdValid = self.sessionId.len() <= 256
			&& self
				.sessionId
				.chars()
				.next()
				.is_some_and(|c| c.is_ascii_alphanumeric())
			&& self
				.sessionId
				.chars()
				.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'));
		if !sessionIdValid
		{
			return Err(format!(
				"`sessionId` « {} » invalide : identifiant ASCII alphanumérique (`-`, `_`, `.`, `:` autorisés), commençant par une lettre ou un chiffre",
				self.sessionId
			));
		}
		if !Path::new(&self.cwd).is_absolute()
		{
			return Err(format!(
				"`cwd` doit être un chemin absolu (reçu « {} »)",
				self.cwd
			));
		}
		return Ok(());
	}
}

/// Keys of applications and sessions are also Hconfig path segments: restrict them
/// to explicit identifiers without `/`.
pub fn key_validate(key: &str) -> Result<(), String>
{
	let valid = !key.is_empty()
		&& key.len() <= 128
		&& key
			.chars()
			.next()
			.is_some_and(|c| c.is_ascii_alphanumeric())
		&& key
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
	if !valid
	{
		return Err(format!(
			"clé « {} » invalide : 1 à 128 caractères ASCII alphanumériques, `-`, `_` ou `.`, commençant par une lettre ou un chiffre",
			key
		));
	}
	return Ok(());
}
