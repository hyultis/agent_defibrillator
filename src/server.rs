use std::sync::Arc;

use htrace::HTrace;
use htrace::components::level::Level;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;

use crate::application::PLACEHOLDERS;
use crate::pulse::{PulseLauncher, PulseRequest};
use crate::registry::Registry;
use crate::session::Session;

const INSTRUCTIONS: &str = "agent_defibrillator réveille une autre session d'agent (sur un autre projet), par exemple après lui avoir déposé une demande d'information. Il ne transmet aucun contenu : la session réveillée reçoit uniquement le message de réveil fixé par la configuration (par défaut : consulter sa boîte Agent Mail). Déposer d'abord le contenu par le canal habituel, puis réveiller.

Démarche guidée :
1. `session_list` : sessions réveillables (`session_discover` liste les sessions trouvées sur la machine — Claude ouvertes, threads Codex récents — pour les déclarer), chacune identifiée par une clé explicite unique (ex. `projet1-agent`).
2. `pulse` : réveille une session en arrière-plan (recommandé). Renseigner `from` avec ta propre clé déclarée, pour que l'agent réveillé sache qui le réveille et puisse te réveiller en retour.
3. `pulse_wait` : réveille et attend la fin de la session réveillée. Déconseillé : bloque l'appel et consomme le quota de tokens des deux sessions.

Déclaration : `application_list` (applications et commandes de reprise, définies uniquement dans le fichier de configuration), puis `session_declare` (clé → application + identifiant de session + répertoire). `guide` détaille tout cela.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct KeyParams
{
	/// Explicit unique key of the session (ex. `projet1-agent`).
	key: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct DiscoverParams
{
	/// Only this application (see `application_list`); all applications when absent.
	#[serde(default)]
	application: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct SessionDeclareParams
{
	/// Explicit unique key of the session (ex. `projet1-agent`). Replaces an existing declaration.
	key: String,
	#[serde(flatten)]
	session: Session,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PulseParams
{
	/// Key of the session to wake (see `session_list`).
	key: String,
	/// Your own declared session key (see `session_list`), so the woken agent knows who woke it and can wake you back.
	#[serde(default)]
	from: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PulseWaitParams
{
	/// Key of the session to wake (see `session_list`).
	key: String,
	/// Your own declared session key (see `session_list`), so the woken agent knows who woke it and can wake you back.
	#[serde(default)]
	from: Option<String>,
	/// Maximum wait in seconds (capped by the server configuration).
	#[serde(default)]
	timeoutSecs: Option<u64>,
}

/// MCP front of the registry and the pulse launcher; cloned for each HTTP session.
#[derive(Clone)]
pub struct DefibrillatorServer
{
	registry: Arc<Registry>,
	launcher: Arc<PulseLauncher>,
	tool_router: ToolRouter<Self>,
}

impl DefibrillatorServer
{
	pub fn new(registry: Arc<Registry>, launcher: Arc<PulseLauncher>) -> DefibrillatorServer
	{
		return DefibrillatorServer {
			registry,
			launcher,
			tool_router: Self::tool_router(),
		};
	}
}

fn json_pretty<T: serde::Serialize>(value: &T) -> Result<String, String>
{
	return serde_json::to_string_pretty(value)
		.map_err(|err| format!("sérialisation impossible : {}", err));
}

#[tool_router]
impl DefibrillatorServer
{
	/// Detailed usage of agent_defibrillator: concepts, placeholders, declaration and wake steps.
	#[tool]
	async fn guide(&self) -> String
	{
		let placeholders: Vec<String> = PLACEHOLDERS
			.iter()
			.map(|(name, description)| format!("- `{}` : {}", name, description))
			.collect();
		return format!(
			"{}\n\nConcepts :\n- application : comment relancer une session d'un outil d'agent, définie uniquement dans le fichier de configuration. `command` est l'exécutable (lancé sans shell), `args` ses arguments avec placeholders :\n{}\n  Accolades littérales : `{{{{` et `}}}}`.\n- session : clé explicite unique → application + `sessionId` (identifiant propre à l'application, ex. l'uuid de `claude --resume`) + `cwd` (répertoire absolu du projet) + description.\n\nDéclarer sa propre session : `session_declare` avec ta clé, ton application, ton identifiant de session et ton répertoire de projet, pour que d'autres agents puissent te réveiller.\n\nMessage de réveil reçu par la session (configuration `pulse/wakeMessage`) :\n{}\nLa sortie d'un `pulse` détaché est journalisée sur le serveur ; `pulse_wait` attend au plus {} s.",
			INSTRUCTIONS,
			placeholders.join("\n"),
			self.launcher.settings_get().wakeMessage,
			self.launcher.settings_get().waitTimeoutSecs
		);
	}

	/// List declared applications and how each one resumes a session. Applications are defined only in the configuration file, by the user.
	#[tool]
	async fn application_list(&self) -> Result<String, String>
	{
		return json_pretty(&self.registry.applications_get()?);
	}

	/// List the sessions that can be woken, by key, with their application, project directory and description.
	#[tool]
	async fn session_list(&self) -> Result<String, String>
	{
		return json_pretty(&self.registry.sessions_get()?);
	}

	/// List the sessions found on this machine for each application (open Claude Code / Claude Desktop sessions, recent Codex threads) with their `sessionId`, project directory, name and the keys already declaring them, to declare them with `session_declare`.
	#[tool]
	async fn session_discover(
		&self,
		Parameters(params): Parameters<DiscoverParams>,
	) -> Result<String, String>
	{
		let declared = self.registry.sessions_get()?;
		let mut result = serde_json::Map::new();
		for (name, application) in self.registry.applications_get()?
		{
			if params
				.application
				.as_ref()
				.is_some_and(|wanted| *wanted != name)
			{
				continue;
			}
			let sessions: Vec<serde_json::Value> = application
				.channel
				.sessions_discover()
				.into_iter()
				.map(|found| {
					let keys: Vec<&String> = declared
						.iter()
						.filter(|(_, session)| {
							session.application == name && session.sessionId == found.sessionId
						})
						.map(|(key, _)| key)
						.collect();
					let mut value = serde_json::to_value(&found).unwrap_or_default();
					value["declaredAs"] = serde_json::json!(keys);
					return value;
				})
				.collect();
			result.insert(name, serde_json::Value::Array(sessions));
		}
		if let Some(wanted) = &params.application
			&& result.is_empty()
		{
			return Err(format!(
				"application « {} » inconnue (voir `application_list`)",
				wanted
			));
		}
		return json_pretty(&result);
	}

	/// Declare or replace a wakeable session under an explicit unique key (ex. `projet1-agent`).
	#[tool]
	async fn session_declare(
		&self,
		Parameters(params): Parameters<SessionDeclareParams>,
	) -> Result<String, String>
	{
		self.registry.session_set(&params.key, &params.session)?;
		HTrace!((Level::NOTICE) "session « {} » déclarée ({} {})", params.key, params.session.application, params.session.sessionId);
		return Ok(format!("Session « {} » déclarée.", params.key));
	}

	/// Remove a declared session.
	#[tool]
	async fn session_remove(
		&self,
		Parameters(params): Parameters<KeyParams>,
	) -> Result<String, String>
	{
		self.registry.session_remove(&params.key)?;
		HTrace!((Level::NOTICE) "session « {} » supprimée", params.key);
		return Ok(format!("Session « {} » supprimée.", params.key));
	}

	/// Wake a session in the background and return immediately (recommended). Only wakes: the session receives the fixed wake message of the configuration, never content from the caller.
	#[tool]
	async fn pulse(&self, Parameters(params): Parameters<PulseParams>) -> Result<String, String>
	{
		let (session, application) = self
			.registry
			.pulseTarget_get(&params.key, params.from.as_deref())?;
		return self
			.launcher
			.pulse(&PulseRequest {
				key: &params.key,
				session: &session,
				application: &application,
				from: params.from.as_deref(),
			})
			.await;
	}

	/// Wake a session and wait for the end of its run, returning its final output. Discouraged: blocks the call and consumes the token quota of both sessions; prefer `pulse`.
	#[tool]
	async fn pulse_wait(
		&self,
		Parameters(params): Parameters<PulseWaitParams>,
	) -> Result<String, String>
	{
		let (session, application) = self
			.registry
			.pulseTarget_get(&params.key, params.from.as_deref())?;
		let request = PulseRequest {
			key: &params.key,
			session: &session,
			application: &application,
			from: params.from.as_deref(),
		};
		return self.launcher.pulse_wait(&request, params.timeoutSecs).await;
	}
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DefibrillatorServer
{
	fn get_info(&self) -> ServerConfig
	{
		return ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
			.with_server_info(Implementation::new(
				env!("CARGO_PKG_NAME"),
				env!("CARGO_PKG_VERSION"),
			))
			.with_instructions(INSTRUCTIONS);
	}
}
