#![allow(non_snake_case)]
#![allow(clippy::needless_return)]

mod application;
mod args;
mod caller;
mod channel;
mod cli;
mod install;
mod pulse;
mod registry;
mod secret;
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

use clap::{CommandFactory, Parser};

use crate::args::Args;
use crate::pulse::PulseLauncher;
use crate::registry::Registry;
use crate::server::DefibrillatorServer;

/// Time left to pending HTTP requests once a stop is requested.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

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
							.is_some_and(|given| secret::eq(given.trim(), &token));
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
	// MCP clients keep long lived streams open: a graceful shutdown alone would wait
	// for them forever (systemd or launchd then kills after its stop timeout). Stop accepting,
	// give pending requests SHUTDOWN_GRACE, then exit.
	let (stopSender, stopReceiver) = tokio::sync::watch::channel(false);
	tokio::spawn(async move {
		shutdown_wait().await;
		let _ = stopSender.send(true);
	});
	let mut graceful = stopReceiver.clone();
	let mut forced = stopReceiver;
	let serving = std::future::IntoFuture::into_future(
		axum::serve(
			listener,
			router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
		).with_graceful_shutdown(async move {
			let _ = graceful.wait_for(|stop| *stop).await;
		}),
	);
	tokio::select! {
		result = serving =>
		{
			result.map_err(|err| format!("arrêt anormal du serveur HTTP : {}", err))?;
		}
		_ = async {
			let _ = forced.wait_for(|stop| *stop).await;
			tokio::time::sleep(SHUTDOWN_GRACE).await;
		} =>
		{
			HTrace!((Level::NOTICE) "connexions MCP encore ouvertes : arrêt sans les attendre");
		}
	}
	return Ok(());
}

/// Ctrl-C, or SIGTERM sent by systemd or launchd when the service stops.
#[cfg(unix)]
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

/// Ctrl-C, or the console being closed (Ctrl-Break, closing, logoff, shutdown).
#[cfg(windows)]
async fn shutdown_wait()
{
	use tokio::signal::windows;
	let (Ok(mut ctrlBreak), Ok(mut close), Ok(mut logoff), Ok(mut shutdown)) = (
		windows::ctrl_break(),
		windows::ctrl_close(),
		windows::ctrl_logoff(),
		windows::ctrl_shutdown(),
	)
	else
	{
		// no console (scheduled task): stopped by the task, never return here
		std::future::pending::<()>().await;
		return;
	};
	tokio::select! {
		_ = ctrlBreak.recv() => {}
		_ = close.recv() => {}
		_ = logoff.recv() => {}
		_ = shutdown.recv() => {}
	}
	HTrace!((Level::NOTICE) "arrêt du serveur HTTP demandé");
}

async fn run(args: Args, configDir: PathBuf) -> Result<(), String>
{
	// started by the scheduled task: no console window left open
	#[cfg(windows)]
	if args.background
	{
		// SAFETY: no argument; only detaches this process from its console
		unsafe {
			windows_sys::Win32::System::Console::FreeConsole();
		}
	}
	let registry = Arc::new(Registry::new(&configDir)?);
	let launcher = Arc::new(PulseLauncher::new(
		configDir.join("pulses"),
		registry.pulseSettings_get(),
	)?);
	if let Some(command) = args.command
	{
		return cli::run(&registry, &launcher, &configDir, command).await;
	}
	let server = DefibrillatorServer::new(registry, launcher);

	return match args.http
	{
		Some(addr) => serve_http(server, addr, &configDir).await,
		None => serve_stdio(server).await,
	};
}

/// Text of `version`; empty git fields (build outside a checkout) are named as such.
fn version_text() -> String
{
	let field = |value: &'static str, none: &'static str| if value.is_empty() { none } else { value };
	return format!(
		"{}\ntag    : {}\ncommit : {}{}",
		env!("CARGO_PKG_VERSION"),
		field(env!("DEFIB_GIT_TAG"), "aucun (commit non taggé)"),
		field(env!("DEFIB_GIT_COMMIT"), "inconnu (compilé hors dépôt git)"),
		if env!("DEFIB_GIT_DESCRIBE").ends_with("-dirty") { " + modifications non commitées" } else { "" }
	);
}

#[tokio::main]
async fn main()
{
	let args = Args::parse();
	if args.http.is_some() && args.command.is_some()
	{
		Args::command()
			.error(
				clap::error::ErrorKind::ArgumentConflict,
				"--http ne s'utilise qu'en mode serveur, sans commande",
			)
			.exit();
	}
	if matches!(args.command, Some(args::Command::Version))
	{
		println!("{} {}", env!("CARGO_PKG_NAME"), version_text());
		std::process::exit(0);
	}
	// `defib` (link installed by `install`) with no command: help, not the stdio server
	let calledAsDefib = std::env::args_os().next().is_some_and(|argv0| {
		Path::new(&argv0)
			.file_name()
			.is_some_and(|name| name == "defib")
	});
	if calledAsDefib && args.command.is_none() && args.http.is_none()
	{
		let _ = Args::command().name("defib").print_help();
		std::process::exit(0);
	}
	let configDir = match args.configDir_get()
	{
		Ok(dir) => dir,
		Err(err) =>
		{
			eprintln!("{}", err);
			std::process::exit(2);
		}
	};

	if let Err(err) = traces_init(&configDir)
	{
		eprintln!("{}", err);
		std::process::exit(1);
	}

	let result = run(args, configDir).await;
	HTraceError!((Level::NOTICEDERR) "agent_defibrillator s'arrête sur erreur : {}", result);
	let _ = HTracer::shutdown();
	if let Err(err) = result
	{
		eprintln!("{}", err);
		std::process::exit(1);
	}
}
