//! Installation on the user account: binary in `~/.local/bin` (plus the `defib`
//! link), user service (systemd on Linux, launchd on macOS) serving the MCP over
//! local HTTP with a Bearer token,
//! and declaration of the server in the MCP clients found (Claude Code, whose user
//! entries Claude Desktop also loads, and Codex). `uninstall` undoes it all but the
//! configuration folder.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

#[cfg(target_os = "macos")]
mod launchd;
#[cfg(target_os = "linux")]
mod systemd;
#[cfg(target_os = "macos")]
use launchd as service;
#[cfg(target_os = "linux")]
use systemd as service;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as service;

const MCP_NAME: &str = "agent_defibrillator";
const BINARY_NAME: &str = "agent_defibrillator";
const LINK_NAME: &str = "defib";
const TOKEN_FILE: &str = "http-token";
pub const PORT_DEFAULT: u16 = 8766;

/// Token required by the HTTP server, created (mode 0600) on first use.
pub fn httpToken_ensure(configDir: &Path) -> Result<String, String>
{
	let path = configDir.join(TOKEN_FILE);
	if let Ok(token) = std::fs::read_to_string(&path)
	{
		let token = token.trim().to_string();
		if token.len() >= 32
		{
			// an existing token stays restricted to the user
			mode_set(&path, 0o600)
				.map_err(|err| format!("droits de {} : {}", path.display(), err))?;
			return Ok(token);
		}
		return Err(format!(
			"jeton {} trop court : le supprimer pour en générer un nouveau",
			path.display()
		));
	}
	let token = crate::secret::random_hex()?;
	std::fs::create_dir_all(configDir)
		.map_err(|err| format!("création de {} impossible : {}", configDir.display(), err))?;
	file_write(&path, &format!("{}\n", token), 0o600)?;
	return Ok(token);
}

pub struct InstallOptions
{
	pub port: u16,
	/// false: no service (tests, or a server started by hand).
	pub service: bool,
}

/// Paths of an installation for the current user (`$HOME`).
struct Layout
{
	home: PathBuf,
	configDir: PathBuf,
	binary: PathBuf,
	link: PathBuf,
	/// Service definition (systemd unit, launchd plist).
	serviceFile: PathBuf,
}

impl Layout
{
	fn get(configDir: &Path) -> Result<Layout, String>
	{
		let home = crate::args::home_get().ok_or("dossier personnel introuvable (HOME)")?;
		let configDir = std::path::absolute(configDir)
			.map_err(|err| format!("dossier de configuration {} : {}", configDir.display(), err))?;
		#[cfg(unix)]
		let binDir = home.join(".local").join("bin");
		// Windows: a folder of our own, so `defib.exe` (a copy) is ours to replace
		#[cfg(windows)]
		let binDir = service::programDir_get(&home);
		return Ok(Layout {
			binary: binDir.join(format!("{}{}", BINARY_NAME, std::env::consts::EXE_SUFFIX)),
			link: binDir.join(format!("{}{}", LINK_NAME, std::env::consts::EXE_SUFFIX)),
			serviceFile: service::file_get(&home),
			configDir,
			home,
		});
	}

	fn url_get(port: u16) -> String
	{
		return format!("http://127.0.0.1:{}/mcp", port);
	}

	/// Port of the installed service, read back from its definition (the only
	/// `127.0.0.1:<port>` address it holds).
	fn port_get(&self) -> Option<u16>
	{
		let definition = std::fs::read_to_string(&self.serviceFile).ok()?;
		let (_, after) = definition.split_once("127.0.0.1:")?;
		let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
		return digits.parse().ok();
	}
}

pub async fn install(configDir: &Path, options: &InstallOptions) -> Result<(), String>
{
	let layout = Layout::get(configDir)?;
	println!(
		"Installation d'agent_defibrillator pour {}",
		layout.home.display()
	);

	binary_install(&layout)?;
	let token = httpToken_ensure(&layout.configDir)?;
	println!(
		"[ok] jeton HTTP : {}",
		layout.configDir.join(TOKEN_FILE).display()
	);

	if options.service
	{
		service_install(&layout, options.port).await?;
	}
	else
	{
		println!("[--] service non installé (--no-service)");
	}

	let url = Layout::url_get(options.port);
	let mut warnings = 0;
	for result in [
		claudeCode_declare(&layout, &url, &token),
		codex_declare(&layout, &url, &token),
	]
	{
		match result
		{
			Ok(message) => println!("{}", message),
			Err(err) =>
			{
				warnings += 1;
				println!("[!!] {}", err);
			}
		}
	}

	println!(
		"\nTerminé{}. Relancer Claude Desktop, Codex et les sessions déjà ouvertes : une session ne charge ses serveurs MCP qu'au démarrage.\nVérifier : defib doctor",
		if warnings > 0
		{
			format!(" avec {} avertissement(s)", warnings)
		}
		else
		{
			String::new()
		}
	);
	return Ok(());
}

pub fn uninstall(configDir: &Path) -> Result<(), String>
{
	let layout = Layout::get(configDir)?;
	if layout.serviceFile.exists()
	{
		service::remove(&layout.serviceFile)?;
		println!("[ok] service {} arrêté et supprimé", service::NAME);
	}

	for result in [claudeCode_remove(&layout), codex_remove(&layout)]
	{
		match result
		{
			Ok(Some(message)) => println!("{}", message),
			Ok(None) =>
			{}
			Err(err) => println!("[!!] {}", err),
		}
	}

	// Windows: `defib.exe` is a copy, in our own folder
	let linkOurs = cfg!(windows)
		|| std::fs::read_link(&layout.link)
			.is_ok_and(|target| target == Path::new(BINARY_NAME) || target == layout.binary);
	if linkOurs && layout.link.exists()
	{
		exe_remove(&layout.link)?;
	}
	if layout.binary.exists()
	{
		exe_remove(&layout.binary)?;
		println!("[ok] {} supprimé", layout.binary.display());
	}
	#[cfg(windows)]
	if let Some(binDir) = layout.binary.parent()
		&& let Ok(true) = service::userPath_remove(binDir)
	{
		println!("[ok] {} retiré du PATH utilisateur", binDir.display());
	}
	println!(
		"\nDésinstallé. Configuration et jeton conservés dans {} (à supprimer à la main si besoin).",
		layout.configDir.display()
	);
	return Ok(());
}

/// Service and client checks for `doctor`: (ok, line).
pub fn doctor_get(configDir: &Path) -> Vec<(bool, String)>
{
	let mut lines = Vec::new();
	let Ok(layout) = Layout::get(configDir)
	else
	{
		return lines;
	};
	let Some(port) = layout.port_get()
	else
	{
		lines.push((
			true,
			"service HTTP non installé (serveur en stdio, lancé par chaque client) ; installation : defib install".to_string(),
		));
		return lines;
	};
	let active = service::isActive();
	lines.push((
		active,
		format!(
			"service {} {}",
			service::NAME,
			if active { "actif" } else { "inactif" }
		),
	));
	let listening = std::net::TcpStream::connect_timeout(
		&std::net::SocketAddr::from(([127, 0, 0, 1], port)),
		Duration::from_secs(1),
	)
	.is_ok();
	lines.push((
		listening,
		format!(
			"{} {}",
			Layout::url_get(port),
			if listening
			{
				"joignable"
			}
			else
			{
				"injoignable"
			}
		),
	));

	let claudeEntry = jsonFile_read(&layout.home.join(".claude.json"))
		.ok()
		.and_then(|config| {
			config
				.pointer(&format!("/mcpServers/{}/url", MCP_NAME))
				.cloned()
		});
	lines.push(match claudeEntry
	{
		Some(url) if url == Layout::url_get(port) =>
		{
			(true, "Claude Code : déclaré (HTTP)".to_string())
		}
		Some(url) => (
			false,
			format!(
				"Claude Code : déclaré sur {} (attendu {})",
				url,
				Layout::url_get(port)
			),
		),
		None => (
			false,
			"Claude Code : agent_defibrillator non déclaré en HTTP (relancer defib install)"
				.to_string(),
		),
	});
	let codexConfig = codexHome_get(&layout).join("config.toml");
	if let Ok(text) = std::fs::read_to_string(&codexConfig)
	{
		let declared = text.parse::<toml_edit::DocumentMut>().ok().and_then(|doc| {
			doc.get("mcp_servers")?
				.get(MCP_NAME)?
				.get("url")?
				.as_str()
				.map(str::to_string)
		});
		lines.push(match declared
		{
			Some(url) if url == Layout::url_get(port) =>
			{
				(true, "Codex : déclaré (HTTP)".to_string())
			}
			_ => (
				false,
				"Codex : agent_defibrillator non déclaré (relancer defib install)".to_string(),
			),
		});
	}
	return lines;
}

/// Copies the running binary to `~/.local/bin` (replace by rename: the service
/// may be running the old one) and links `defib` to it.
fn binary_install(layout: &Layout) -> Result<(), String>
{
	let current =
		std::env::current_exe().map_err(|err| format!("binaire courant introuvable : {}", err))?;
	let binDir = layout.binary.parent().ok_or("dossier bin invalide")?;
	std::fs::create_dir_all(binDir)
		.map_err(|err| format!("création de {} impossible : {}", binDir.display(), err))?;
	let sameFile =
		std::fs::canonicalize(&current).ok() == std::fs::canonicalize(&layout.binary).ok();
	if !sameFile
	{
		exe_replace(&current, &layout.binary)?;
	}
	println!("[ok] binaire : {}", layout.binary.display());

	#[cfg(unix)]
	match std::fs::symlink_metadata(&layout.link)
	{
		Ok(metadata) if !metadata.file_type().is_symlink() =>
		{
			println!(
				"[!!] {} existe déjà et n'est pas un lien : laissé tel quel",
				layout.link.display()
			);
			return Ok(());
		}
		Ok(_) =>
		{
			std::fs::remove_file(&layout.link)
				.map_err(|err| format!("{} : {}", layout.link.display(), err))?;
		}
		Err(_) =>
		{}
	}
	link_create(layout)?;
	// Windows: our folder is never in PATH, added to the user's own
	#[cfg(windows)]
	{
		let note = match service::userPath_add(binDir)
		{
			Ok(true) => " (dossier ajouté au PATH utilisateur : ouvrir un nouveau terminal)",
			Ok(false) => "",
			Err(_) => " (PATH utilisateur non modifié : ajouter ce dossier pour taper `defib`)",
		};
		println!("[ok] commande : {}{}", layout.link.display(), note);
	}
	#[cfg(unix)]
	let inPath = std::env::var_os("PATH")
		.is_some_and(|path| std::env::split_paths(&path).any(|dir| dir == binDir));
	#[cfg(unix)]
	println!(
		"[ok] commande : {}{}",
		layout.link.display(),
		if inPath
		{
			""
		}
		else
		{
			" (dossier absent du PATH : l'ajouter pour taper `defib`)"
		}
	);
	return Ok(());
}

async fn service_install(layout: &Layout, port: u16) -> Result<(), String>
{
	if let Some(installedPort) = layout.port_get()
		&& installedPort != port
	{
		println!("[--] port du service : {} → {}", installedPort, port);
	}
	// absolute entries only (a relative one would resolve in the woken session's
	// directory), without characters the service manager would interpret
	let path = std::env::var("PATH")
		.unwrap_or_default()
		.split(':')
		.filter(|entry| service::pathEntry_isValid(entry))
		.collect::<Vec<_>>()
		.join(":");
	let definition = service::content_get(&layout.binary, &layout.configDir, port, &path);
	let serviceDir = layout
		.serviceFile
		.parent()
		.ok_or("dossier du service invalide")?;
	std::fs::create_dir_all(serviceDir)
		.map_err(|err| format!("création de {} impossible : {}", serviceDir.display(), err))?;
	// launchd writes the service output there and does not create the folder
	std::fs::create_dir_all(layout.configDir.join("traces")).map_err(|err| {
		format!(
			"création de {} impossible : {}",
			layout.configDir.join("traces").display(),
			err
		)
	})?;
	file_write(&layout.serviceFile, &definition, 0o644)?;
	service::start(&layout.serviceFile, port)?;

	let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
	for _ in 0..50
	{
		if tokio::net::TcpStream::connect(address).await.is_ok() && service::isActive()
		{
			println!(
				"[ok] service {} actif sur {}",
				service::NAME,
				Layout::url_get(port)
			);
			return Ok(());
		}
		tokio::time::sleep(Duration::from_millis(200)).await;
	}
	return Err(format!(
		"le service {} ne répond pas sur le port {} (port déjà pris ? voir `{}` et les traces de {})",
		service::NAME,
		port,
		service::statusHint(),
		layout.configDir.join("traces").display()
	));
}

/// `claude` CLI: in PATH, else the one bundled with Claude Desktop (most recent),
/// else the one running the current Claude Code session.
fn claudeCli_find(layout: &Layout) -> Option<PathBuf>
{
	if let Some(path) = std::env::var_os("PATH")
		&& let Some(found) = std::env::split_paths(&path)
			.map(|dir| dir.join("claude"))
			.find(|file| file.is_file())
	{
		return Some(found);
	}
	if let Some(found) = crate::application::claudeDesktop_find(&layout.home)
	{
		return Some(found);
	}
	return std::env::var_os("CLAUDE_CODE_EXECPATH")
		.map(PathBuf::from)
		.filter(|file| file.is_file());
}

/// User scope entry of Claude Code in `~/.claude.json` (also read by Claude Desktop).
fn claudeCode_declare(layout: &Layout, url: &str, token: &str) -> Result<String, String>
{
	// written directly (mode 0600): passing the entry to `claude mcp add-json` would
	// put the token on a command line, readable by other local users
	let path = layout.home.join(".claude.json");
	if !path.exists() && claudeCli_find(layout).is_none()
	{
		return Ok("[--] Claude Code : non trouvé (ni `claude`, ni ~/.claude.json)".to_string());
	}
	let entry = json!({ "type": "http", "url": url, "headers": { "Authorization": format!("Bearer {}", token) } });
	jsonEntry_set(&path, entry, true)?;
	return Ok(format!(
		"[ok] Claude Code / Claude Desktop : déclaré en HTTP dans {}",
		path.display()
	));
}

fn claudeCode_remove(layout: &Layout) -> Result<Option<String>, String>
{
	return jsonEntry_remove(&layout.home.join(".claude.json"));
}

fn codexHome_get(layout: &Layout) -> PathBuf
{
	return std::env::var_os("CODEX_HOME")
		.filter(|value| !value.is_empty())
		.map(PathBuf::from)
		.unwrap_or_else(|| layout.home.join(".codex"));
}

/// `[mcp_servers.agent_defibrillator]` of `config.toml`; other keys and tables
/// (tool approvals…) are kept.
fn codex_declare(layout: &Layout, url: &str, token: &str) -> Result<String, String>
{
	let home = codexHome_get(layout);
	if !home.is_dir()
	{
		return Ok("[--] Codex : non trouvé".to_string());
	}
	let path = home.join("config.toml");
	let text = std::fs::read_to_string(&path).unwrap_or_default();
	let mut doc = text
		.parse::<toml_edit::DocumentMut>()
		.map_err(|err| format!("Codex : {} illisible : {}", path.display(), err))?;
	let servers = doc
		.entry("mcp_servers")
		.or_insert_with(|| {
			let mut table = toml_edit::Table::new();
			table.set_implicit(true);
			toml_edit::Item::Table(table)
		})
		.as_table_mut()
		.ok_or_else(|| {
			format!(
				"Codex : `mcp_servers` n'est pas une table dans {}",
				path.display()
			)
		})?;
	let server = servers
		.entry(MCP_NAME)
		.or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
		.as_table_mut()
		.ok_or_else(|| format!("Codex : `mcp_servers.{}` n'est pas une table", MCP_NAME))?;
	for key in [
		"command",
		"args",
		"env",
		"env_vars",
		"cwd",
		"bearer_token_env_var",
	]
	{
		server.remove(key);
	}
	server["url"] = toml_edit::value(url);
	let mut headers = toml_edit::InlineTable::new();
	headers.insert("Authorization", format!("Bearer {}", token).into());
	server["http_headers"] = toml_edit::value(headers);
	server["startup_timeout_sec"] = toml_edit::value(30);
	configFile_replace(&path, &doc.to_string(), true)?;
	return Ok(format!(
		"[ok] Codex : déclaré en HTTP dans {}",
		path.display()
	));
}

fn codex_remove(layout: &Layout) -> Result<Option<String>, String>
{
	let path = codexHome_get(layout).join("config.toml");
	let Ok(text) = std::fs::read_to_string(&path)
	else
	{
		return Ok(None);
	};
	let mut doc = text
		.parse::<toml_edit::DocumentMut>()
		.map_err(|err| format!("Codex : {} illisible : {}", path.display(), err))?;
	let removed = doc
		.get_mut("mcp_servers")
		.and_then(toml_edit::Item::as_table_mut)
		.and_then(|servers| servers.remove(MCP_NAME))
		.is_some();
	if !removed
	{
		return Ok(None);
	}
	configFile_replace(&path, &doc.to_string(), false)?;
	return Ok(Some(format!(
		"[ok] Codex : déclaration retirée de {}",
		path.display()
	)));
}

fn jsonFile_read(path: &Path) -> Result<Value, String>
{
	let text =
		std::fs::read_to_string(path).map_err(|err| format!("{} : {}", path.display(), err))?;
	if text.trim().is_empty()
	{
		return Ok(json!({}));
	}
	return serde_json::from_str(&text)
		.map_err(|err| format!("{} illisible : {}", path.display(), err));
}

/// Sets `mcpServers.agent_defibrillator` in a JSON client configuration.
fn jsonEntry_set(path: &Path, entry: Value, secret: bool) -> Result<(), String>
{
	let mut config = if path.exists()
	{
		jsonFile_read(path)?
	}
	else
	{
		json!({})
	};
	let root = config
		.as_object_mut()
		.ok_or_else(|| format!("{} : objet JSON attendu", path.display()))?;
	let servers = root
		.entry("mcpServers")
		.or_insert_with(|| json!({}))
		.as_object_mut()
		.ok_or_else(|| format!("{} : `mcpServers` n'est pas un objet", path.display()))?;
	servers.insert(MCP_NAME.to_string(), entry);
	return configFile_replace(path, &json_text(&config)?, secret);
}

fn jsonEntry_remove(path: &Path) -> Result<Option<String>, String>
{
	if !path.exists()
	{
		return Ok(None);
	}
	let mut config = jsonFile_read(path)?;
	let removed = config
		.get_mut("mcpServers")
		.and_then(Value::as_object_mut)
		.and_then(|servers| servers.remove(MCP_NAME))
		.is_some();
	if !removed
	{
		return Ok(None);
	}
	configFile_replace(path, &json_text(&config)?, false)?;
	return Ok(Some(format!(
		"[ok] déclaration retirée de {}",
		path.display()
	)));
}

fn json_text(value: &Value) -> Result<String, String>
{
	return serde_json::to_string_pretty(value)
		.map(|text| text + "\n")
		.map_err(|err| format!("sérialisation JSON : {}", err));
}

/// Replaces a client configuration file (mode 0600 when created or when `secret`:
/// it holds the token; mode kept otherwise), after a timestamped backup; no write when
/// unchanged. A symbolic link is followed, not replaced.
fn configFile_replace(path: &Path, content: &str, secret: bool) -> Result<(), String>
{
	let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
	let previous = std::fs::read_to_string(&path).ok();
	if previous.as_deref() == Some(content)
	{
		if secret
		{
			mode_set(&path, 0o600)
				.map_err(|err| format!("droits de {} : {}", path.display(), err))?;
		}
		return Ok(());
	}
	// a file holding the token is restricted to the user
	let mode = match std::fs::metadata(&path)
	{
		Ok(_) if secret => 0o600,
		Ok(meta) => mode_get(&meta),
		Err(_) => 0o600,
	};
	if previous.is_some()
	{
		let stamp = time::OffsetDateTime::now_utc()
			.format(time::macros::format_description!(
				"[year][month][day]-[hour][minute][second]"
			))
			.unwrap_or_default();
		// created 0600 from the start (it may hold an older token), never overwritten
		use std::io::Write;
		let mut attempt = 1;
		loop
		{
			let backup = match attempt
			{
				1 => PathBuf::from(format!("{}.bak-defib-{}", path.display(), stamp)),
				n => PathBuf::from(format!("{}.bak-defib-{}-{}", path.display(), stamp, n)),
			};
			let created = options_get(0o600)
				.write(true)
				.create_new(true)
				.open(&backup);
			match created
			{
				Ok(mut file) =>
				{
					file.write_all(previous.as_deref().unwrap_or("").as_bytes())
						.map_err(|err| {
							format!("sauvegarde {} impossible : {}", backup.display(), err)
						})?;
					break;
				}
				Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 100 =>
				{
					attempt += 1;
				}
				Err(err) =>
				{
					return Err(format!(
						"sauvegarde {} impossible : {}",
						backup.display(),
						err
					));
				}
			}
		}
	}
	return file_write(&path, content, mode);
}

/// Atomic write (temporary file in the same folder, then rename) with `mode`.
fn file_write(path: &Path, content: &str, mode: u32) -> Result<(), String>
{
	let name = path
		.file_name()
		.ok_or_else(|| format!("chemin invalide {}", path.display()))?;
	let staging = path.with_file_name(format!(".{}.defib-tmp", name.to_string_lossy()));
	{
		use std::io::Write;
		let mut file = options_get(mode)
			.write(true)
			.create(true)
			.truncate(true)
			.open(&staging)
			.map_err(|err| format!("écriture de {} impossible : {}", staging.display(), err))?;
		mode_set(&staging, mode)
			.and_then(|_| file.write_all(content.as_bytes()))
			.and_then(|_| file.sync_all())
			.map_err(|err| format!("écriture de {} impossible : {}", staging.display(), err))?;
	}
	return std::fs::rename(&staging, path)
		.map_err(|err| format!("remplacement de {} impossible : {}", path.display(), err));
}

/// `defib` next to the binary: a relative symbolic link.
#[cfg(unix)]
fn link_create(layout: &Layout) -> Result<(), String>
{
	return std::os::unix::fs::symlink(BINARY_NAME, &layout.link)
		.map_err(|err| format!("lien {} impossible : {}", layout.link.display(), err));
}

/// `defib` next to the binary: a copy (symbolic links need the developer mode),
/// always replaced, even while it runs (this very `defib install`).
#[cfg(windows)]
fn link_create(layout: &Layout) -> Result<(), String>
{
	return exe_replace(&layout.binary, &layout.link);
}

/// Installs a copy of `source` as `target`, through a staging file and a rename (the
/// old one may be running). Windows refuses to overwrite a running executable but
/// lets it be renamed: it is moved aside first, and deleted when no longer in use.
fn exe_replace(source: &Path, target: &Path) -> Result<(), String>
{
	let dir = target.parent().ok_or("dossier bin invalide")?;
	let name = target
		.file_name()
		.ok_or("nom de binaire invalide")?
		.to_string_lossy();
	let staging = dir.join(format!(".{}.new", name));
	std::fs::copy(source, &staging)
		.map_err(|err| format!("copie vers {} impossible : {}", staging.display(), err))?;
	mode_set(&staging, 0o755).map_err(|err| format!("droits de {} : {}", staging.display(), err))?;
	#[cfg(windows)]
	if target.exists()
	{
		exe_moveAside(target)?;
	}
	return std::fs::rename(&staging, target)
		.map_err(|err| format!("installation de {} impossible : {}", target.display(), err));
}

/// Removes an installed executable; under Windows a running one is moved aside.
fn exe_remove(target: &Path) -> Result<(), String>
{
	#[cfg(windows)]
	return exe_moveAside(target);
	#[cfg(unix)]
	return std::fs::remove_file(target)
		.map_err(|err| format!("suppression de {} impossible : {}", target.display(), err));
}

/// Renames `target` to `.<name>.old` (allowed while it runs), then tries to delete it;
/// a leftover is deleted at the next install.
#[cfg(windows)]
fn exe_moveAside(target: &Path) -> Result<(), String>
{
	let dir = target.parent().ok_or("dossier bin invalide")?;
	let name = target
		.file_name()
		.ok_or("nom de binaire invalide")?
		.to_string_lossy();
	let old = dir.join(format!(".{}.old", name));
	let _ = std::fs::remove_file(&old);
	std::fs::rename(target, &old)
		.map_err(|err| format!("remplacement de {} impossible : {}", target.display(), err))?;
	let _ = std::fs::remove_file(&old);
	return Ok(());
}

/// Unix rights of `path`. Windows: nothing to do, the user profile is private.
pub fn mode_set(path: &Path, mode: u32) -> std::io::Result<()>
{
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt;
		return std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
	}
	#[cfg(windows)]
	{
		let _ = (path, mode);
		return Ok(());
	}
}

/// Unix rights of a file (Windows: reported as private to the user).
fn mode_get(meta: &std::fs::Metadata) -> u32
{
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt;
		return meta.permissions().mode() & 0o777;
	}
	#[cfg(windows)]
	{
		let _ = meta;
		return 0o600;
	}
}

/// Open options creating files with `mode` (unix).
fn options_get(mode: u32) -> std::fs::OpenOptions
{
	#[cfg_attr(windows, allow(unused_mut))]
	let mut options = std::fs::OpenOptions::new();
	#[cfg(unix)]
	{
		use std::os::unix::fs::OpenOptionsExt;
		options.mode(mode);
	}
	#[cfg(windows)]
	let _ = mode;
	return options;
}
