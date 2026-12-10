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
use crate::channel::DiscoveredSession;
use crate::pulse::{PulseSettings, WakeBack};
use crate::session::{KEY_MAX, Session, key_validate};

const CONFIG_NAME: &str = "defibrillator";
const APPLICATIONS: &str = "applications";
const SESSIONS: &str = "sessions";

/// Self registration of the calling agent's session (`session_register`).
pub struct RegisterRequest<'a>
{
	pub application: &'a str,
	/// Project directory of the calling agent.
	pub cwd: &'a str,
	/// Wanted key; default: the key already declared for this application and directory,
	/// else `<directory>-agent`.
	pub key: Option<&'a str>,
	/// Own session identifier, when the agent knows it (removes any ambiguity).
	pub sessionId: Option<&'a str>,
	pub description: Option<&'a str>,
	/// The caller's session as recognized from its process: when known, the
	/// registration can only be for that session (no other project's directory).
	pub verified: Option<&'a crate::caller::Identified>,
}

pub struct Registered
{
	pub key: String,
	pub session: Session,
	/// An existing key was re-bound to the new session.
	pub rebound: bool,
	/// New secret proving the caller's identity (`from`); the previous one stops working.
	pub secret: String,
}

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
		// the configuration defines commands run by the server, and the folder holds
		// the HTTP token, traces and pulse logs: user only
		crate::install::mode_set(configDir, 0o700)
			.map_err(|err| format!("droits de {} : {}", configDir.display(), err))?;
		let file = configDir.join(format!("{}.json", CONFIG_NAME));
		if file.exists()
		{
			crate::install::mode_set(&file, 0o600)
				.map_err(|err| format!("droits de {} : {}", file.display(), err))?;
		}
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
		// obsolete: application descriptions now come from the code (channel)
		if let Some(JsonValue::Object(mut applications)) = config.value_get(APPLICATIONS)
		{
			let mut stripped = false;
			for application in applications.values_mut()
			{
				if let JsonValue::Object(fields) = application
				{
					stripped |= fields.remove("description").is_some();
				}
			}
			if stripped
			{
				config.value_set(APPLICATIONS, JsonValue::Object(applications));
				changed = true;
			}
		}
		if config.value_get(SESSIONS).is_none()
		{
			config.value_set(SESSIONS, JsonValue::Object(Default::default()));
			changed = true;
		}
		let defaults = PulseSettings::default();
		let wakeOutdated = matches!(
			config.value_get("pulse/wakeMessage"),
			Some(JsonValue::String(message)) if crate::pulse::WAKE_MESSAGE_OLD.contains(&message.as_str())
		);
		if config.value_get("pulse/wakeMessage").is_none() || wakeOutdated
		{
			config.value_set("pulse/wakeMessage", defaults.wakeMessage.clone());
			changed = true;
		}
		if config.value_get("pulse/wakeBack").is_none()
		{
			config.value_set(
				"pulse/wakeBack",
				JsonValue::String(defaults.wakeBack.name_get().to_string()),
			);
			changed = true;
		}
		for (path, value) in [
			("pulse/waitTimeoutSecs", defaults.waitTimeoutSecs),
			("pulse/maxOutputBytes", defaults.maxOutputBytes),
			("pulse/minIntervalSecs", defaults.minIntervalSecs),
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
		// unknown value: the default (reported by `doctor`)
		let wakeBack = self.wakeBack_get().ok().flatten().unwrap_or_default();
		return PulseSettings {
			wakeMessage,
			wakeBack,
			waitTimeoutSecs: number("pulse/waitTimeoutSecs", defaults.waitTimeoutSecs),
			maxOutputBytes: number("pulse/maxOutputBytes", defaults.maxOutputBytes),
			minIntervalSecs: number("pulse/minIntervalSecs", defaults.minIntervalSecs),
		};
	}

	/// `pulse/wakeBack`: None when absent, Err with the raw value when unknown.
	pub fn wakeBack_get(&self) -> Result<Option<WakeBack>, String>
	{
		let config = self.config.read().unwrap_or_else(PoisonError::into_inner);
		return match config.value_get("pulse/wakeBack")
		{
			None => Ok(None),
			Some(JsonValue::String(value)) => WakeBack::parse(&value).map(Some).ok_or(value),
			Some(other) => Err(format!("{:?}", other)),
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

	/// The calling session, identified by the secret it received at registration
	/// (only its hash is stored). Keys are public: a key never proves who calls.
	pub fn caller_get(&self, secret: &str) -> Result<(String, Session), String>
	{
		let unknown = "`from` invalide : utilise le secret `from` renvoyé par session_register (pas une clé) ; perdu ou absent : appelle session_register à nouveau".to_string();
		if !secret.starts_with(crate::secret::SESSION_PREFIX)
		{
			return Err(unknown);
		}
		let hash = crate::secret::hash_get(secret);
		return self
			.sessions_get()?
			.into_iter()
			.find(|(_, session)| {
				!session.secretHash.is_empty() && crate::secret::eq(&hash, &session.secretHash)
			})
			.ok_or(unknown);
	}

	/// The calling session: recognized from its process when possible (no secret to
	/// keep), else proved by its secret `from`. A secret given by a recognized caller
	/// must belong to the same application and directory.
	pub fn caller_resolve(
		&self,
		identified: Option<&crate::caller::Identified>,
		fromSecret: Option<&str>,
	) -> Result<(String, Session), String>
	{
		let fromSecret = fromSecret.filter(|secret| !secret.trim().is_empty());
		let Some(identified) = identified
		else
		{
			return match fromSecret
			{
				Some(secret) => self.caller_get(secret),
				None => Err("ta session n'est pas reconnue automatiquement : passe ton secret `from` (renvoyé par session_register) ; perdu : appelle session_register à nouveau avec ton application et ton dossier".to_string()),
			};
		};
		let applications = self.applications_get()?;
		let channel_get = |session: &Session| {
			applications
				.get(&session.application)
				.map(|application| application.channel)
		};
		let sessions = self.sessions_get()?;
		if let Some((key, session)) = sessions.iter().find(|(_, session)| {
			session.sessionId == identified.sessionId && channel_get(session) == Some(identified.channel)
		})
		{
			return Ok((key.clone(), session.clone()));
		}
		if let Some(secret) = fromSecret
		{
			let (key, session) = self.caller_get(secret)?;
			if channel_get(&session) != Some(identified.channel)
				|| path_normalize(&session.cwd) != path_normalize(&identified.cwd)
			{
				return Err(format!(
					"ce secret appartient à « {} », pas à ta session ({}) : appelle session_register",
					key, identified.cwd
				));
			}
			return Ok((key, session));
		}
		return Err(format!(
			"ta session ({} dans {}) n'est pas déclarée : appelle session_register avec ton application",
			identified.sessionId, identified.cwd
		));
	}

	/// Session and application to wake, and the caller's key. The caller proves its
	/// identity with its secret; it needs OUT, the woken session IN; any session may
	/// wake any other, never itself.
	pub fn pulseTarget_get(
		&self,
		key: &str,
		fromSecret: &str,
	) -> Result<(Session, Application, String), String>
	{
		let (from, caller) = self.caller_get(fromSecret)?;
		return self.pulseTarget_getFor(key, from, caller);
	}

	/// `pulseTarget_get` for a caller already resolved (`caller_resolve`).
	pub fn pulseTarget_getFor(
		&self,
		key: &str,
		from: String,
		caller: Session,
	) -> Result<(Session, Application, String), String>
	{
		if !caller.wakeOut
		{
			return Err(format!(
				"« {} » n'a pas le droit de réveiller d'autres sessions (OUT désactivé)",
				from
			));
		}
		if key == from
		{
			return Err(format!("« {} » ne peut pas se réveiller elle-même", key));
		}
		let session = self
			.sessions_get()?
			.remove(key)
			.ok_or_else(|| format!("session « {} » inconnue (voir session_list)", key))?;
		if session.application == caller.application && session.sessionId == caller.sessionId
		{
			return Err(format!(
				"« {} » et « {} » désignent la même session : on ne peut pas se réveiller soi-même",
				key, from
			));
		}
		if !session.wakeIn
		{
			return Err(format!(
				"« {} » n'accepte pas d'être réveillée (IN désactivé)",
				key
			));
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
		return Ok((session, application, from));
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
		if let Some((other, _)) = self.sessions_get()?.iter().find(|(other, existing)| {
			other.as_str() != key
				&& existing.application == session.application
				&& existing.sessionId == session.sessionId
		})
		{
			return Err(format!(
				"cette session est déjà déclarée sous « {} » (une seule clé par session)",
				other
			));
		}
		return self.entry_set(SESSIONS, key, Some(session));
	}

	/// Declares `session` under `key` with a new secret, returned once (CLI).
	pub fn session_declare(&self, key: &str, session: &Session) -> Result<String, String>
	{
		let secret = crate::secret::session_new()?;
		let mut session = session.clone();
		session.secretHash = crate::secret::hash_get(&secret);
		self.session_set(key, &session)?;
		return Ok(secret);
	}

	/// New secret for `key`, the previous one stops working.
	pub fn secret_renew(&self, key: &str) -> Result<String, String>
	{
		key_validate(key)?;
		let mut session = self
			.sessions_get()?
			.remove(key)
			.ok_or_else(|| format!("session « {} » inconnue", key))?;
		let secret = crate::secret::session_new()?;
		session.secretHash = crate::secret::hash_get(&secret);
		self.entry_set(SESSIONS, key, Some(&session))?;
		return Ok(secret);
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

	/// Sets the IN (may be woken) and OUT (may wake others) flags that are given.
	pub fn flags_set(
		&self,
		key: &str,
		wakeIn: Option<bool>,
		wakeOut: Option<bool>,
	) -> Result<Session, String>
	{
		key_validate(key)?;
		let mut session = self
			.sessions_get()?
			.remove(key)
			.ok_or_else(|| format!("session « {} » inconnue", key))?;
		if let Some(value) = wakeIn
		{
			session.wakeIn = value;
		}
		if let Some(value) = wakeOut
		{
			session.wakeOut = value;
		}
		self.entry_set(SESSIONS, key, Some(&session))?;
		return Ok(session);
	}

	pub fn session_remove(&self, key: &str) -> Result<(), String>
	{
		key_validate(key)?;
		if !self.sessions_get()?.contains_key(key)
		{
			return Err(format!("session « {} » inconnue (voir session_list)", key));
		}
		return self.entry_set::<Session>(SESSIONS, key, None);
	}

	/// `<project dir>-agent`, restricted to key characters, suffixed if already taken.
	pub fn key_suggest(&self, cwd: &str) -> Result<String, String>
	{
		let project = Path::new(cwd)
			.file_name()
			.map(|name| name.to_string_lossy().to_lowercase())
			.unwrap_or_default();
		let cleaned: String = project
			.chars()
			.map(|c| {
				if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')
				{
					c
				}
				else
				{
					'-'
				}
			})
			.collect();
		let cleaned = cleaned.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
		let base = if cleaned.is_empty()
		{
			"session-agent".to_string()
		}
		else
		{
			// room left for `-agent` and a `-<n>` suffix within KEY_MAX
			let project: String = cleaned.chars().take(KEY_MAX - 10).collect();
			format!("{}-agent", project.trim_end_matches(['-', '_', '.']))
		};

		let existing = self.sessions_get()?;
		let mut key = base.clone();
		let mut suffix = 2;
		while existing.contains_key(&key)
		{
			key = format!("{}-{}", base, suffix);
			suffix += 1;
		}
		return Ok(key);
	}

	/// Declares the calling agent's own session: found among the sessions of the
	/// application open in `cwd` (the active one when several), or given by
	/// `sessionId`. Re-binds the key already declared for this application and
	/// directory, so registering again after a restart keeps the same key.
	pub fn session_register(&self, request: &RegisterRequest) -> Result<Registered, String>
	{
		let application = self
			.applications_get()?
			.remove(request.application)
			.ok_or_else(|| {
				format!(
					"application « {} » non déclarée (voir application_list)",
					request.application
				)
			})?;
		if let Some(verified) = request.verified
		{
			if application.channel != verified.channel
			{
				return Err(format!(
					"ta session n'est pas une session « {} » (canal {:?})",
					request.application, verified.channel
				));
			}
			if !request.cwd.is_empty() && path_normalize(request.cwd) != path_normalize(&verified.cwd)
			{
				return Err(format!(
					"ta session travaille dans {}, pas dans {} : on ne s'inscrit que pour son propre dossier",
					verified.cwd, request.cwd
				));
			}
			if let Some(sessionId) = request.sessionId
				&& sessionId != verified.sessionId
			{
				return Err(format!(
					"ta session est {}, pas {} : on ne s'inscrit que pour soi",
					verified.sessionId, sessionId
				));
			}
			return self.session_register(&RegisterRequest {
				cwd: &verified.cwd,
				sessionId: Some(&verified.sessionId),
				verified: None,
				..*request
			});
		}
		if !Path::new(request.cwd).is_absolute()
		{
			return Err(format!(
				"`cwd` doit être un chemin absolu (reçu « {} »)",
				request.cwd
			));
		}
		let cwd = path_normalize(request.cwd);

		let found: Option<DiscoveredSession> = match request.sessionId
		{
			Some(sessionId) => Some(
				application
					.channel
					.sessions_discover()
					.into_iter()
					.find(|session| session.sessionId == sessionId)
					.ok_or_else(|| {
						format!(
							"session {} introuvable sur la machine (voir session_discover)",
							sessionId
						)
					})?,
			),
			None => Some(Self::session_pick(
				request.application,
				&cwd,
				application.channel.sessions_discover(),
			)?),
		};
		if let Some(found) = &found
			&& path_normalize(&found.cwd) != cwd
		{
			return Err(format!(
				"la session {} travaille dans {}, pas dans {}",
				found.sessionId, found.cwd, cwd
			));
		}
		let sessionId = match (request.sessionId, &found)
		{
			(Some(sessionId), _) => sessionId.to_string(),
			(None, Some(session)) => session.sessionId.clone(),
			(None, None) => return Err("aucune session trouvée".to_string()),
		};

		let sessions = self.sessions_get()?;
		let sameProject: Vec<(&String, &Session)> = sessions
			.iter()
			.filter(|(_, session)| {
				session.application == request.application && path_normalize(&session.cwd) == cwd
			})
			.collect();
		let key = match request.key
		{
			Some(key) => key.to_string(),
			None => match sameProject.as_slice()
			{
				[] => self.key_suggest(&cwd)?,
				[(key, _)] => (*key).clone(),
				several =>
				{
					let keys: Vec<&str> = several.iter().map(|(key, _)| key.as_str()).collect();
					return Err(format!(
						"plusieurs clés « {} » déjà déclarées dans {} : précise `key`",
						keys.join(", "),
						cwd
					));
				}
			},
		};

		let previous = sessions.get(&key);
		if let Some(previous) = previous
			&& (previous.application != request.application || path_normalize(&previous.cwd) != cwd)
		{
			return Err(format!(
				"la clé « {} » est déjà prise par une autre session ({} dans {}) : choisis une autre `key`",
				key, previous.application, previous.cwd
			));
		}
		if let Some((other, _)) = sessions.iter().find(|(other, session)| {
			**other != key
				&& session.application == request.application
				&& session.sessionId == sessionId
		})
		{
			return Err(format!(
				"cette session est déjà déclarée sous « {} » (session_remove pour la renommer)",
				other
			));
		}

		let description = match (request.description, previous, &found)
		{
			(Some(description), _, _) => description.to_string(),
			(None, Some(previous), _) => previous.description.clone(),
			(None, None, Some(found)) => found.name.clone(),
			(None, None, None) => String::new(),
		};
		let secret = crate::secret::session_new()?;
		let session = Session {
			application: request.application.to_string(),
			sessionId,
			cwd,
			description,
			// flags chosen before (by the user or the agent) are kept
			wakeIn: previous.is_none_or(|previous| previous.wakeIn),
			wakeOut: previous.is_none_or(|previous| previous.wakeOut),
			secretHash: crate::secret::hash_get(&secret),
		};
		self.session_set(&key, &session)?;
		return Ok(Registered {
			rebound: previous.is_some_and(|previous| previous.sessionId != session.sessionId),
			key,
			session,
			secret,
		});
	}

	/// The session of `cwd` among the discovered ones: the only one, else the only
	/// active one (the calling agent is necessarily running a turn).
	fn session_pick(
		application: &str,
		cwd: &str,
		discovered: Vec<DiscoveredSession>,
	) -> Result<DiscoveredSession, String>
	{
		let mut candidates: Vec<DiscoveredSession> = discovered
			.into_iter()
			.filter(|session| path_normalize(&session.cwd) == cwd)
			.collect();
		if candidates.len() > 1
		{
			let active: Vec<DiscoveredSession> = candidates
				.iter()
				.filter(|session| session.active)
				.cloned()
				.collect();
			if !active.is_empty()
			{
				candidates = active;
			}
		}
		return match candidates.len()
		{
			0 => Err(format!(
				"aucune session « {} » trouvée dans {} (voir session_discover ; sinon précise `sessionId`)",
				application, cwd
			)),
			1 => Ok(candidates.remove(0)),
			_ =>
			{
				let list: Vec<String> = candidates
					.iter()
					.map(|session| {
						format!(
							"- {} « {} » ({})",
							session.sessionId, session.name, session.detail
						)
					})
					.collect();
				Err(format!(
					"plusieurs sessions « {} » actives dans {} : précise ton `sessionId` parmi :\n{}",
					application,
					cwd,
					list.join("\n")
				))
			}
		};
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
		// the key is a path segment: never `/`, `..` or empty
		key_validate(key)?;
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

/// Canonical path when it exists, else the path without trailing `/`.
fn path_normalize(path: &str) -> String
{
	return std::fs::canonicalize(path)
		.map(|path| verbatim_strip(&path.to_string_lossy()))
		.unwrap_or_else(|_| {
			let trimmed = path.trim_end_matches(std::path::is_separator);
			if trimmed.is_empty() || trimmed.ends_with(':')
			{
				// `/`, or a Windows drive root (`C:\`)
				path.chars().take(trimmed.len() + 1).collect()
			}
			else
			{
				trimmed.to_string()
			}
		});
}

/// Windows `canonicalize` gives verbatim paths (`\\?\C:\…`, `\\?\UNC\…`): back to
/// the usual form, the one agents report.
fn verbatim_strip(path: &str) -> String
{
	if let Some(rest) = path.strip_prefix(r"\\?\UNC\")
	{
		return format!(r"\\{}", rest);
	}
	if let Some(rest) = path.strip_prefix(r"\\?\")
		&& rest.as_bytes().get(1) == Some(&b':')
	{
		return rest.to_string();
	}
	return path.to_string();
}

fn json_from<T: Serialize>(value: &T) -> Result<JsonValue, String>
{
	let text = serde_json::to_string(value)
		.map_err(|err| format!("sérialisation impossible : {}", err))?;
	return text
		.parse::<JsonValue>()
		.map_err(|err| format!("conversion JSON impossible : {}", err));
}

#[cfg(test)]
mod tests
{
	use super::*;

	#[test]
	fn verbatim_paths_are_stripped()
	{
		assert_eq!(verbatim_strip(r"\\?\C:\Users\a"), r"C:\Users\a");
		assert_eq!(verbatim_strip(r"\\?\UNC\srv\share\x"), r"\\srv\share\x");
		assert_eq!(verbatim_strip(r"\\?\Volume{1}\x"), r"\\?\Volume{1}\x");
		assert_eq!(verbatim_strip("/home/a"), "/home/a");
	}

	#[cfg(unix)]
	fn session(sessionId: &str) -> Session
	{
		return Session::new("codex", sessionId, "/tmp", "");
	}

	// one test: the Hconfig manager is a process wide singleton
	// unix paths (`/tmp`…): Windows paths and their normalization come with the
	// installer (jalon 3 of the `windows` plan)
	#[cfg(unix)]
	#[test]
	fn registry_rules()
	{
		let dir = std::env::temp_dir().join(format!("defib-test-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		let registry = Registry::new(&dir).expect("registry");
		#[cfg(unix)]
		{
			use std::os::unix::fs::PermissionsExt;
			let mode = std::fs::metadata(&dir).expect("dir").permissions().mode();
			assert_eq!(mode & 0o777, 0o700);
		}

		let alice = registry
			.session_declare("alice", &session("id-a"))
			.expect("alice");
		let bob = registry
			.session_declare("bob", &session("id-b"))
			.expect("bob");
		// only the hash is stored
		let stored = std::fs::read_to_string(dir.join("defibrillator.json")).expect("config");
		assert!(!stored.contains(&alice) && stored.contains(&crate::secret::hash_get(&alice)));

		// one key per session
		assert!(registry.session_declare("alias", &session("id-a")).is_err());
		// keys: no path separators, bounded length
		assert!(registry.session_declare("a/b", &session("id-c")).is_err());
		assert!(
			registry
				.session_declare(&"k".repeat(KEY_MAX + 1), &session("id-c"))
				.is_err()
		);
		assert!(
			registry
				.session_declare(&"k".repeat(KEY_MAX), &session("id-c"))
				.is_ok()
		);

		// removal and flags never reach other paths of the configuration
		for key in ["", "/", "alice/in", "alice/cwd", "..", "inconnue"]
		{
			assert!(registry.session_remove(key).is_err(), "remove « {} »", key);
			assert!(
				registry.flags_set(key, Some(true), None).is_err(),
				"flags « {} »",
				key
			);
		}
		assert_eq!(registry.sessions_get().expect("sessions").len(), 3);

		// identity: the secret, never the key
		assert!(registry.pulseTarget_get("bob", &alice).is_ok());
		assert_eq!(
			registry.pulseTarget_get("bob", &alice).expect("pulse").2,
			"alice"
		);
		assert!(registry.pulseTarget_get("bob", "alice").is_err());
		assert!(registry.pulseTarget_get("alice", &alice).is_err());
		assert!(registry.pulseTarget_get("alice", &bob).is_ok());

		// IN / OUT
		registry
			.flags_set("bob", Some(false), None)
			.expect("in off");
		assert!(registry.pulseTarget_get("bob", &alice).is_err());
		registry.flags_set("bob", Some(true), None).expect("in on");
		registry
			.flags_set("alice", None, Some(false))
			.expect("out off");
		assert!(registry.pulseTarget_get("bob", &alice).is_err());
		registry
			.flags_set("alice", None, Some(true))
			.expect("out on");

		// a renewed secret replaces the previous one
		let renewed = registry.secret_renew("alice").expect("renew");
		assert!(registry.pulseTarget_get("bob", &alice).is_err());
		assert!(registry.pulseTarget_get("bob", &renewed).is_ok());

		// caller recognized from its process: no secret needed, never another session
		let recognized = |sessionId: &str, cwd: &str| crate::caller::Identified {
			channel: crate::channel::Channel::CodexAppServer,
			sessionId: sessionId.to_string(),
			cwd: cwd.to_string(),
			source: "test".to_string(),
		};
		let aliceProcess = recognized("id-a", "/tmp");
		assert_eq!(
			registry
				.caller_resolve(Some(&aliceProcess), None)
				.expect("recognized")
				.0,
			"alice"
		);
		// a recognized caller stays itself even with someone else's secret in hand
		assert_eq!(
			registry
				.caller_resolve(Some(&aliceProcess), Some(&bob))
				.expect("recognized")
				.0,
			"alice"
		);
		// an undeclared recognized session: its secret must match its directory
		let newConversation = recognized("id-new", "/tmp");
		assert!(registry.caller_resolve(Some(&newConversation), None).is_err());
		assert_eq!(
			registry
				.caller_resolve(Some(&newConversation), Some(&renewed))
				.expect("same directory")
				.0,
			"alice"
		);
		assert!(
			registry
				.caller_resolve(Some(&recognized("id-new", "/elsewhere")), Some(&renewed))
				.is_err()
		);
		// not recognized: the secret, as before
		assert!(registry.caller_resolve(None, None).is_err());
		assert_eq!(
			registry
				.caller_resolve(None, Some(&renewed))
				.expect("secret")
				.0,
			"alice"
		);
		// registration of a recognized session: only for its own directory
		let elsewhere = recognized("id-z", "/home/projet2");
		assert!(
			registry
				.session_register(&RegisterRequest {
					application: "codex",
					cwd: "/tmp",
					key: Some("intrus"),
					sessionId: None,
					description: None,
					verified: Some(&elsewhere),
				})
				.is_err()
		);

		registry.session_remove("alice").expect("remove");
		assert!(
			!registry
				.sessions_get()
				.expect("sessions")
				.contains_key("alice")
		);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn older_enabled_flag_becomes_in()
	{
		let session: Session = serde_json::from_str(
			r#"{"application":"codex","sessionId":"x","cwd":"/tmp","enabled":false}"#,
		)
		.expect("session");
		assert!(!session.wakeIn && session.wakeOut && session.secretHash.is_empty());
	}
}
