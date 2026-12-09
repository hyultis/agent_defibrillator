use std::sync::Arc;

use htrace::HTrace;
use htrace::components::level::Level;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;

use crate::application::PLACEHOLDERS;
use crate::caller::Identified;
use crate::pulse::{PulseLauncher, PulseRequest};
use crate::registry::{RegisterRequest, Registry};

const INSTRUCTIONS: &str = "agent_defibrillator réveille une autre session d'agent (sur un autre projet), par exemple après lui avoir déposé une demande d'information. Il ne transmet aucun contenu : la session réveillée reçoit uniquement le message de réveil fixé par la configuration. Déposer d'abord le contenu par le canal habituel (ex. Agent Mail), puis réveiller.

Avant tout : `session_register` (ton application, et ton répertoire de projet) déclare ta propre session sous une clé (conservée d'une session à l'autre). À refaire à chaque nouvelle session.

Identité : le serveur reconnaît en général ta session tout seul (Codex par l'identifiant de thread, Claude Code par son processus) ; tu n'as alors rien à garder ni à passer. Sinon, il te le dit en erreur : passe alors le secret `from` renvoyé par `session_register` (garde-le pour toi, les clés étant publiques) ; perdu, par exemple après une compaction : rappelle `session_register` (un nouveau secret remplace l'ancien).

Démarche :
1. `session_list` : sessions déclarées, par clé, avec leurs flags (`in` : accepte d'être réveillée, `out` : peut réveiller les autres).
2. `pulse` : réveille une session en arrière-plan (recommandé) ; `key` = la session à réveiller (`from` = ton secret, seulement si le serveur le demande). Le retour dit si le réveil a échoué, sans attendre la fin du tour réveillé.
3. `pulse_wait` : réveille et attend la fin de la session réveillée. Déconseillé : bloque l'appel et consomme le quota des deux sessions.

Réveil en retour : quand tu as été réveillé, réponds par le canal du message ; la dernière phrase du message de réveil dit si tu peux réveiller l'appelant en retour (réglage `pulse/wakeBack` de l'utilisateur), suis-la.

Tes réglages (secret seulement si le serveur le demande) : `session_flags` (IN / OUT), `session_remove` (retirer ta déclaration). Les autres sessions ne se gèrent que par l'utilisateur, en ligne de commande. `guide` détaille tout cela.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SelfParams
{
	/// Your secret `from` (returned by `session_register`, not a key). Not needed when the server recognizes your session by itself; required otherwise.
	#[serde(default)]
	from: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct FlagsParams
{
	/// Your secret `from` (returned by `session_register`, not a key). Not needed when the server recognizes your session by itself; required otherwise.
	#[serde(default)]
	from: Option<String>,
	/// IN: whether other sessions may wake you. Unchanged when absent.
	#[serde(default, rename = "in")]
	wakeIn: Option<bool>,
	/// OUT: whether you may wake other sessions. Unchanged when absent.
	#[serde(default, rename = "out")]
	wakeOut: Option<bool>,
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
#[serde(deny_unknown_fields)]
struct SessionRegisterParams
{
	/// Your application (see `application_list`), ex. `claude-code`, `codex`.
	application: String,
	/// Absolute directory of the project you work on (your working directory). Taken from your session when the server recognizes it; required otherwise.
	#[serde(default)]
	cwd: String,
	/// Wanted key; default: the key already declared for this application and directory, else `<directory>-agent`. Required when several agents of the same application share the directory.
	#[serde(default)]
	key: Option<String>,
	/// Your own session identifier if you know it; needed only when several sessions are active in the directory.
	#[serde(default)]
	sessionId: Option<String>,
	/// What you can answer (project, role); default: the existing description or the session name.
	#[serde(default)]
	description: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PulseParams
{
	/// Key of the session to wake (see `session_list`).
	key: String,
	/// Your secret `from` (returned by `session_register`, not a key). Not needed when the server recognizes your session by itself; required otherwise.
	#[serde(default)]
	from: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PulseWaitParams
{
	/// Key of the session to wake (see `session_list`).
	key: String,
	/// Your secret `from` (returned by `session_register`, not a key). Not needed when the server recognizes your session by itself; required otherwise.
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

/// The agent session behind a request (see `caller`): the Codex thread the client names,
/// else the process (HTTP: its loopback connection, stdio: the parent process).
fn caller_identify(context: &RequestContext<RoleServer>) -> Option<Identified>
{
	if let Some(identified) = context
		.meta
		.0
		.get("threadId")
		.and_then(|value| value.as_str())
		.and_then(crate::caller::codex_identify)
	{
		return Some(identified);
	}
	let Some(parts) = context.extensions.get::<axum::http::request::Parts>()
	else
	{
		return crate::caller::stdio_identify();
	};
	let axum::extract::ConnectInfo(peer) = parts
		.extensions
		.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()?;
	let serverPort = parts
		.headers
		.get("host")
		.and_then(|host| host.to_str().ok())
		.and_then(|host| host.rsplit_once(':'))
		.and_then(|(_, port)| port.parse::<u16>().ok())?;
	return crate::caller::http_identify(*peer, serverPort);
}

/// How the caller was recognized, for the traces.
fn caller_describe(identified: Option<&Identified>) -> String
{
	return match identified
	{
		Some(identified) => format!(
			"session {} ({}, {})",
			identified.sessionId, identified.source, identified.cwd
		),
		None => "appelant non reconnu".to_string(),
	};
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
			"{}\n\nConcepts :\n- application : comment relancer une session d'un outil d'agent, définie uniquement dans le fichier de configuration. `command` est l'exécutable (lancé sans shell), `args` ses arguments avec placeholders :\n{}\n  Accolades littérales : `{{{{` et `}}}}`.\n- session : clé explicite unique → application + `sessionId` (identifiant propre à l'application, ex. l'uuid de `claude --resume`) + `cwd` (répertoire absolu du projet) + description.\n\nDéclarer sa propre session : `session_register` avec ton application et ton répertoire de projet ; le serveur trouve ta session (la seule de ce répertoire, sinon la seule active ; `sessionId` en cas d'ambiguïté), reprend la clé déjà déclarée pour ce répertoire, sinon `<répertoire>-agent`, et te renvoie un nouveau secret `from`. À appeler au début de chaque session, par exemple sur consigne du fichier d'instructions du projet (AGENTS.md, CLAUDE.md). Identité ensuite : le serveur reconnaît en général ta session tout seul (Codex : l'identifiant de thread de chaque requête ; Claude Code : son processus, sous Linux et macOS) ; sinon il demande le secret `from` en erreur. Une session ni reconnue ni munie d'un secret valide peut être réveillée mais ne peut réveiller personne.\n\nMessage de réveil reçu par la session (configuration `pulse/wakeMessage`, suivi de la règle de réveil en retour `pulse/wakeBack` = {}) :\n{} {}\nLa sortie d'un `pulse` détaché est journalisée sur le serveur ; `pulse_wait` attend au plus {} s.",
			INSTRUCTIONS,
			placeholders.join("\n"),
			self.launcher.settings_get().wakeBack.name_get(),
			self.launcher.settings_get().wakeMessage,
			self.launcher.settings_get().wakeBack.sentence_get(),
			self.launcher.settings_get().waitTimeoutSecs
		);
	}

	/// List declared applications and how each one resumes a session. Applications are defined only in the configuration file, by the user.
	#[tool]
	async fn application_list(&self) -> Result<String, String>
	{
		let mut result = serde_json::Map::new();
		for (name, application) in self.registry.applications_get()?
		{
			let mut value = serde_json::to_value(&application)
				.map_err(|err| format!("sérialisation impossible : {}", err))?;
			value["description"] = serde_json::json!(application.channel.description_get());
			result.insert(name, value);
		}
		return json_pretty(&result);
	}

	/// List the declared sessions by key, with their application, project directory, description and flags (`in`: may be woken, `out`: may wake others).
	#[tool]
	async fn session_list(&self) -> Result<String, String>
	{
		let sessions: Vec<serde_json::Value> = self
			.registry
			.sessions_get()?
			.iter()
			.map(|(key, session)| session.public_get(key))
			.collect();
		return json_pretty(&sessions);
	}

	/// List the sessions found on this machine for each application (open Claude Code / Claude Desktop sessions, recent Codex threads) with their `sessionId`, project directory, name and the keys already declaring them (to pick your `sessionId` for `session_register` when several sessions share a directory).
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

	/// Declare your own session so other agents can wake you: finds your session of `application` running in `cwd` and binds it to a key (kept across restarts: call it again in each new session). Returns your key and a new secret `from` (keep it private: it proves your identity when you wake others; the previous secret stops working).
	#[tool]
	async fn session_register(
		&self,
		Parameters(params): Parameters<SessionRegisterParams>,
		context: RequestContext<RoleServer>,
	) -> Result<String, String>
	{
		let identified = caller_identify(&context);
		let registered = self.registry.session_register(&RegisterRequest {
			application: &params.application,
			cwd: &params.cwd,
			key: params.key.as_deref(),
			sessionId: params.sessionId.as_deref(),
			description: params.description.as_deref(),
			verified: identified.as_ref(),
		})?;
		HTrace!((Level::NOTICE) "session « {} » auto-déclarée ({} {}{}) ; {}", registered.key, registered.session.application, registered.session.sessionId, if registered.rebound { ", re-liée" } else { "" }, caller_describe(identified.as_ref()));
		return Ok(crate::cli::registered_message(&registered));
	}

	/// Remove your own session declaration (you are recognized by the server, or prove it with your secret `from`). Other sessions are managed by the user, from the command line.
	#[tool]
	async fn session_remove(
		&self,
		Parameters(params): Parameters<SelfParams>,
		context: RequestContext<RoleServer>,
	) -> Result<String, String>
	{
		let (key, _) = self
			.registry
			.caller_resolve(caller_identify(&context).as_ref(), params.from.as_deref())?;
		self.registry.session_remove(&key)?;
		HTrace!((Level::NOTICE) "session « {} » retirée par elle-même", key);
		return Ok(format!("Session « {} » supprimée.", key));
	}

	/// Set your own flags (you are recognized by the server, or prove it with your secret `from`): `in` = other sessions may wake you, `out` = you may wake others. Absent flags are unchanged.
	#[tool]
	async fn session_flags(
		&self,
		Parameters(params): Parameters<FlagsParams>,
		context: RequestContext<RoleServer>,
	) -> Result<String, String>
	{
		let (key, _) = self
			.registry
			.caller_resolve(caller_identify(&context).as_ref(), params.from.as_deref())?;
		let session = self
			.registry
			.flags_set(&key, params.wakeIn, params.wakeOut)?;
		HTrace!((Level::NOTICE) "session « {} » : IN {}, OUT {}", key, session.wakeIn, session.wakeOut);
		return Ok(format!(
			"Session « {} » : IN {}, OUT {}.",
			key,
			if session.wakeIn { "on" } else { "off" },
			if session.wakeOut { "on" } else { "off" }
		));
	}

	/// Wake a session in the background and return immediately (recommended). Only wakes: the session receives the fixed wake message of the configuration, never content from the caller. When a session woke you, answer through the message channel and wake it back only as the last sentence of your wake message allows.
	#[tool]
	async fn pulse(
		&self,
		Parameters(params): Parameters<PulseParams>,
		context: RequestContext<RoleServer>,
	) -> Result<String, String>
	{
		let identified = caller_identify(&context);
		HTrace!((Level::NOTICE) "pulse vers « {} » : {}", params.key, caller_describe(identified.as_ref()));
		let (from, caller) = self
			.registry
			.caller_resolve(identified.as_ref(), params.from.as_deref())?;
		let (session, application, caller) =
			self.registry.pulseTarget_getFor(&params.key, from, caller)?;
		return self
			.launcher
			.pulse(&PulseRequest {
				key: &params.key,
				session: &session,
				application: &application,
				from: &caller,
			})
			.await;
	}

	/// Wake a session and wait for the end of its run, returning its final output. Discouraged: blocks the call and consumes the token quota of both sessions; prefer `pulse`.
	#[tool]
	async fn pulse_wait(
		&self,
		Parameters(params): Parameters<PulseWaitParams>,
		context: RequestContext<RoleServer>,
	) -> Result<String, String>
	{
		let identified = caller_identify(&context);
		HTrace!((Level::NOTICE) "pulse_wait vers « {} » : {}", params.key, caller_describe(identified.as_ref()));
		let (from, caller) = self
			.registry
			.caller_resolve(identified.as_ref(), params.from.as_deref())?;
		let (session, application, caller) =
			self.registry.pulseTarget_getFor(&params.key, from, caller)?;
		let request = PulseRequest {
			key: &params.key,
			session: &session,
			application: &application,
			from: &caller,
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
