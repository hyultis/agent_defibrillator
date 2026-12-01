//! Command line front: configuration and tests without an MCP client. Uses the same
//! registry and launcher as the MCP server.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::application::Application;
use crate::channel::claude_peer::ClaudeLiveSession;
use crate::channel::codex_app_server::CodexAppServer;
use crate::channel::{Channel, DiscoveredSession};
use crate::pulse::{PulseLauncher, PulseRequest};
use crate::registry::Registry;
use crate::session::Session;

pub const USAGE: &str = "commandes (sans commande : serveur MCP) :
  applist                                  applications accessibles et leur canal
  session <app> list [nom_partiel]         sessions de l'application : déclarées et
                                           trouvées sur la machine (non déclarées)
  session <app> add [nom_partiel]          déclare une session trouvée (interactif)
  session <app> declare <clé> <sessionId> <cwd> [description]
  session <app> remove|disable|enable <clé>
  keys list [nom_partiel]                  toutes les clés déclarées, toutes applications
  keys remove|disable|enable <clé>
  pulse <clé> --from <ta_clé>                       réveil détaché
  pulse-wait <clé> --from <ta_clé> [--timeout <s>]  réveil et attente
                                           (--from : clé déclarée de l'appelant, obligatoire)
  doctor                                   vérifie configuration, sessions, démon codex
                                           et commandes de repli
  config                                   fichier de configuration et son contenu
  install [--port <n>] [--no-service]      installe pour l'utilisateur : binaire et lien `defib`
                                           dans ~/.local/bin, service systemd HTTP local avec
                                           jeton (port 8766 par défaut), déclaration dans
                                           Claude Code / Claude Desktop et Codex
  uninstall                                retire service, binaire et déclarations (garde la
                                           configuration)";

/// Runs one command; `words` are the command line words after the global options.
pub async fn run(
	registry: &Registry,
	launcher: &PulseLauncher,
	configDir: &Path,
	words: &[String],
) -> Result<(), String>
{
	let words: Vec<&str> = words.iter().map(String::as_str).collect();
	return match words.as_slice()
	{
		["config"] => config_show(registry),
		["doctor"] => doctor(registry, configDir).await,
		["install", options @ ..] =>
		{
			crate::install::install(configDir, &install_optionsParse(options)?).await
		}
		["uninstall"] => crate::install::uninstall(configDir),
		["applist"] => applications_show(registry),
		["keys", "list", filter @ ..] => keys_show(registry, &filter.join(" ")),
		["keys", action @ ("remove" | "disable" | "enable"), key] =>
		{
			key_change(registry, None, action, key)
		}
		["session", application, command @ ..] =>
		{
			let target = ApplicationTarget::get(registry, application)?;
			match command
			{
				["list", filter @ ..] => target.list(&filter.join(" ")),
				["add", filter @ ..] => target.add(&filter.join(" ")),
				["declare", key, sessionId, cwd, description @ ..] =>
				{
					target.declare(key, sessionId, cwd, &description.join(" "))
				}
				[action @ ("remove" | "disable" | "enable"), key] =>
				{
					key_change(registry, Some(application), action, key)
				}
				_ => Err(format!(
					"commande de session inconnue « {} »\n\n{}",
					command.join(" "),
					USAGE
				)),
			}
		}
		["pulse", key, options @ ..] =>
		{
			let options = PulseOptions::parse(options, false)?;
			let (session, application) = registry.pulseTarget_get(key, options.from)?;
			let request = PulseRequest {
				key,
				session: &session,
				application: &application,
				from: options.from,
			};
			println!("{}", launcher.pulse(&request).await?);
			Ok(())
		}
		["pulse-wait", key, options @ ..] =>
		{
			let options = PulseOptions::parse(options, true)?;
			let (session, application) = registry.pulseTarget_get(key, options.from)?;
			let request = PulseRequest {
				key,
				session: &session,
				application: &application,
				from: options.from,
			};
			println!(
				"{}",
				launcher.pulse_wait(&request, options.timeoutSecs).await?
			);
			Ok(())
		}
		_ => Err(format!(
			"commande inconnue « {} »\n\n{}",
			words.join(" "),
			USAGE
		)),
	};
}

struct PulseOptions<'a>
{
	from: &'a str,
	timeoutSecs: Option<u64>,
}

impl<'a> PulseOptions<'a>
{
	fn parse(options: &[&'a str], withTimeout: bool) -> Result<PulseOptions<'a>, String>
	{
		let mut from = None;
		let mut timeoutSecs = None;
		let mut options = options.iter();
		while let Some(option) = options.next()
		{
			match *option
			{
				"--from" => from = Some(options.next().ok_or("--from attend une clé")?),
				"--timeout" if withTimeout =>
				{
					let value = options
						.next()
						.ok_or("--timeout attend un nombre de secondes")?;
					timeoutSecs = Some(
						value
							.parse()
							.map_err(|_| format!("--timeout invalide « {} »", value))?,
					);
				}
				other => return Err(format!("option inconnue « {} »", other)),
			}
		}
		let from =
			from.ok_or("--from <ta_clé> obligatoire : ta propre clé déclarée (voir `keys list`)")?;
		return Ok(PulseOptions { from, timeoutSecs });
	}
}

/// One application and its sessions, for the `session <app> …` commands.
struct ApplicationTarget<'a>
{
	registry: &'a Registry,
	name: String,
	application: Application,
}

impl<'a> ApplicationTarget<'a>
{
	fn get(registry: &'a Registry, name: &str) -> Result<ApplicationTarget<'a>, String>
	{
		let mut applications = registry.applications_get()?;
		let Some(application) = applications.remove(name)
		else
		{
			let names: Vec<String> = applications.into_keys().collect();
			return Err(format!(
				"application « {} » inconnue ; applications : {} (voir `applist`)",
				name,
				names.join(", ")
			));
		};
		return Ok(ApplicationTarget {
			registry,
			name: name.to_string(),
			application,
		});
	}

	fn declared_get(&self) -> Result<BTreeMap<String, Session>, String>
	{
		return Ok(self
			.registry
			.sessions_get()?
			.into_iter()
			.filter(|(_, session)| session.application == self.name)
			.collect());
	}

	/// Sessions found on the machine and not yet declared for this application.
	fn undeclared_get(&self, filter: &str) -> Result<Vec<DiscoveredSession>, String>
	{
		let declared = self.declared_get()?;
		return Ok(self
			.application
			.channel
			.sessions_discover()
			.into_iter()
			.filter(|found| {
				!declared
					.values()
					.any(|session| session.sessionId == found.sessionId)
			})
			.filter(|found| filter_matches(filter, &[&found.name, &found.cwd, &found.sessionId]))
			.collect());
	}

	fn list(&self, filter: &str) -> Result<(), String>
	{
		println!(
			"Application « {} » [{}]",
			self.name,
			self.application.channel.name_get()
		);
		let found = self.application.channel.sessions_discover();

		let declared: Vec<(String, Session)> = self
			.declared_get()?
			.into_iter()
			.filter(|(key, session)| {
				filter_matches(
					filter,
					&[key, &session.description, &session.cwd, &session.sessionId],
				)
			})
			.collect();
		println!("\nDéclarées ({}) :", declared.len());
		for (key, session) in &declared
		{
			let state = match found
				.iter()
				.find(|found| found.sessionId == session.sessionId)
			{
				Some(found) if self.application.channel == Channel::ClaudePeer =>
				{
					format!(", ouverte : {}", found.detail)
				}
				_ => String::new(),
			};
			println!(
				"  {} [{}{}]",
				key,
				if session.enabled
				{
					"activée"
				}
				else
				{
					"désactivée"
				},
				state
			);
			println!("    sessionId : {}", session.sessionId);
			println!("    dossier   : {}", session.cwd);
			if !session.description.is_empty()
			{
				println!("    {}", session.description);
			}
		}

		if self.application.channel == Channel::Command
		{
			println!(
				"\n(canal `command` : pas de découverte, déclarer avec `session {} add`)",
				self.name
			);
			return Ok(());
		}
		let undeclared = self.undeclared_get(filter)?;
		println!("\nTrouvées non déclarées ({}) :", undeclared.len());
		discovered_show(&undeclared);
		if !undeclared.is_empty()
		{
			println!(
				"\nDéclarer : ./defib session {} add [nom_partiel]",
				self.name
			);
		}
		return Ok(());
	}

	/// Interactive declaration: choice among the undeclared sessions found, or manual
	/// entry when the channel has no discovery.
	fn add(&self, filter: &str) -> Result<(), String>
	{
		let (sessionId, cwd, nameDefault) = if self.application.channel == Channel::Command
		{
			let sessionId = prompt("Identifiant de session (sessionId)", None)?;
			let currentDir = std::env::current_dir()
				.map(|dir| dir.to_string_lossy().into_owned())
				.unwrap_or_default();
			let cwd = prompt("Dossier de travail (absolu)", Some(&currentDir))?;
			(sessionId, cwd, String::new())
		}
		else
		{
			let undeclared = self.undeclared_get(filter)?;
			if undeclared.is_empty()
			{
				return Err(format!(
					"aucune session non déclarée trouvée pour « {} »{} (voir `session {} list`)",
					self.name,
					if filter.is_empty()
					{
						String::new()
					}
					else
					{
						format!(" avec « {} »", filter)
					},
					self.name
				));
			}
			discovered_show(&undeclared);
			let defaultChoice = (undeclared.len() == 1).then_some("1");
			let choice = prompt("\nNuméro de la session à déclarer", defaultChoice)?;
			let index = choice
				.parse::<usize>()
				.ok()
				.filter(|index| (1..=undeclared.len()).contains(index))
				.ok_or_else(|| format!("choix invalide « {} »", choice))?;
			let chosen = undeclared[index - 1].clone();
			(chosen.sessionId, chosen.cwd, chosen.name)
		};

		let key = prompt("Clé de la session", Some(&self.key_suggest(&cwd)?))?;
		let description = prompt("Description", Some(&nameDefault))?;
		return self.declare(&key, &sessionId, &cwd, &description);
	}

	fn declare(
		&self,
		key: &str,
		sessionId: &str,
		cwd: &str,
		description: &str,
	) -> Result<(), String>
	{
		let session = Session {
			application: self.name.clone(),
			sessionId: sessionId.to_string(),
			cwd: cwd.to_string(),
			description: description.to_string(),
			enabled: true,
		};
		self.registry.session_set(key, &session)?;
		println!(
			"Session « {} » déclarée ({} {}).",
			key, self.name, sessionId
		);
		return Ok(());
	}

	/// `<project dir>-agent`, restricted to key characters, suffixed if already taken.
	fn key_suggest(&self, cwd: &str) -> Result<String, String>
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
			format!("{}-agent", cleaned)
		};

		let existing = self.registry.sessions_get()?;
		let mut key = base.clone();
		let mut suffix = 2;
		while existing.contains_key(&key)
		{
			key = format!("{}-{}", base, suffix);
			suffix += 1;
		}
		return Ok(key);
	}
}

/// Case-insensitive substring match on any field; an empty filter matches everything.
fn filter_matches(filter: &str, fields: &[&str]) -> bool
{
	let filter = filter.trim().to_lowercase();
	return filter.is_empty()
		|| fields
			.iter()
			.any(|field| field.to_lowercase().contains(&filter));
}

fn discovered_show(sessions: &[DiscoveredSession])
{
	for (index, session) in sessions.iter().enumerate()
	{
		println!(
			"  {:>2}. {} [{}]",
			index + 1,
			if session.name.is_empty()
			{
				"(sans nom)"
			}
			else
			{
				&session.name
			},
			session.detail
		);
		println!("      sessionId : {}", session.sessionId);
		println!("      dossier   : {}", session.cwd);
	}
}

fn config_show(registry: &Registry) -> Result<(), String>
{
	let path = registry.filePath_get();
	println!("Configuration : {}\n", path);
	let content = std::fs::read_to_string(&path)
		.map_err(|err| format!("lecture de {} impossible : {}", path, err))?;
	println!("{}", content);
	return Ok(());
}

fn applications_show(registry: &Registry) -> Result<(), String>
{
	let sessions = registry.sessions_get()?;
	for (name, application) in registry.applications_get()?
	{
		let count = sessions
			.values()
			.filter(|session| session.application == name)
			.count();
		println!(
			"{} [{}] — {} session(s) déclarée(s)",
			name,
			application.channel.name_get(),
			count
		);
		println!(
			"  commande : {} {}",
			application.command,
			application.args.join(" ")
		);
		if !application.description.is_empty()
		{
			println!("  {}", application.description);
		}
	}
	println!("\nSessions d'une application : ./defib session <app> list");
	return Ok(());
}

/// `remove`, `disable` or `enable` a declared key; with `application`, the key must belong to it.
fn key_change(
	registry: &Registry,
	application: Option<&str>,
	action: &str,
	key: &str,
) -> Result<(), String>
{
	match application
	{
		Some(application) =>
		{
			registry.sessionOf_get(application, key)?;
		}
		None if !registry.sessions_get()?.contains_key(key) =>
		{
			return Err(format!("clé « {} » inconnue (voir `keys list`)", key));
		}
		None =>
		{}
	}
	if action == "remove"
	{
		registry.session_remove(key)?;
		println!("Session « {} » supprimée.", key);
		return Ok(());
	}
	let enabled = action == "enable";
	registry.session_enabledSet(key, enabled)?;
	println!(
		"Session « {} » {}.",
		key,
		if enabled { "activée" } else { "désactivée" }
	);
	return Ok(());
}

/// One line per declared key: the key, its application, and whether it is disabled.
/// No session binding (identifier, folder): any agent may wake any other by its key.
fn keys_show(registry: &Registry, filter: &str) -> Result<(), String>
{
	let sessions: Vec<(String, Session)> = registry
		.sessions_get()?
		.into_iter()
		.filter(|(key, session)| filter_matches(filter, &[key, &session.application]))
		.collect();
	if sessions.is_empty()
	{
		println!(
			"Aucune clé déclarée{} (voir `session <app> add`).",
			if filter.is_empty()
			{
				String::new()
			}
			else
			{
				format!(" pour « {} »", filter)
			}
		);
		return Ok(());
	}
	let width = sessions
		.iter()
		.map(|(key, _)| key.chars().count())
		.max()
		.unwrap_or(0);
	for (key, session) in sessions
	{
		println!(
			"{:<width$}  {}{}",
			key,
			session.application,
			if session.enabled
			{
				""
			}
			else
			{
				" (désactivée)"
			},
			width = width
		);
	}
	return Ok(());
}

fn prompt(question: &str, default: Option<&str>) -> Result<String, String>
{
	match default
	{
		Some(default) if !default.is_empty() => print!("{} [{}] : ", question, default),
		_ => print!("{} : ", question),
	}
	std::io::stdout().flush().map_err(|err| err.to_string())?;
	let mut line = String::new();
	let read = std::io::stdin()
		.read_line(&mut line)
		.map_err(|err| format!("lecture de l'entrée impossible : {}", err))?;
	if read == 0
	{
		return Err("entrée fermée".to_string());
	}
	let answer = line.trim();
	return Ok(match (answer.is_empty(), default)
	{
		(true, Some(default)) => default.to_string(),
		_ => answer.to_string(),
	});
}

/// Checks everything a pulse depends on and prints one line per check.
fn install_optionsParse(options: &[&str]) -> Result<crate::install::InstallOptions, String>
{
	let mut parsed = crate::install::InstallOptions {
		port: crate::install::PORT_DEFAULT,
		service: true,
	};
	let mut options = options.iter();
	while let Some(option) = options.next()
	{
		match *option
		{
			"--port" =>
			{
				let value = options.next().ok_or("--port attend un numéro de port")?;
				parsed.port = value
					.parse()
					.ok()
					.filter(|port| *port > 0)
					.ok_or_else(|| format!("--port invalide « {} »", value))?;
			}
			"--no-service" => parsed.service = false,
			other => return Err(format!("option inconnue « {} »", other)),
		}
	}
	return Ok(parsed);
}

async fn doctor(registry: &Registry, configDir: &Path) -> Result<(), String>
{
	let mut problems = 0;
	let mut report = |ok: bool, line: String| {
		println!("{} {}", if ok { "[ok]" } else { "[!!]" }, line);
		if !ok
		{
			problems += 1;
		}
	};

	report(true, format!("configuration : {}", registry.filePath_get()));
	for (ok, line) in crate::install::doctor_get(configDir)
	{
		report(ok, line);
	}
	let applications = registry.applications_get()?;
	let sessions = registry.sessions_get()?;
	report(
		true,
		format!(
			"{} application(s), {} session(s) déclarée(s)",
			applications.len(),
			sessions.len()
		),
	);

	for (name, application) in &applications
	{
		if application.args.is_empty()
		{
			report(
				application.channel != Channel::Command,
				format!(
					"application « {} » : pas de commande (repli désactivé)",
					name
				),
			);
			continue;
		}
		match executable_find(&application.command)
		{
			Some(path) => report(
				true,
				format!("application « {} » : commande {}", name, path.display()),
			),
			None => report(
				false,
				format!(
					"application « {} » : « {} » introuvable dans le PATH{}",
					name,
					application.command,
					if application.channel == Channel::Command
					{
						""
					}
					else
					{
						" (repli impossible)"
					}
				),
			),
		}
	}

	let live = ClaudeLiveSession::all_get();
	report(true, format!("{} session(s) Claude ouverte(s)", live.len()));
	let codexReachable = match CodexAppServer::connect().await
	{
		Ok(Some(_)) =>
		{
			report(true, "démon codex app-server joignable".to_string());
			true
		}
		Ok(None) =>
		{
			report(
				true,
				"démon codex app-server arrêté (les sessions codex utiliseront le repli)"
					.to_string(),
			);
			false
		}
		Err(err) =>
		{
			report(false, format!("démon codex app-server : {}", err));
			false
		}
	};

	for (key, session) in &sessions
	{
		if !Path::new(&session.cwd).is_dir()
		{
			report(
				false,
				format!("session « {} » : dossier {} absent", key, session.cwd),
			);
			continue;
		}
		let Some(application) = applications.get(&session.application)
		else
		{
			report(
				false,
				format!(
					"session « {} » : application « {} » non déclarée",
					key, session.application
				),
			);
			continue;
		};
		let state = match application.channel
		{
			Channel::Command => "réveil par commande".to_string(),
			Channel::ClaudePeer =>
			{
				match live.iter().find(|open| open.sessionId == session.sessionId)
				{
					Some(open) => format!(
						"session Claude ouverte (pid {}, {})",
						open.pid,
						open.status.as_deref().unwrap_or("?")
					),
					None => "session Claude fermée : réveil par repli".to_string(),
				}
			}
			Channel::CodexAppServer if codexReachable => "réveil par le démon codex".to_string(),
			Channel::CodexAppServer => "démon codex arrêté : réveil par repli".to_string(),
		};
		report(true, format!("session « {} » : {}", key, state));
	}

	println!();
	if problems == 0
	{
		println!("Aucun problème détecté.");
		return Ok(());
	}
	return Err(format!("{} problème(s) détecté(s)", problems));
}

/// `command` itself when it contains a `/`, otherwise its first match in `PATH`.
fn executable_find(command: &str) -> Option<PathBuf>
{
	if command.contains('/')
	{
		return Path::new(command).is_file().then(|| PathBuf::from(command));
	}
	return std::env::split_paths(&std::env::var_os("PATH")?)
		.map(|dir| dir.join(command))
		.find(|path| path.is_file());
}
