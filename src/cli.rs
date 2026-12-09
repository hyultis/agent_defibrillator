//! Command line front: configuration and tests without an MCP client. Uses the same
//! registry and launcher as the MCP server.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::application::Application;
use crate::args::{Command, KeysAction, SessionAction, Switch};
use crate::channel::claude_peer::ClaudeLiveSession;
use crate::channel::codex_app_server::CodexAppServer;
use crate::channel::{Channel, DiscoveredSession};
use crate::pulse::{PulseLauncher, PulseRequest};
use crate::registry::{RegisterRequest, Registered, Registry};
use crate::session::Session;

/// Runs one command line command.
pub async fn run(
	registry: &Registry,
	launcher: &PulseLauncher,
	configDir: &Path,
	command: Command,
) -> Result<(), String>
{
	return match command
	{
		Command::Config => config_show(registry),
		Command::Doctor => doctor(registry, configDir).await,
		Command::Install { port, noService } =>
		{
			let options = crate::install::InstallOptions {
				port,
				service: !noService,
			};
			crate::install::install(configDir, &options).await
		}
		Command::Uninstall => crate::install::uninstall(configDir),
		Command::Version => unreachable!("handled before the configuration is loaded"),
		Command::Applist => applications_show(registry),
		Command::Keys { action } => match action
		{
			KeysAction::List { filter } => keys_show(registry, &filter.join(" ")),
			KeysAction::Remove { key } => key_remove(registry, None, &key),
			KeysAction::In { key, state } => flag_set(registry, &key, Some(state), None),
			KeysAction::Out { key, state } => flag_set(registry, &key, None, Some(state)),
			KeysAction::Secret { key } =>
			{
				let secret = registry.secret_renew(&key)?;
				println!(
					"Nouveau secret `from` de « {} » (affiché une seule fois) :\n{}",
					key, secret
				);
				Ok(())
			}
		},
		Command::Session {
			application,
			action,
		} =>
		{
			let target = ApplicationTarget::get(registry, &application)?;
			match action
			{
				SessionAction::List { filter } => target.list(&filter.join(" ")),
				SessionAction::Add { filter } => target.add(&filter.join(" ")),
				SessionAction::Declare {
					key,
					sessionId,
					cwd,
					description,
				} => target.declare(&key, &sessionId, &cwd, &description.join(" ")),
				SessionAction::Register {
					cwd,
					key,
					sessionId,
					description,
				} => session_register(
					registry,
					&application,
					cwd,
					key.as_deref(),
					sessionId.as_deref(),
					description.as_deref(),
				),
				SessionAction::Remove { key } => key_remove(registry, Some(&application), &key),
			}
		}
		Command::Pulse { key, from } =>
		{
			let (session, application, caller) = registry.pulseTarget_get(&key, &from)?;
			let request = PulseRequest {
				key: &key,
				session: &session,
				application: &application,
				from: &caller,
			};
			println!("{}", launcher.pulse(&request).await?);
			Ok(())
		}
		Command::PulseWait { key, from, timeout } =>
		{
			let (session, application, caller) = registry.pulseTarget_get(&key, &from)?;
			let request = PulseRequest {
				key: &key,
				session: &session,
				application: &application,
				from: &caller,
			};
			println!("{}", launcher.pulse_wait(&request, timeout).await?);
			Ok(())
		}
	};
}

/// `session <app> register`: self registration of the session active in `cwd`
/// (default: current directory).
fn session_register(
	registry: &Registry,
	application: &str,
	cwd: Option<String>,
	key: Option<&str>,
	sessionId: Option<&str>,
	description: Option<&str>,
) -> Result<(), String>
{
	let cwd = match cwd
	{
		Some(cwd) => cwd,
		None => std::env::current_dir()
			.map_err(|err| format!("dossier courant illisible : {}", err))?
			.to_string_lossy()
			.into_owned(),
	};
	let registered = registry.session_register(&RegisterRequest {
		application,
		cwd: &cwd,
		key,
		sessionId,
		description,
		verified: None,
	})?;
	println!("{}", registered_message(&registered));
	return Ok(());
}

pub fn registered_message(registered: &Registered) -> String
{
	return format!(
		"Session « {} » {} ({} {}, {}).\nTon secret `from` (garde-le pour toi, il prouve ton identité ; l'ancien ne marche plus) : {}\nUtilise-le comme `from` pour réveiller d'autres agents. Perdu : appelle à nouveau session_register.",
		registered.key,
		if registered.rebound
		{
			"re-liée à la nouvelle session"
		}
		else
		{
			"déclarée"
		},
		registered.session.application,
		registered.session.sessionId,
		registered.session.cwd,
		registered.secret
	);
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
			println!("  {} [{}{}]", key, session.flags_label().trim(), state);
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

		let key = prompt("Clé de la session", Some(&self.registry.key_suggest(&cwd)?))?;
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
		let session = Session::new(&self.name, sessionId, cwd, description);
		let secret = self.registry.session_declare(key, &session)?;
		println!(
			"Session « {} » déclarée ({} {}).\nSecret `from` de cette session (affiché une seule fois, à donner à son agent) :\n{}",
			key, self.name, sessionId, secret
		);
		return Ok(());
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
		println!("  {}", application.channel.description_get());
	}
	println!("\nSessions d'une application : ./defib session <app> list");
	return Ok(());
}

/// `remove`, `disable` or `enable` a declared key; with `application`, the key must belong to it.
fn key_remove(registry: &Registry, application: Option<&str>, key: &str) -> Result<(), String>
{
	if let Some(application) = application
	{
		registry.sessionOf_get(application, key)?;
	}
	registry.session_remove(key)?;
	println!("Session « {} » supprimée.", key);
	return Ok(());
}

fn flag_set(
	registry: &Registry,
	key: &str,
	wakeIn: Option<Switch>,
	wakeOut: Option<Switch>,
) -> Result<(), String>
{
	let on = |switch: Switch| matches!(switch, Switch::On);
	let session = registry.flags_set(key, wakeIn.map(on), wakeOut.map(on))?;
	println!(
		"Session « {} » : IN {}, OUT {}.",
		key,
		if session.wakeIn { "on" } else { "off" },
		if session.wakeOut { "on" } else { "off" }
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
			session.flags_label(),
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
	match registry.wakeBack_get()
	{
		Ok(wakeBack) => report(
			true,
			format!(
				"réveil en retour (pulse/wakeBack) : {}",
				wakeBack.unwrap_or_default().name_get()
			),
		),
		Err(value) => report(
			false,
			format!(
				"pulse/wakeBack « {} » inconnu, {} appliqué ; valeurs : {}",
				value,
				crate::pulse::WakeBack::default().name_get(),
				crate::pulse::WakeBack::NAMES.join(", ")
			),
		),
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
