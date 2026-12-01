#![allow(non_snake_case)]
#![allow(clippy::needless_return)]

mod application;
mod channel;
mod cli;
mod install;
mod pulse;
mod registry;
mod server;
mod session;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::response::IntoResponse;
use htrace::components::context::Context;
use htrace::components::level::Level;
use htrace::htracer::HTracer;
use htrace::modules::file::File;
use htrace::modules::file_config::FileConfig;
use htrace::{HTrace, HTraceError};
use rmcp::ServiceExt;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::pulse::PulseLauncher;
use crate::registry::Registry;
use crate::server::DefibrillatorServer;

const USAGE: &str = "agent_defibrillator — serveur MCP pour réveiller des sessions d'agent

usage : agent_defibrillator [--config-dir <dossier>] [--http <adresse:port>]
        agent_defibrillator [--config-dir <dossier>] <commande>

  --config-dir <dossier>  dossier de configuration (défaut : $XDG_CONFIG_HOME/agent_defibrillator
                          ou ~/.config/agent_defibrillator)
  --http <adresse:port>   sert le MCP en HTTP streamable sur <adresse:port>/mcp
                          (ex. 127.0.0.1:8766) au lieu de stdio ; jeton Bearer exigé,
                          lu dans <dossier de configuration>/http-token (créé si absent)
  -h, --help              affiche cette aide";

/// Command line options.
struct Args
{
	configDir: PathBuf,
	http: Option<SocketAddr>,
	/// Command line command (see `cli::USAGE`); empty: MCP server.
	command: Vec<String>,
}

impl Args
{
	fn parse() -> Result<Args, String>
	{
		let mut configDir = None;
		let mut http = None;
		let mut command = Vec::new();
		let mut args = std::env::args().peekable();
		// `defib` (link installed by `install`) with no argument: help, not the stdio server
		let calledAsDefib = args.next().is_some_and(|argv0| {
			Path::new(&argv0)
				.file_name()
				.is_some_and(|name| name == "defib")
		});
		if calledAsDefib && args.peek().is_none()
		{
			println!("{}\n\n{}", USAGE, cli::USAGE);
			std::process::exit(0);
		}
		while let Some(arg) = args.next()
		{
			match arg.as_str()
			{
				"--config-dir" =>
				{
					let value = args.next().ok_or("--config-dir attend un dossier")?;
					configDir = Some(PathBuf::from(value));
				}
				"--http" =>
				{
					let value = args.next().ok_or("--http attend une adresse:port")?;
					let addr = value.parse::<SocketAddr>().map_err(|err| {
						format!("adresse --http invalide « {} » : {}", value, err)
					})?;
					http = Some(addr);
				}
				"-h" | "--help" | "help" =>
				{
					println!("{}\n\n{}", USAGE, cli::USAGE);
					std::process::exit(0);
				}
				other if other.starts_with('-') =>
				{
					return Err(format!("argument inconnu « {} »\n\n{}", other, USAGE));
				}
				_ =>
				{
					// the command and all its own words and options
					command.push(arg);
					command.extend(args.by_ref());
				}
			}
		}

		let configDir = match configDir
		{
			Some(dir) => dir,
			None => Self::configDir_default()?,
		};
		if http.is_some() && !command.is_empty()
		{
			return Err("--http ne s'utilise qu'en mode serveur, sans commande".to_string());
		}
		return Ok(Args {
			configDir,
			http,
			command,
		});
	}

	pub fn configDir_default() -> Result<PathBuf, String>
	{
		if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty())
		{
			return Ok(PathBuf::from(xdg).join("agent_defibrillator"));
		}
		let home = std::env::var_os("HOME")
			.ok_or("ni XDG_CONFIG_HOME ni HOME ne sont définis : utiliser --config-dir")?;
		return Ok(PathBuf::from(home)
			.join(".config")
			.join("agent_defibrillator"));
	}
}

/// File traces only: the Htrace console module writes on stdout, which carries
/// the protocol in stdio mode.
fn traces_init(configDir: &Path) -> Result<(), String>
{
	let mut context = Context::default();
	let file = File::new(FileConfig {
		path: configDir.join("traces").to_string_lossy().into_owned(),
		byThreadId: false,
		forceInOneFile: Some("agent_defibrillator".to_string()),
		purgeAfterDays: Some(14),
		..Default::default()
	})
	.map_err(|err| format!("impossible d'initialiser les traces fichier : {:?}", err))?;
	context.module_add("file", file);
	context.level_setMin(Some(Level::NORMAL));
	HTracer::globalContext_set(context)
		.map_err(|err| format!("impossible d'installer le contexte Htrace : {:?}", err))?;
	return Ok(());
}

async fn serve_stdio(server: DefibrillatorServer) -> Result<(), String>
{
	HTrace!("serveur MCP prêt en stdio");
	let running = server
		.serve(rmcp::transport::stdio())
		.await
		.map_err(|err| format!("échec de l'initialisation MCP stdio : {}", err))?;
	running
		.waiting()
		.await
		.map_err(|err| format!("arrêt anormal du serveur stdio : {}", err))?;
	return Ok(());
}

async fn serve_http(
	server: DefibrillatorServer,
	addr: SocketAddr,
	configDir: &Path,
) -> Result<(), String>
{
	// Tools that declare sessions and wake agents: stay local, and require the
	// Bearer token of the configuration folder (any local process could reach the
	// port). rmcp already rejects non loopback `Host` headers (DNS rebinding);
	// browser requests (any `Origin`) are refused too.
	if !addr.ip().is_loopback()
	{
		return Err(format!(
			"--http {} refusé : seule une adresse locale (127.0.0.1, ::1) est acceptée",
			addr
		));
	}
	let token = Arc::new(install::httpToken_ensure(configDir)?);

	let service: StreamableHttpService<DefibrillatorServer, LocalSessionManager> =
		StreamableHttpService::new(
			move || Ok(server.clone()),
			Default::default(),
			StreamableHttpServerConfig::default().enforce_origin_validation(),
		);
	let router =
		axum::Router::new()
			.nest_service("/mcp", service)
			.layer(axum::middleware::from_fn(
				move |request: axum::extract::Request, next: axum::middleware::Next| {
					let token = token.clone();
					async move {
						let authorized = request
							.headers()
							.get(axum::http::header::AUTHORIZATION)
							.and_then(|value| value.to_str().ok())
							.and_then(|value| value.strip_prefix("Bearer "))
							.is_some_and(|given| install::secret_eq(given.trim(), &token));
						if !authorized
						{
							return axum::http::StatusCode::UNAUTHORIZED.into_response();
						}
						return next.run(request).await;
					}
				},
			));
	let listener = tokio::net::TcpListener::bind(addr)
		.await
		.map_err(|err| format!("impossible d'écouter sur {} : {}", addr, err))?;

	HTrace!((Level::NOTICE) "serveur MCP prêt sur http://{}/mcp", addr);
	axum::serve(listener, router)
		.with_graceful_shutdown(shutdown_wait())
		.await
		.map_err(|err| format!("arrêt anormal du serveur HTTP : {}", err))?;
	return Ok(());
}

/// Ctrl-C, or SIGTERM sent by systemd when the service stops.
async fn shutdown_wait()
{
	let mut terminate =
		match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
		{
			Ok(signal) => signal,
			Err(_) =>
			{
				let _ = tokio::signal::ctrl_c().await;
				return;
			}
		};
	tokio::select! {
		_ = tokio::signal::ctrl_c() => {}
		_ = terminate.recv() => {}
	}
	HTrace!((Level::NOTICE) "arrêt du serveur HTTP demandé");
}

async fn run(args: Args) -> Result<(), String>
{
	let registry = Arc::new(Registry::new(&args.configDir)?);
	let launcher = Arc::new(PulseLauncher::new(
		args.configDir.join("pulses"),
		registry.pulseSettings_get(),
	)?);
	if !args.command.is_empty()
	{
		return cli::run(&registry, &launcher, &args.configDir, &args.command).await;
	}
	let server = DefibrillatorServer::new(registry, launcher);

	return match args.http
	{
		Some(addr) => serve_http(server, addr, &args.configDir).await,
		None => serve_stdio(server).await,
	};
}

#[tokio::main]
async fn main()
{
	let args = match Args::parse()
	{
		Ok(args) => args,
		Err(err) =>
		{
			eprintln!("{}", err);
			std::process::exit(2);
		}
	};

	if let Err(err) = traces_init(&args.configDir)
	{
		eprintln!("{}", err);
		std::process::exit(1);
	}

	let result = run(args).await;
	HTraceError!((Level::NOTICEDERR) "agent_defibrillator s'arrête sur erreur : {}", result);
	let _ = HTracer::shutdown();
	if let Err(err) = result
	{
		eprintln!("{}", err);
		std::process::exit(1);
	}
}
