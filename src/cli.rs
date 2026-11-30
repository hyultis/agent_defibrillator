//! Command line front: configuration and tests without an MCP client. Uses the same
//! registry and launcher as the MCP server.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::channel::Channel;
use crate::channel::claude_peer::ClaudeLiveSession;
use crate::channel::codex_app_server::CodexAppServer;
use crate::pulse::{PulseLauncher, PulseRequest};
use crate::registry::Registry;
use crate::session::Session;

pub const USAGE: &str = "commandes (sans commande : serveur MCP) :
  config                     fichier de configuration et son contenu
  doctor                     vérifie la configuration, les sessions Claude ouvertes,
                             le démon codex et les commandes de repli
  app list                   applications et canaux de réveil
  session list               sessions déclarées
  session discover           sessions Claude ouvertes sur la machine
  session add                déclare une session Claude ouverte (interactif)
  session declare <clé> <application> <sessionId> <cwd> [description]
  session remove <clé>
  pulse <clé> [--from <clé>]                       réveil détaché
  pulse-wait <clé> [--from <clé>] [--timeout <s>]  réveil et attente";

/// Runs one command; `words` are the command line words after the global options.
pub async fn run(
	registry: &Registry,
	launcher: &PulseLauncher,
	words: &[String],
) -> Result<(), String>
{
	let words: Vec<&str> = words.iter().map(String::as_str).collect();
	return match words.as_slice()
	{
		["config"] => config_show(registry),
		["doctor"] => doctor(registry).await,
		["app", "list"] => applications_show(registry),
		["session", "list"] => sessions_show(registry),
		["session", "discover"] => discover_show(registry),
		["session", "add"] => session_add(registry),
		[
			"session",
			"declare",
			key,
			application,
			sessionId,
			cwd,
			description @ ..,
		] =>
		{
			let session = Session {
				application: application.to_string(),
				sessionId: sessionId.to_string(),
				cwd: cwd.to_string(),
				description: description.join(" "),
			};
			registry.session_set(key, &session)?;
			println!("Session « {} » déclarée.", key);
			Ok(())
		}
		["session", "remove", key] =>
		{
			registry.session_remove(key)?;
			println!("Session « {} » supprimée.", key);
			Ok(())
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
	from: Option<&'a str>,
	timeoutSecs: Option<u64>,
}

impl<'a> PulseOptions<'a>
{
	fn parse(options: &[&'a str], withTimeout: bool) -> Result<PulseOptions<'a>, String>
	{
		let mut parsed = PulseOptions {
			from: None,
			timeoutSecs: None,
		};
		let mut options = options.iter();
		while let Some(option) = options.next()
		{
			match *option
			{
				"--from" => parsed.from = Some(options.next().ok_or("--from attend une clé")?),
				"--timeout" if withTimeout =>
				{
					let value = options
						.next()
						.ok_or("--timeout attend un nombre de secondes")?;
					parsed.timeoutSecs = Some(
						value
							.parse()
							.map_err(|_| format!("--timeout invalide « {} »", value))?,
					);
				}
				other => return Err(format!("option inconnue « {} »", other)),
			}
		}
		return Ok(parsed);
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
	for (name, application) in registry.applications_get()?
	{
		println!("{} [{}]", name, channel_name(application.channel));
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
	return Ok(());
}

fn sessions_show(registry: &Registry) -> Result<(), String>
{
	let sessions = registry.sessions_get()?;
	if sessions.is_empty()
	{
		println!("Aucune session déclarée (voir `session add` ou `session declare`).");
	}
	for (key, session) in sessions
	{
		println!("{} → {} {}", key, session.application, session.sessionId);
		println!("  dossier : {}", session.cwd);
		if !session.description.is_empty()
		{
			println!("  {}", session.description);
		}
	}
	return Ok(());
}

/// Open Claude sessions, numbered, with the keys already declaring them.
fn discover_show(registry: &Registry) -> Result<(), String>
{
	let live = ClaudeLiveSession::all_get();
	if live.is_empty()
	{
		println!("Aucune session Claude ouverte trouvée.");
	}
	let declared = registry.sessions_get()?;
	for (index, session) in live.iter().enumerate()
	{
		let keys: Vec<&str> = declared
			.iter()
			.filter(|(_, declared)| declared.sessionId == session.sessionId)
			.map(|(key, _)| key.as_str())
			.collect();
		println!(
			"{:>2}. {} [{}, {}, pid {}]",
			index + 1,
			session.name.as_deref().unwrap_or("(sans nom)"),
			session.entrypoint.as_deref().unwrap_or("?"),
			session.status.as_deref().unwrap_or("?"),
			session.pid
		);
		println!("    sessionId : {}", session.sessionId);
		println!("    dossier   : {}", session.cwd);
		if !keys.is_empty()
		{
			println!("    déclarée  : {}", keys.join(", "));
		}
	}
	return Ok(());
}

/// Interactive declaration of an open Claude session.
fn session_add(registry: &Registry) -> Result<(), String>
{
	let application = registry
		.applications_get()?
		.into_iter()
		.find(|(_, application)| application.channel == Channel::ClaudePeer)
		.map(|(name, _)| name)
		.ok_or("aucune application de canal `claude-peer` dans la configuration")?;
	let live = ClaudeLiveSession::all_get();
	if live.is_empty()
	{
		return Err(
			"aucune session Claude ouverte : ouvrir la session à déclarer puis relancer"
				.to_string(),
		);
	}
	discover_show(registry)?;

	let choice = prompt("\nNuméro de la session à déclarer", None)?;
	let index = choice
		.parse::<usize>()
		.ok()
		.filter(|index| (1..=live.len()).contains(index))
		.ok_or_else(|| format!("choix invalide « {} »", choice))?;
	let chosen = &live[index - 1];

	let keyDefault = key_suggest(chosen);
	let key = prompt("Clé de la session", Some(&keyDefault))?;
	let descriptionDefault = chosen.name.clone().unwrap_or_default();
	let description = prompt("Description", Some(&descriptionDefault))?;

	let session = Session {
		application: application.clone(),
		sessionId: chosen.sessionId.clone(),
		cwd: chosen.cwd.clone(),
		description,
	};
	registry.session_set(&key, &session)?;
	println!(
		"Session « {} » déclarée ({} {}).",
		key, application, session.sessionId
	);
	return Ok(());
}

/// `<project dir>-agent`, restricted to the characters of a key.
fn key_suggest(session: &ClaudeLiveSession) -> String
{
	let project = Path::new(&session.cwd)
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
	return if cleaned.is_empty()
	{
		"session-agent".to_string()
	}
	else
	{
		format!("{}-agent", cleaned)
	};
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
async fn doctor(registry: &Registry) -> Result<(), String>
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

fn channel_name(channel: Channel) -> &'static str
{
	return match channel
	{
		Channel::Command => "command",
		Channel::ClaudePeer => "claude-peer",
		Channel::CodexAppServer => "codex-app-server",
	};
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
