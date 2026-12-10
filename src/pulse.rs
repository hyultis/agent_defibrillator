use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use htrace::HTrace;
use htrace::components::level::Level;
use tokio::process::Command;

use crate::application::Application;
use crate::channel::Channel;
use crate::channel::claude_peer::ClaudeLiveSession;
use crate::channel::codex_app_server::CodexAppServer;
use crate::session::Session;

/// Windows process creation flags (`CreateProcessW`).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Previous default wake messages, replaced by the current default when still in use.
pub const WAKE_MESSAGE_OLD: &[&str] = &[
	"[agent_defibrillator] Automatic wake-up requested by session \"{from}\". Carry out what your existing instructions plan for such a wake-up. Answer through the usual channel; do not wake \"{from}\" back unless explicitly asked.",
	"[agent_defibrillator] Automatic wake-up requested by session \"{from}\". Carry out what your existing instructions plan for such a wake-up. Answer through the usual channel; do not wake \"{from}\" back unless it explicitly asks for it or the human user of this session has interacted with you since this wake-up.",
];

/// Whether a woken session may wake its caller back (`pulse/wakeBack`). Told to the woken
/// agent in the wake message: the server cannot see what its user does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WakeBack
{
	/// Never, even when asked.
	No,
	/// Freely, when the answer needs the caller's attention.
	Yes,
	/// Only when the caller's message asks for it, or once the human user of the woken
	/// session has interacted with it since the wake-up.
	#[default]
	OnlyAskOrUser,
}

impl WakeBack
{
	pub const NAMES: [&str; 3] = ["NO", "YES", "ONLY_ASK_OR_USER"];

	pub fn parse(value: &str) -> Option<WakeBack>
	{
		return match value.trim().to_ascii_uppercase().as_str()
		{
			"NO" => Some(WakeBack::No),
			"YES" => Some(WakeBack::Yes),
			"ONLY_ASK_OR_USER" => Some(WakeBack::OnlyAskOrUser),
			_ => None,
		};
	}

	pub fn name_get(self) -> &'static str
	{
		return match self
		{
			WakeBack::No => "NO",
			WakeBack::Yes => "YES",
			WakeBack::OnlyAskOrUser => "ONLY_ASK_OR_USER",
		};
	}

	/// Sentence appended to the wake message; `{from}` is the caller key.
	pub fn sentence_get(self) -> &'static str
	{
		return match self
		{
			WakeBack::No => "Do not wake \"{from}\" back, even if asked.",
			WakeBack::Yes => "You may wake \"{from}\" back when your answer needs its attention.",
			WakeBack::OnlyAskOrUser => "Do not wake \"{from}\" back unless it explicitly asks for it or the human user of this session has interacted with you since this wake-up.",
		};
	}
}

/// Wake message and limits of `pulse_wait`, stored under `pulse/` in the configuration.
pub struct PulseSettings
{
	/// Only message ever sent to a woken session, followed by the `wakeBack` sentence;
	/// `{from}` is replaced by the caller key.
	pub wakeMessage: String,
	/// Wake-back rule told to the woken session.
	pub wakeBack: WakeBack,
	/// Maximum wait of `pulse_wait`, in seconds (a requested timeout is capped to it).
	pub waitTimeoutSecs: u64,
	/// Maximum output returned by `pulse_wait`, in bytes (the end of the output is kept).
	pub maxOutputBytes: u64,
	/// Minimum delay between two wakes of the same session, in seconds (stops wake
	/// loops and floods that would burn the woken agent's quota).
	pub minIntervalSecs: u64,
}

impl Default for PulseSettings
{
	fn default() -> Self
	{
		return PulseSettings {
			wakeMessage: "[agent_defibrillator] Automatic wake-up requested by session \"{from}\". Carry out what your existing instructions plan for such a wake-up. Answer through the usual channel.".to_string(),
			wakeBack: WakeBack::default(),
			waitTimeoutSecs: 600,
			maxOutputBytes: 20_000,
			minIntervalSecs: 30,
		};
	}
}

/// What to wake, and who asks for it.
pub struct PulseRequest<'a>
{
	pub key: &'a str,
	pub session: &'a Session,
	pub application: &'a Application,
	/// Declared key of the calling session.
	pub from: &'a str,
}

impl PulseRequest<'_>
{
	/// The configured wake message only: no caller content reaches the woken session.
	/// Stamped with the wake time, so two wakes are never identical (Claude Code drops
	/// a peer message identical to the previous one from the same sender).
	fn message_get(&self, settings: &PulseSettings) -> String
	{
		let now = time::OffsetDateTime::now_utc()
			.format(time::macros::format_description!(
				"[year]-[month]-[day] [hour]:[minute]:[second].[subsecond digits:3] UTC"
			))
			.unwrap_or_default();
		return format!(
			"{} {}\n\n(agent_defibrillator, wake-up at {})",
			settings.wakeMessage.trim_end().replace("{from}", self.from),
			settings.wakeBack.sentence_get().replace("{from}", self.from),
			now
		);
	}

	fn command_build(&self, message: &str) -> Result<Command, String>
	{
		let args = self.application.args_build(&[
			("sessionId", &self.session.sessionId),
			("message", message),
			("cwd", &self.session.cwd),
			("key", self.key),
			("from", self.from),
		])?;

		// `claude` of Claude Desktop is not in PATH: resolved here rather than by the OS
		let program = crate::application::executable_find(&self.application.command)
			.unwrap_or_else(|| PathBuf::from(&self.application.command));
		// Windows runs a .cmd / .bat script through cmd.exe, which would parse the
		// wake message: a native executable only
		let isScript = program
			.extension()
			.and_then(|extension| extension.to_str())
			.is_some_and(|extension| {
				extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
			});
		if isScript
		{
			return Err(format!(
				"« {} » est un script {} : il passerait par cmd.exe, refusé ; installer la version native (.exe)",
				self.application.command,
				program.display()
			));
		}
		let mut command = Command::new(program);
		command
			.args(args)
			.current_dir(&self.session.cwd)
			.stdin(Stdio::null());
		// no console window for the woken agent
		#[cfg(windows)]
		command.creation_flags(CREATE_NO_WINDOW);
		return Ok(command);
	}

	/// A live channel is unavailable: the command is a fallback, only if one is configured.
	fn fallback_check(&self, reason: &str) -> Result<(), String>
	{
		if self.application.args.is_empty()
		{
			return Err(format!(
				"« {} » : {}, et l'application « {} » n'a pas de commande de repli (`args` vide)",
				self.key, reason, self.session.application
			));
		}
		HTrace!((Level::NOTICE) "pulse « {} » : {}, repli sur la commande", self.key, reason);
		return Ok(());
	}
}

/// Wakes sessions through their application channel and refuses to wake a session
/// already being woken by this process.
pub struct PulseLauncher
{
	logDir: PathBuf,
	settings: PulseSettings,
	running: Arc<Mutex<HashSet<String>>>,
	/// Last wake of each session (`application/sessionId`), for `minIntervalSecs`.
	lastWake: Mutex<HashMap<String, Instant>>,
}

/// Longest wait for an idle Claude session to start a turn after a wake.
const CLAUDE_ACK_LIMIT: Duration = Duration::from_secs(5);

/// A detached command still running after this is considered started; an earlier
/// failure is reported to the caller.
const EARLY_EXIT_WAIT: Duration = Duration::from_secs(3);

/// Pulse logs older than this are removed when the launcher starts.
const LOG_RETENTION: Duration = Duration::from_secs(14 * 24 * 3600);

impl PulseLauncher
{
	pub fn new(logDir: PathBuf, settings: PulseSettings) -> Result<PulseLauncher, String>
	{
		std::fs::create_dir_all(&logDir)
			.map_err(|err| format!("impossible de créer {} : {}", logDir.display(), err))?;
		logs_purge(&logDir);
		return Ok(PulseLauncher {
			logDir,
			settings,
			running: Default::default(),
			lastWake: Default::default(),
		});
	}

	pub fn settings_get(&self) -> &PulseSettings
	{
		return &self.settings;
	}

	/// Detached wake: returns as soon as the session has been reached.
	pub async fn pulse(&self, request: &PulseRequest<'_>) -> Result<String, String>
	{
		let guard = self.running_acquire(request)?;
		cwd_check(request)?;
		let message = request.message_get(&self.settings);

		match request.application.channel
		{
			Channel::Command => return self.command_detached(request, &message, guard, "").await,
			Channel::ClaudePeer =>
			{
				let Some(live) = ClaudeLiveSession::find(&request.session.sessionId)
				else
				{
					request.fallback_check("session Claude non ouverte")?;
					return self
						.command_detached(
							request,
							&message,
							guard,
							"session Claude non ouverte, relancée par la commande : ",
						)
						.await;
				};
				let sentAt = millis_now() as f64;
				live.wake(&message).await?;
				HTrace!((Level::NOTICE) "pulse « {} » : message déposé dans la session Claude pid {}", request.key, live.pid);
				if live.status.as_deref() != Some("idle")
				{
					return Ok(format!(
						"Session « {} » occupée (pid {}) : message déposé, traité à la fin de son tour en cours (pas de confirmation possible tant qu'elle travaille).",
						request.key, live.pid
					));
				}
				if !live.wakeAck_wait(sentAt, CLAUDE_ACK_LIMIT).await
				{
					HTrace!((Level::WARNING) "pulse « {} » : la session Claude pid {} n'a pas réagi", request.key, live.pid);
					return Err(format!(
						"réveil de « {} » non confirmé : la session Claude (pid {}) n'a pas démarré de tour en {} s. Message refusé (jeton, protocole) ou session bloquée (dialogue en attente ?).",
						request.key,
						live.pid,
						CLAUDE_ACK_LIMIT.as_secs()
					));
				}
				return Ok(format!(
					"Session « {} » réveillée : la session Claude (pid {}) a démarré un tour.",
					request.key, live.pid
				));
			}
			Channel::CodexAppServer =>
			{
				let Some(mut codex) = CodexAppServer::connect().await?
				else
				{
					request.fallback_check("démon codex app-server injoignable")?;
					return self
						.command_detached(
							request,
							&message,
							guard,
							"démon codex injoignable, relancée par la commande : ",
						)
						.await;
				};
				let turnId = codex
					.turn_start(&request.session.sessionId, &message)
					.await?;
				HTrace!((Level::NOTICE) "pulse « {} » : tour codex {} démarré", request.key, turnId);

				// keep the connection until the end of the turn, within the wait limit
				let key = request.key.to_string();
				let threadId = request.session.sessionId.clone();
				let limit = Duration::from_secs(self.settings.waitTimeoutSecs);
				let turnIdKept = turnId.clone();
				tokio::spawn(async move {
					match tokio::time::timeout(limit, codex.turnEnd_wait(&threadId, &turnIdKept))
						.await
					{
						Ok(Ok(_)) => HTrace!("pulse « {} » : tour codex terminé", key),
						Ok(Err(err)) => HTrace!((Level::WARNING) "pulse « {} » : {}", key, err),
						Err(_) => HTrace!(
							"pulse « {} » : tour codex toujours en cours après {:?}, suivi abandonné",
							key,
							limit
						),
					}
					drop(guard);
				});
				return Ok(format!(
					"Session « {} » réveillée : tour codex {} démarré via le démon app-server.",
					request.key, turnId
				));
			}
		}
	}

	/// Synchronous wake: waits for the end of the woken run (bounded by the timeout).
	pub async fn pulse_wait(
		&self,
		request: &PulseRequest<'_>,
		timeoutSecs: Option<u64>,
	) -> Result<String, String>
	{
		let _guard = self.running_acquire(request)?;
		cwd_check(request)?;
		let message = request.message_get(&self.settings);
		let timeoutSecs = timeoutSecs
			.unwrap_or(self.settings.waitTimeoutSecs)
			.clamp(1, self.settings.waitTimeoutSecs);
		let limit = Duration::from_secs(timeoutSecs);
		HTrace!((Level::NOTICE) "pulse_wait « {} » (timeout {} s)", request.key, timeoutSecs);

		match request.application.channel
		{
			Channel::Command => return self.command_wait(request, &message, limit).await,
			Channel::ClaudePeer =>
			{
				let Some(live) = ClaudeLiveSession::find(&request.session.sessionId)
				else
				{
					request.fallback_check("session Claude non ouverte")?;
					return self.command_wait(request, &message, limit).await;
				};
				let since = millis_now() as f64;
				live.wake(&message).await?;
				return match tokio::time::timeout(limit, live.turnEnd_wait(since)).await
				{
					Ok(Ok(())) => Ok(format!(
						"La session Claude « {} » (pid {}) a traité le réveil et terminé son tour. Ce canal ne transmet pas sa réponse : elle répond par ses propres moyens (ex. Agent Mail).",
						request.key, live.pid
					)),
					Ok(Err(err)) => Err(err),
					Err(_) => Err(format!(
						"la session Claude « {} » n'a pas terminé son tour en {} s (le message reste déposé)",
						request.key, timeoutSecs
					)),
				};
			}
			Channel::CodexAppServer =>
			{
				let Some(mut codex) = CodexAppServer::connect().await?
				else
				{
					request.fallback_check("démon codex app-server injoignable")?;
					return self.command_wait(request, &message, limit).await;
				};
				let turnId = codex
					.turn_start(&request.session.sessionId, &message)
					.await?;
				return match tokio::time::timeout(
					limit,
					codex.turnEnd_wait(&request.session.sessionId, &turnId),
				)
				.await
				{
					Ok(Ok(answer)) => Ok(output_tail(
						answer.as_bytes(),
						self.settings.maxOutputBytes as usize,
					)),
					Ok(Err(err)) => Err(err),
					Err(_) => Err(format!(
						"le tour codex {} de « {} » n'est pas terminé en {} s (il continue dans le démon)",
						turnId, request.key, timeoutSecs
					)),
				};
			}
		}
	}

	/// Runs the command detached: own process group, survives this server, output in
	/// `<logDir>/<key>_<millis>.log`. `note` prefixes the result (fallback reason).
	async fn command_detached(
		&self,
		request: &PulseRequest<'_>,
		message: &str,
		guard: RunningGuard,
		note: &str,
	) -> Result<String, String>
	{
		let mut command = request.command_build(message)?;
		let logPath = self
			.logDir
			.join(format!("{}_{}.log", request.key, millis_now()));
		let log = std::fs::File::create(&logPath)
			.map_err(|err| format!("impossible de créer {} : {}", logPath.display(), err))?;
		let logErr = log
			.try_clone()
			.map_err(|err| format!("impossible de dupliquer {} : {}", logPath.display(), err))?;
		command.stdout(log).stderr(logErr).kill_on_drop(false);
		#[cfg(unix)]
		command.process_group(0);
		#[cfg(windows)]
		command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);

		let mut child = command.spawn().map_err(|err| {
			format!(
				"impossible de lancer « {} » : {}",
				request.application.command, err
			)
		})?;
		let pid = child.id().unwrap_or(0);
		HTrace!((Level::NOTICE) "pulse « {} » lancé (pid {}, journal {})", request.key, pid, logPath.display());

		// an immediate failure (bad arguments, unknown session…) is reported now
		if let Ok(status) = tokio::time::timeout(EARLY_EXIT_WAIT, child.wait()).await
		{
			let status =
				status.map_err(|err| format!("attente de « {} » : {}", request.key, err))?;
			HTrace!("pulse « {} » terminé : {}", request.key, status);
			if !status.success()
			{
				let tail = std::fs::read(&logPath)
					.map(|bytes| output_tail(&bytes, 2000))
					.unwrap_or_default();
				return Err(format!(
					"{}réveil de « {} » échoué : la commande s'est arrêtée aussitôt ({}).\n{}",
					note, request.key, status, tail
				));
			}
			return Ok(format!(
				"{}Session « {} » : la commande s'est terminée sans erreur ({}). Sortie dans {}.",
				note,
				request.key,
				status,
				logPath.display()
			));
		}

		let key = request.key.to_string();
		tokio::spawn(async move {
			match child.wait().await
			{
				Ok(status) => HTrace!("pulse « {} » terminé : {}", key, status),
				Err(err) =>
				{
					HTrace!((Level::WARNING) "pulse « {} » : attente du processus impossible : {}", key, err)
				}
			}
			drop(guard);
		});

		return Ok(format!(
			"{}Session « {} » réveillée en arrière-plan (pid {}). Sortie écrite dans {}.",
			note,
			request.key,
			pid,
			logPath.display()
		));
	}

	/// Runs the command and waits for its end (killed on timeout or cancellation).
	async fn command_wait(
		&self,
		request: &PulseRequest<'_>,
		message: &str,
		limit: Duration,
	) -> Result<String, String>
	{
		let mut command = request.command_build(message)?;
		command
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.kill_on_drop(true);
		let child = command.spawn().map_err(|err| {
			format!(
				"impossible de lancer « {} » : {}",
				request.application.command, err
			)
		})?;

		let output = match tokio::time::timeout(limit, child.wait_with_output()).await
		{
			Ok(Ok(output)) => output,
			Ok(Err(err)) => return Err(format!("attente du processus impossible : {}", err)),
			Err(_) =>
			{
				HTrace!((Level::WARNING) "pulse_wait « {} » : timeout de {:?}, processus arrêté", request.key, limit);
				return Err(format!(
					"pas de réponse de « {} » en {} s : processus arrêté",
					request.key,
					limit.as_secs()
				));
			}
		};
		HTrace!("pulse_wait « {} » terminé : {}", request.key, output.status);

		let maxBytes = self.settings.maxOutputBytes as usize;
		let stdout = output_tail(&output.stdout, maxBytes);
		if !output.status.success()
		{
			let stderr = output_tail(&output.stderr, maxBytes);
			return Err(format!(
				"« {} » s'est terminé en échec ({}).\n--- stdout ---\n{}\n--- stderr ---\n{}",
				request.key, output.status, stdout, stderr
			));
		}
		return Ok(stdout);
	}

	/// Refuses a session already being woken, or woken less than `minIntervalSecs`
	/// ago (keyed by the session itself, whatever the key used).
	fn running_acquire(&self, request: &PulseRequest) -> Result<RunningGuard, String>
	{
		let target = format!(
			"{}/{}",
			request.session.application, request.session.sessionId
		);
		let minInterval = Duration::from_secs(self.settings.minIntervalSecs);
		{
			let mut lastWake = self.lastWake.lock().unwrap_or_else(PoisonError::into_inner);
			lastWake.retain(|_, at| at.elapsed() < minInterval);
			if let Some(at) = lastWake.get(&target)
			{
				return Err(format!(
					"la session « {} » a déjà été réveillée il y a {} s : réveil refusé pendant encore {} s (un message déjà déposé sera lu à son prochain réveil)",
					request.key,
					at.elapsed().as_secs(),
					minInterval.saturating_sub(at.elapsed()).as_secs().max(1)
				));
			}
			let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
			if !running.insert(target.clone())
			{
				return Err(format!(
					"la session « {} » est déjà en cours de réveil",
					request.key
				));
			}
			lastWake.insert(target.clone(), Instant::now());
		}
		return Ok(RunningGuard {
			running: self.running.clone(),
			key: target,
		});
	}
}

/// Removes pulse logs older than `LOG_RETENTION` (best effort).
fn logs_purge(logDir: &Path)
{
	let Ok(entries) = std::fs::read_dir(logDir)
	else
	{
		return;
	};
	for entry in entries.flatten()
	{
		let old = entry
			.metadata()
			.and_then(|meta| meta.modified())
			.ok()
			.and_then(|modified| modified.elapsed().ok())
			.is_some_and(|age| age > LOG_RETENTION);
		if old && entry.path().extension().is_some_and(|ext| ext == "log")
		{
			let _ = std::fs::remove_file(entry.path());
		}
	}
}

fn cwd_check(request: &PulseRequest) -> Result<(), String>
{
	if !Path::new(&request.session.cwd).is_dir()
	{
		return Err(format!(
			"le répertoire de travail « {} » de la session « {} » n'existe pas",
			request.session.cwd, request.key
		));
	}
	return Ok(());
}

/// Marks a session as being woken until dropped.
struct RunningGuard
{
	running: Arc<Mutex<HashSet<String>>>,
	key: String,
}

impl Drop for RunningGuard
{
	fn drop(&mut self)
	{
		self.running
			.lock()
			.unwrap_or_else(PoisonError::into_inner)
			.remove(&self.key);
	}
}

fn millis_now() -> u128
{
	return SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_millis())
		.unwrap_or(0);
}

/// Last `maxBytes` of a process output, cut on a character boundary.
fn output_tail(bytes: &[u8], maxBytes: usize) -> String
{
	let text = String::from_utf8_lossy(bytes);
	let text = text.trim_end();
	if text.len() <= maxBytes
	{
		return text.to_string();
	}
	let mut start = text.len() - maxBytes;
	while !text.is_char_boundary(start)
	{
		start += 1;
	}
	return format!("[… {} octets tronqués …]\n{}", start, &text[start..]);
}

#[cfg(test)]
mod cooldownTests
{
	use super::*;

	#[test]
	fn same_session_not_woken_twice_within_interval()
	{
		let dir = std::env::temp_dir().join(format!("defib-pulse-{}", std::process::id()));
		let launcher = PulseLauncher::new(dir.clone(), PulseSettings::default()).expect("launcher");
		let application = Application::presets_get().remove("codex").expect("codex");
		let session = Session::new("codex", "id-a", "/tmp", "");
		let request = |key| PulseRequest {
			key,
			session: &session,
			application: &application,
			from: "bob",
		};
		let first = launcher.running_acquire(&request("alice"));
		assert!(first.is_ok());
		drop(first);
		// finished, but too recent; another key naming the same session too
		assert!(launcher.running_acquire(&request("alice")).is_err());
		assert!(launcher.running_acquire(&request("alias")).is_err());
		let _ = std::fs::remove_dir_all(&dir);
	}
}

#[cfg(test)]
mod wakeBackTests
{
	use super::*;

	#[test]
	fn wake_back_names_round_trip_and_default()
	{
		for name in WakeBack::NAMES
		{
			assert_eq!(WakeBack::parse(name).map(WakeBack::name_get), Some(name));
		}
		assert_eq!(WakeBack::parse(" only_ask_or_user "), Some(WakeBack::OnlyAskOrUser));
		assert_eq!(WakeBack::parse("maybe"), None);
		assert_eq!(WakeBack::default(), WakeBack::OnlyAskOrUser);
		assert_eq!(PulseSettings::default().wakeBack, WakeBack::OnlyAskOrUser);
	}

	#[test]
	fn old_default_messages_carry_no_wake_back_rule()
	{
		// the rule now comes from `wakeBack`: the default message must not repeat it
		assert!(!PulseSettings::default().wakeMessage.contains("back"));
		assert!(!WAKE_MESSAGE_OLD.contains(&PulseSettings::default().wakeMessage.as_str()));
	}
}

#[cfg(test)]
mod commandTests
{
	use super::*;
	use crate::channel::Channel;

	fn launcher_get(name: &str) -> (PulseLauncher, PathBuf)
	{
		let dir = std::env::temp_dir().join(format!("defib-cmd-{}-{}", name, std::process::id()));
		let launcher = PulseLauncher::new(dir.join("pulses"), PulseSettings::default()).expect("launcher");
		return (launcher, dir);
	}

	fn application_get(command: &str, args: &[&str]) -> Application
	{
		return Application {
			channel: Channel::Command,
			command: command.to_string(),
			args: args.iter().map(|arg| arg.to_string()).collect(),
		};
	}

	/// The message reaches the command as one argument, never through a shell.
	#[cfg(unix)]
	#[tokio::test]
	async fn command_gets_message_without_shell()
	{
		let (launcher, dir) = launcher_get("literal");
		let cwd = std::env::temp_dir().to_string_lossy().into_owned();
		let session = Session::new("fake", "id-a", &cwd, "");
		let application = application_get("printf", &["%s", "{message}"]);
		let request = PulseRequest {
			key: "alice",
			session: &session,
			application: &application,
			from: "bob",
		};
		let out = launcher
			.command_wait(&request, "$(echo injecté) ; `id` | x", Duration::from_secs(10))
			.await
			.expect("printf");
		assert_eq!(out.trim_end(), "$(echo injecté) ; `id` | x");
		let _ = std::fs::remove_dir_all(&dir);
	}

	/// A native command runs (and its failure is reported) on every OS.
	#[tokio::test]
	async fn command_runs_and_reports_failure()
	{
		#[cfg(unix)]
		let (ok, failing) = (application_get("true", &[]), application_get("false", &[]));
		#[cfg(windows)]
		let (ok, failing) = (
			application_get("whoami", &[]),
			application_get("where", &["/Q", "defib_introuvable_zz"]),
		);
		let (launcher, dir) = launcher_get("status");
		let cwd = std::env::temp_dir().to_string_lossy().into_owned();
		let session = Session::new("fake", "id-a", &cwd, "");
		let request = |application| PulseRequest {
			key: "alice",
			session: &session,
			application,
			from: "bob",
		};
		assert!(launcher.command_wait(&request(&ok), "salut", Duration::from_secs(10)).await.is_ok());
		assert!(launcher.command_wait(&request(&failing), "salut", Duration::from_secs(10)).await.is_err());
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[cfg(windows)]
	#[test]
	fn script_commands_are_refused()
	{
		let cwd = std::env::temp_dir().to_string_lossy().into_owned();
		let session = Session::new("fake", "id-a", &cwd, "");
		let application = application_get("C:\\outils\\claude.cmd", &["{message}"]);
		let request = PulseRequest {
			key: "alice",
			session: &session,
			application: &application,
			from: "bob",
		};
		assert!(request.command_build("salut").is_err());
	}
}
