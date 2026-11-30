use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use htrace::HTrace;
use htrace::components::level::Level;
use tokio::process::Command;

use crate::application::Application;
use crate::channel::Channel;
use crate::channel::claude_peer::ClaudeLiveSession;
use crate::channel::codex_app_server::CodexAppServer;
use crate::session::Session;

/// Wake message and limits of `pulse_wait`, stored under `pulse/` in the configuration.
pub struct PulseSettings
{
	/// Only message ever sent to a woken session; `{from}` is replaced by the caller key.
	pub wakeMessage: String,
	/// Maximum wait of `pulse_wait`, in seconds (a requested timeout is capped to it).
	pub waitTimeoutSecs: u64,
	/// Maximum output returned by `pulse_wait`, in bytes (the end of the output is kept).
	pub maxOutputBytes: u64,
}

impl Default for PulseSettings
{
	fn default() -> Self
	{
		return PulseSettings {
			wakeMessage: "[agent_defibrillator] Réveil demandé par la session « {from} ». Consulte ta boîte Agent Mail et traite les messages en attente.".to_string(),
			waitTimeoutSecs: 600,
			maxOutputBytes: 20_000,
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
	pub from: Option<&'a str>,
}

impl PulseRequest<'_>
{
	/// The configured wake message only: no caller content reaches the woken session.
	/// Stamped with the wake time, so two wakes are never identical (Claude Code drops
	/// a peer message identical to the previous one from the same sender).
	fn message_get(&self, wakeMessage: &str) -> String
	{
		let now = time::OffsetDateTime::now_utc()
			.format(time::macros::format_description!(
				"[year]-[month]-[day] [hour]:[minute]:[second].[subsecond digits:3] UTC"
			))
			.unwrap_or_default();
		return format!(
			"{}\n\n(agent_defibrillator, réveil du {})",
			wakeMessage.replace("{from}", self.from.unwrap_or("inconnue")),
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
			("from", self.from.unwrap_or("")),
		])?;

		let mut command = Command::new(&self.application.command);
		command
			.args(args)
			.current_dir(&self.session.cwd)
			.stdin(Stdio::null());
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
}

impl PulseLauncher
{
	pub fn new(logDir: PathBuf, settings: PulseSettings) -> Result<PulseLauncher, String>
	{
		std::fs::create_dir_all(&logDir)
			.map_err(|err| format!("impossible de créer {} : {}", logDir.display(), err))?;
		return Ok(PulseLauncher {
			logDir,
			settings,
			running: Default::default(),
		});
	}

	pub fn settings_get(&self) -> &PulseSettings
	{
		return &self.settings;
	}

	/// Detached wake: returns as soon as the session has been reached.
	pub async fn pulse(&self, request: &PulseRequest<'_>) -> Result<String, String>
	{
		let guard = self.running_acquire(request.key)?;
		cwd_check(request)?;
		let message = request.message_get(&self.settings.wakeMessage);

		match request.application.channel
		{
			Channel::Command => return self.command_detached(request, &message, guard, ""),
			Channel::ClaudePeer =>
			{
				let Some(live) = ClaudeLiveSession::find(&request.session.sessionId)
				else
				{
					request.fallback_check("session Claude non ouverte")?;
					return self.command_detached(
						request,
						&message,
						guard,
						"session Claude non ouverte, relancée par la commande : ",
					);
				};
				live.wake(&message).await?;
				HTrace!((Level::NOTICE) "pulse « {} » : message déposé dans la session Claude pid {}", request.key, live.pid);
				return Ok(format!(
					"Session « {} » réveillée : message déposé dans la session Claude ouverte (pid {}, statut {}).",
					request.key,
					live.pid,
					live.status.as_deref().unwrap_or("inconnu")
				));
			}
			Channel::CodexAppServer =>
			{
				let Some(mut codex) = CodexAppServer::connect().await?
				else
				{
					request.fallback_check("démon codex app-server injoignable")?;
					return self.command_detached(
						request,
						&message,
						guard,
						"démon codex injoignable, relancée par la commande : ",
					);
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
		let _guard = self.running_acquire(request.key)?;
		cwd_check(request)?;
		let message = request.message_get(&self.settings.wakeMessage);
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
	fn command_detached(
		&self,
		request: &PulseRequest,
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

		let mut child = command.spawn().map_err(|err| {
			format!(
				"impossible de lancer « {} » : {}",
				request.application.command, err
			)
		})?;
		let pid = child.id().unwrap_or(0);
		HTrace!((Level::NOTICE) "pulse « {} » lancé (pid {}, journal {})", request.key, pid, logPath.display());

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

	fn running_acquire(&self, key: &str) -> Result<RunningGuard, String>
	{
		let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
		if !running.insert(key.to_string())
		{
			return Err(format!(
				"la session « {} » est déjà en cours de réveil",
				key
			));
		}
		return Ok(RunningGuard {
			running: self.running.clone(),
			key: key.to_string(),
		});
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
