use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, PoisonError, RwLock};

use hconfig::HConfig::HConfig;
use hconfig::HConfigManager::HConfigManager;
use hconfig::IO::json::WrapperJson;
use hconfig::tinyjson::JsonValue;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::application::Application;
use crate::pulse::PulseSettings;
use crate::session::{Session, key_validate};

const CONFIG_NAME: &str = "defibrillator";
const APPLICATIONS: &str = "applications";
const SESSIONS: &str = "sessions";

/// Declared applications and sessions, persisted in `<configDir>/defibrillator.json`.
///
/// The file may be edited by hand or by another server process: every access
/// reloads it first, and every change is saved immediately.
pub struct Registry
{
	config: Arc<RwLock<HConfig>>,
}

impl Registry
{
	pub fn new(configDir: &Path) -> Result<Registry, String>
	{
		std::fs::create_dir_all(configDir)
			.map_err(|err| format!("impossible de créer {} : {}", configDir.display(), err))?;
		let manager = HConfigManager::singleton();
		manager.confPath_set(configDir.to_string_lossy().into_owned());
		manager.create::<WrapperJson>(CONFIG_NAME).map_err(|err| {
			format!(
				"impossible de charger la configuration {} : {:?}",
				CONFIG_NAME, err
			)
		})?;
		let config = manager
			.get(CONFIG_NAME)
			.ok_or_else(|| format!("configuration {} absente après chargement", CONFIG_NAME))?;

		let registry = Registry { config };
		registry.defaults_ensure()?;
		return Ok(registry);
	}

	/// First run: write the application presets, the empty session list and pulse settings.
	fn defaults_ensure(&self) -> Result<(), String>
	{
		let mut config = self.config.write().unwrap_or_else(PoisonError::into_inner);
		let mut changed = false;
		if config.value_get(APPLICATIONS).is_none()
		{
			config.value_set(APPLICATIONS, json_from(&Application::presets_get())?);
			changed = true;
		}
		if config.value_get(SESSIONS).is_none()
		{
			config.value_set(SESSIONS, JsonValue::Object(Default::default()));
			changed = true;
		}
		let defaults = PulseSettings::default();
		if config.value_get("pulse/wakeMessage").is_none()
		{
			config.value_set("pulse/wakeMessage", defaults.wakeMessage.clone());
			changed = true;
		}
		for (path, value) in [
			("pulse/waitTimeoutSecs", defaults.waitTimeoutSecs),
			("pulse/maxOutputBytes", defaults.maxOutputBytes),
		]
		{
			if config.value_get(path).is_none()
			{
				config.value_set(path, JsonValue::Number(value as f64));
				changed = true;
			}
		}
		if changed
		{
			config
				.file_save()
				.map_err(|err| format!("impossible d'enregistrer la configuration : {:?}", err))?;
		}
		return Ok(());
	}

	/// Path of the configuration file.
	pub fn filePath_get(&self) -> String
	{
		return self
			.config
			.read()
			.unwrap_or_else(PoisonError::into_inner)
			.file_path()
			.to_string();
	}

	pub fn pulseSettings_get(&self) -> PulseSettings
	{
		let config = self.config.read().unwrap_or_else(PoisonError::into_inner);
		let defaults = PulseSettings::default();
		let number = |path: &str, default: u64| match config.value_get(path)
		{
			Some(JsonValue::Number(value)) if value >= 1.0 => value as u64,
			_ => default,
		};
		let wakeMessage = match config.value_get("pulse/wakeMessage")
		{
			Some(JsonValue::String(value)) if !value.trim().is_empty() => value,
			_ => defaults.wakeMessage,
		};
		return PulseSettings {
			wakeMessage,
			waitTimeoutSecs: number("pulse/waitTimeoutSecs", defaults.waitTimeoutSecs),
			maxOutputBytes: number("pulse/maxOutputBytes", defaults.maxOutputBytes),
		};
	}

	pub fn applications_get(&self) -> Result<BTreeMap<String, Application>, String>
	{
		return self.section_get(APPLICATIONS);
	}

	pub fn sessions_get(&self) -> Result<BTreeMap<String, Session>, String>
	{
		return self.section_get(SESSIONS);
	}

	/// Session and application to wake; `from` must be a declared session key, other
	/// than the woken session (any agent may wake any other, never itself).
	pub fn pulseTarget_get(&self, key: &str, from: &str) -> Result<(Session, Application), String>
	{
		let mut sessions = self.sessions_get()?;
		let caller = sessions.remove(from).ok_or_else(|| {
			format!(
				"`from` « {} » n'est pas une session déclarée (voir session_list / session_declare)",
				from
			)
		})?;
		if key == from
		{
			return Err(format!("« {} » ne peut pas se réveiller elle-même", key));
		}
		let session = sessions
			.remove(key)
			.ok_or_else(|| format!("session « {} » inconnue (voir session_list)", key))?;
		// two keys may name the same session: still a self wake
		if session.application == caller.application && session.sessionId == caller.sessionId
		{
			return Err(format!(
				"« {} » et « {} » désignent la même session : on ne peut pas se réveiller soi-même",
				key, from
			));
		}
		if !session.enabled
		{
			return Err(format!("session « {} » désactivée : réveil refusé", key));
		}
		let application = self
			.applications_get()?
			.remove(&session.application)
			.ok_or_else(|| {
				format!(
					"la session « {} » utilise l'application « {} » qui n'est plus déclarée",
					key, session.application
				)
			})?;
		return Ok((session, application));
	}

	pub fn session_set(&self, key: &str, session: &Session) -> Result<(), String>
	{
		key_validate(key)?;
		session.validate()?;
		if !self.applications_get()?.contains_key(&session.application)
		{
			return Err(format!(
				"application « {} » non déclarée (voir application_list)",
				session.application
			));
		}
		return self.entry_set(SESSIONS, key, Some(session));
	}

	/// Session `key` of `application` (error if it belongs to another application).
	pub fn sessionOf_get(&self, application: &str, key: &str) -> Result<Session, String>
	{
		let session = self
			.sessions_get()?
			.remove(key)
			.ok_or_else(|| format!("session « {} » inconnue", key))?;
		if session.application != application
		{
			return Err(format!(
				"la session « {} » appartient à l'application « {} », pas à « {} »",
				key, session.application, application
			));
		}
		return Ok(session);
	}

	pub fn session_enabledSet(&self, key: &str, enabled: bool) -> Result<(), String>
	{
		let mut session = self
			.sessions_get()?
			.remove(key)
			.ok_or_else(|| format!("session « {} » inconnue", key))?;
		session.enabled = enabled;
		return self.entry_set(SESSIONS, key, Some(&session));
	}

	pub fn session_remove(&self, key: &str) -> Result<(), String>
	{
		return self.entry_set::<Session>(SESSIONS, key, None);
	}

	fn section_get<T: DeserializeOwned>(&self, section: &str)
	-> Result<BTreeMap<String, T>, String>
	{
		let mut config = self.config.write().unwrap_or_else(PoisonError::into_inner);
		config
			.file_load()
			.map_err(|err| format!("impossible de relire la configuration : {:?}", err))?;
		let Some(value) = config.value_get(section)
		else
		{
			return Ok(BTreeMap::new());
		};
		let text = value
			.stringify()
			.map_err(|err| format!("section « {} » illisible : {}", section, err))?;
		return serde_json::from_str(&text).map_err(|err| {
			format!(
				"section « {} » de la configuration invalide : {}",
				section, err
			)
		});
	}

	/// Set (`Some`) or remove (`None`) one entry, on a freshly reloaded file.
	fn entry_set<T: Serialize>(
		&self,
		section: &str,
		key: &str,
		value: Option<&T>,
	) -> Result<(), String>
	{
		let path = format!("{}/{}", section, key);
		let mut config = self.config.write().unwrap_or_else(PoisonError::into_inner);
		config
			.file_load()
			.map_err(|err| format!("impossible de relire la configuration : {:?}", err))?;
		match value
		{
			Some(value) => config.value_set(&path, json_from(value)?),
			None =>
			{
				if !config.value_remove(&path)
				{
					return Err(format!("« {} » n'existe pas dans {}", key, section));
				}
			}
		}
		config
			.file_save()
			.map_err(|err| format!("impossible d'enregistrer la configuration : {:?}", err))?;
		return Ok(());
	}
}

fn json_from<T: Serialize>(value: &T) -> Result<JsonValue, String>
{
	let text = serde_json::to_string(value)
		.map_err(|err| format!("sérialisation impossible : {}", err))?;
	return text
		.parse::<JsonValue>()
		.map_err(|err| format!("conversion JSON impossible : {}", err));
}
