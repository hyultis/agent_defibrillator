use std::path::Path;

use serde::{Deserialize, Serialize};

/// A resumable agent session, reached through its unique explicit key (ex. `projet1-agent`).
#[derive(Debug, Clone, Serialize, Deserialize)]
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
	/// IN: other sessions may wake this one (`enabled` in older configurations).
	#[serde(rename = "in", alias = "enabled", default = "flag_default")]
	pub wakeIn: bool,
	/// OUT: this session may wake others.
	#[serde(rename = "out", default = "flag_default")]
	pub wakeOut: bool,
	/// SHA-256 of the secret returned at registration, the proof of identity used as
	/// `from`; empty: the session cannot wake others until it registers.
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub secretHash: String,
}

fn flag_default() -> bool
{
	return true;
}

impl Session
{
	pub fn new(application: &str, sessionId: &str, cwd: &str, description: &str) -> Session
	{
		return Session {
			application: application.to_string(),
			sessionId: sessionId.to_string(),
			cwd: cwd.to_string(),
			description: description.to_string(),
			wakeIn: true,
			wakeOut: true,
			secretHash: String::new(),
		};
	}

	/// What agents may see of a session: never the secret hash.
	pub fn public_get(&self, key: &str) -> serde_json::Value
	{
		return serde_json::json!({
			"key": key,
			"application": self.application,
			"sessionId": self.sessionId,
			"cwd": self.cwd,
			"description": self.description,
			"in": self.wakeIn,
			"out": self.wakeOut,
		});
	}

	/// ` [in:off] [out:off]`-like suffix for listings (empty when both are on).
	pub fn flags_label(&self) -> String
	{
		let mut label = String::new();
		if !self.wakeIn
		{
			label.push_str(" [in:off]");
		}
		if !self.wakeOut
		{
			label.push_str(" [out:off]");
		}
		return label;
	}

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

/// Longest key: a key is shown in the wake message (`{from}`), keep it a name.
pub const KEY_MAX: usize = 48;

/// Keys of applications and sessions are also Hconfig path segments: restrict them
/// to explicit identifiers without `/`.
pub fn key_validate(key: &str) -> Result<(), String>
{
	let valid = !key.is_empty()
		&& key.len() <= KEY_MAX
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
			"clé « {} » invalide : 1 à 48 caractères ASCII alphanumériques, `-`, `_` ou `.`, commençant par une lettre ou un chiffre",
			key
		));
	}
	return Ok(());
}
