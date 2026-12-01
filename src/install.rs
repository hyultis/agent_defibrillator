//! Installation on the user account: binary in `~/.local/bin` (plus the `defib`
//! link), systemd user service serving the MCP over local HTTP with a Bearer token,
//! and declaration of the server in the MCP clients found (Claude Code / Claude
//! Desktop Code tab, Codex, Claude Desktop chat). `uninstall` undoes it all but the
//! configuration folder.

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

const MCP_NAME: &str = "agent_defibrillator";
const SERVICE_NAME: &str = "agent-defibrillator.service";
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
			return Ok(token);
		}
		return Err(format!(
			"jeton {} trop court : le supprimer pour en générer un nouveau",
			path.display()
		));
	}
	let mut bytes = [0u8; 32];
	std::fs::File::open("/dev/urandom")
		.and_then(|mut random| random.read_exact(&mut bytes))
		.map_err(|err| format!("génération du jeton impossible : {}", err))?;
	let token: String = bytes.iter().map(|byte| format!("{:02x}", byte)).collect();
	std::fs::create_dir_all(configDir)
		.map_err(|err| format!("création de {} impossible : {}", configDir.display(), err))?;
	file_write(&path, &format!("{}\n", token), 0o600)?;
	return Ok(token);
}

/// Constant time comparison, for secrets.
pub fn secret_eq(given: &str, expected: &str) -> bool
{
	let (given, expected) = (given.as_bytes(), expected.as_bytes());
	if given.len() != expected.len()
	{
		return false;
	}
	return given
		.iter()
		.zip(expected)
		.fold(0u8, |diff, (a, b)| diff | (a ^ b))
		== 0;
}

pub struct InstallOptions
{
	pub port: u16,
	/// false: no systemd service (tests, or a server started by hand).
	pub service: bool,
}

/// Paths of an installation for the current user (`$HOME`).
struct Layout
{
	home: PathBuf,
	configDir: PathBuf,
	binary: PathBuf,
	link: PathBuf,
	unit: PathBuf,
}

impl Layout
{
	fn get(configDir: &Path) -> Result<Layout, String>
	{
		let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME n'est pas défini")?);
		let configDir = std::path::absolute(configDir)
			.map_err(|err| format!("dossier de configuration {} : {}", configDir.display(), err))?;
		let binDir = home.join(".local").join("bin");
		return Ok(Layout {
			binary: binDir.join(BINARY_NAME),
			link: binDir.join(LINK_NAME),
			unit: home
				.join(".config")
				.join("systemd")
				.join("user")
				.join(SERVICE_NAME),
			configDir,
			home,
		});
	}

	fn url_get(port: u16) -> String
	{
		return format!("http://127.0.0.1:{}/mcp", port);
	}

	/// Port of the installed service, read back from its unit.
	fn port_get(&self) -> Option<u16>
	{
		let unit = std::fs::read_to_string(&self.unit).ok()?;
		let address = unit
			.split_whitespace()
			.skip_while(|word| *word != "--http")
			.nth(1)?;
		return address.trim_matches('"').rsplit(':').next()?.parse().ok();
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
		println!("[--] service systemd non installé (--no-service)");
	}

	let url = Layout::url_get(options.port);
	let mut warnings = 0;
	for result in [
		claudeCode_declare(&layout, &url, &token),
		codex_declare(&layout, &url, &token),
		claudeDesktop_declare(&layout),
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
	if layout.unit.exists()
	{
		let _ = systemctl(&["disable", "--now", SERVICE_NAME]);
		std::fs::remove_file(&layout.unit).map_err(|err| {
			format!(
				"suppression de {} impossible : {}",
				layout.unit.display(),
				err
			)
		})?;
		let _ = systemctl(&["daemon-reload"]);
		println!("[ok] service {} arrêté et supprimé", SERVICE_NAME);
	}

	for result in [
		claudeCode_remove(&layout),
		jsonEntry_remove(&claudeDesktop_configPath(&layout)),
		codex_remove(&layout),
	]
	{
		match result
		{
			Ok(Some(message)) => println!("{}", message),
			Ok(None) =>
			{}
			Err(err) => println!("[!!] {}", err),
		}
	}

	let linkOurs = std::fs::read_link(&layout.link)
		.is_ok_and(|target| target == Path::new(BINARY_NAME) || target == layout.binary);
	if linkOurs
	{
		let _ = std::fs::remove_file(&layout.link);
	}
	if layout.binary.exists()
	{
		std::fs::remove_file(&layout.binary).map_err(|err| {
			format!(
				"suppression de {} impossible : {}",
				layout.binary.display(),
				err
			)
		})?;
		println!("[ok] {} supprimé", layout.binary.display());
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
	let active = systemctl(&["is-active", "--quiet", SERVICE_NAME]).is_ok();
	lines.push((
		active,
		format!(
			"service {} {}",
			SERVICE_NAME,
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
		let staging = binDir.join(format!(".{}.new", BINARY_NAME));
		std::fs::copy(&current, &staging)
			.map_err(|err| format!("copie vers {} impossible : {}", staging.display(), err))?;
		std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755))
			.map_err(|err| format!("droits de {} : {}", staging.display(), err))?;
		std::fs::rename(&staging, &layout.binary).map_err(|err| {
			format!(
				"installation de {} impossible : {}",
				layout.binary.display(),
				err
			)
		})?;
	}
	println!("[ok] binaire : {}", layout.binary.display());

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
	std::os::unix::fs::symlink(BINARY_NAME, &layout.link)
		.map_err(|err| format!("lien {} impossible : {}", layout.link.display(), err))?;
	let inPath = std::env::var_os("PATH")
		.is_some_and(|path| std::env::split_paths(&path).any(|dir| dir == binDir));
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
	let path = std::env::var("PATH").unwrap_or_default();
	let unit = format!(
		"[Unit]\nDescription=agent_defibrillator : réveil de sessions d'agent (MCP HTTP local)\nAfter=network.target\n\n[Service]\nType=simple\nExecStart=\"{}\" --config-dir \"{}\" --http 127.0.0.1:{}\nRestart=on-failure\nRestartSec=5\n# PATH de l'installation : commandes de repli (claude, codex) comme dans le shell\nEnvironment=\"PATH={}\"\n\n[Install]\nWantedBy=default.target\n",
		layout.binary.display(),
		layout.configDir.display(),
		port,
		path.replace('"', "")
	);
	let unitDir = layout.unit.parent().ok_or("dossier systemd invalide")?;
	std::fs::create_dir_all(unitDir)
		.map_err(|err| format!("création de {} impossible : {}", unitDir.display(), err))?;
	file_write(&layout.unit, &unit, 0o644)?;
	systemctl(&["daemon-reload"])?;
	systemctl(&["enable", SERVICE_NAME])?;
	systemctl(&["restart", SERVICE_NAME])?;

	let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
	for _ in 0..50
	{
		if tokio::net::TcpStream::connect(address).await.is_ok()
			&& systemctl(&["is-active", "--quiet", SERVICE_NAME]).is_ok()
		{
			println!(
				"[ok] service {} actif sur {}",
				SERVICE_NAME,
				Layout::url_get(port)
			);
			return Ok(());
		}
		tokio::time::sleep(Duration::from_millis(200)).await;
	}
	return Err(format!(
		"le service {} ne répond pas sur le port {} (port déjà pris ? voir `systemctl --user status {}` et les traces de {})",
		SERVICE_NAME,
		port,
		SERVICE_NAME,
		layout.configDir.join("traces").display()
	));
}

fn systemctl(args: &[&str]) -> Result<(), String>
{
	let output = Command::new("systemctl")
		.arg("--user")
		.args(args)
		.stdin(Stdio::null())
		.output()
		.map_err(|err| format!("systemctl introuvable : {}", err))?;
	if !output.status.success()
	{
		return Err(format!(
			"systemctl --user {} : {}",
			args.join(" "),
			String::from_utf8_lossy(&output.stderr).trim()
		));
	}
	return Ok(());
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
	let bundled = layout
		.home
		.join(".config")
		.join("Claude")
		.join("claude-code");
	let mut candidates: Vec<PathBuf> = std::fs::read_dir(&bundled)
		.into_iter()
		.flatten()
		.flatten()
		.flat_map(|version| {
			std::fs::read_dir(version.path())
				.into_iter()
				.flatten()
				.flatten()
		})
		.map(|build| build.path().join("claude"))
		.filter(|file| file.is_file())
		.collect();
	candidates.sort_by_key(|file| {
		std::fs::metadata(file)
			.and_then(|meta| meta.modified())
			.ok()
	});
	if let Some(found) = candidates.pop()
	{
		return Some(found);
	}
	return std::env::var_os("CLAUDE_CODE_EXECPATH")
		.map(PathBuf::from)
		.filter(|file| file.is_file());
}

fn claudeCli_run(cli: &Path, layout: &Layout, args: &[&str]) -> Result<String, String>
{
	let output = Command::new(cli)
		.args(args)
		.current_dir(&layout.home)
		.stdin(Stdio::null())
		.output()
		.map_err(|err| format!("{} : {}", cli.display(), err))?;
	if !output.status.success()
	{
		return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
	}
	return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
}

/// User scope entry of Claude Code (also used by the Code tab of Claude Desktop).
/// Through the `claude` CLI when found: it writes `~/.claude.json` safely while
/// Claude runs; direct edit otherwise.
fn claudeCode_declare(layout: &Layout, url: &str, token: &str) -> Result<String, String>
{
	let entry = json!({ "type": "http", "url": url, "headers": { "Authorization": format!("Bearer {}", token) } });
	if let Some(cli) = claudeCli_find(layout)
	{
		let _ = claudeCli_run(
			&cli,
			layout,
			&["mcp", "remove", "--scope", "user", MCP_NAME],
		);
		claudeCli_run(
			&cli,
			layout,
			&[
				"mcp",
				"add-json",
				"--scope",
				"user",
				MCP_NAME,
				&entry.to_string(),
			],
		)
		.map_err(|err| format!("Claude Code : `claude mcp add-json` a échoué : {}", err))?;
		return Ok(format!(
			"[ok] Claude Code / Claude Desktop (Code) : déclaré en HTTP (via {})",
			cli.display()
		));
	}
	let path = layout.home.join(".claude.json");
	if !path.exists()
	{
		return Ok("[--] Claude Code : non trouvé (ni `claude`, ni ~/.claude.json)".to_string());
	}
	jsonEntry_set(&path, entry, true)?;
	return Ok(format!(
		"[ok] Claude Code : déclaré en HTTP dans {}",
		path.display()
	));
}

fn claudeCode_remove(layout: &Layout) -> Result<Option<String>, String>
{
	if let Some(cli) = claudeCli_find(layout)
	{
		return Ok(claudeCli_run(
			&cli,
			layout,
			&["mcp", "remove", "--scope", "user", MCP_NAME],
		)
		.ok()
		.map(|_| "[ok] Claude Code : déclaration retirée".to_string()));
	}
	return jsonEntry_remove(&layout.home.join(".claude.json"));
}

fn claudeDesktop_configPath(layout: &Layout) -> PathBuf
{
	return layout
		.home
		.join(".config")
		.join("Claude")
		.join("claude_desktop_config.json");
}

/// Chat tab of Claude Desktop: its configuration only takes stdio servers.
fn claudeDesktop_declare(layout: &Layout) -> Result<String, String>
{
	let path = claudeDesktop_configPath(layout);
	if !path.parent().is_some_and(Path::is_dir)
	{
		return Ok("[--] Claude Desktop (chat) : non trouvé".to_string());
	}
	jsonEntry_set(
		&path,
		json!({ "command": layout.binary.to_string_lossy(), "args": ["--config-dir", layout.configDir.to_string_lossy()] }),
		false,
	)?;
	return Ok(format!(
		"[ok] Claude Desktop (chat) : déclaré en stdio dans {}",
		path.display()
	));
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
			std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
				.map_err(|err| format!("droits de {} : {}", path.display(), err))?;
		}
		return Ok(());
	}
	// a file holding the token is restricted to the user
	let mode = match std::fs::metadata(&path)
	{
		Ok(_) if secret => 0o600,
		Ok(meta) => meta.permissions().mode() & 0o777,
		Err(_) => 0o600,
	};
	if previous.is_some()
	{
		let stamp = time::OffsetDateTime::now_utc()
			.format(time::macros::format_description!(
				"[year][month][day]-[hour][minute][second]"
			))
			.unwrap_or_default();
		let backup = PathBuf::from(format!("{}.bak-defib-{}", path.display(), stamp));
		std::fs::copy(&path, &backup)
			.map_err(|err| format!("sauvegarde {} impossible : {}", backup.display(), err))?;
		std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o600))
			.map_err(|err| format!("droits de {} : {}", backup.display(), err))?;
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
		use std::os::unix::fs::OpenOptionsExt;
		let mut file = std::fs::OpenOptions::new()
			.write(true)
			.create(true)
			.truncate(true)
			.mode(mode)
			.open(&staging)
			.map_err(|err| format!("écriture de {} impossible : {}", staging.display(), err))?;
		file.set_permissions(std::fs::Permissions::from_mode(mode))
			.and_then(|_| file.write_all(content.as_bytes()))
			.and_then(|_| file.sync_all())
			.map_err(|err| format!("écriture de {} impossible : {}", staging.display(), err))?;
	}
	return std::fs::rename(&staging, path)
		.map_err(|err| format!("remplacement de {} impossible : {}", path.display(), err));
}

#[cfg(test)]
mod tests
{
	use super::*;

	#[test]
	fn secret_eq_compares_whole_value()
	{
		assert!(secret_eq("abcd", "abcd"));
		assert!(!secret_eq("abce", "abcd"));
		assert!(!secret_eq("abc", "abcd"));
		assert!(!secret_eq("", "abcd"));
	}
}
