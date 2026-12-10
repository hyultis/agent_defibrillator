//! Command line definition (clap): server options and configuration / test commands.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

use crate::install::PORT_DEFAULT;

/// Cargo version and git state of the build (`build.rs`), for `--version`.
const VERSION_SHORT: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("DEFIB_GIT_DESCRIBE"), ")");

const ABOUT: &str = "Serveur MCP pour réveiller des sessions d'agent (Claude Code, Codex…)";

const LONG_ABOUT: &str = "Serveur MCP pour réveiller des sessions d'agent (Claude Code, Codex…).

Sans commande : serveur MCP, en stdio (défaut) ou en HTTP streamable avec --http.
Avec une commande : configuration et tests sans client MCP.";

#[derive(Debug, Parser)]
#[command(
	name = "agent_defibrillator",
	version = VERSION_SHORT,
	about = ABOUT,
	long_about = LONG_ABOUT,
	disable_help_subcommand = true
)]
pub struct Args
{
	/// Dossier de configuration (défaut : $XDG_CONFIG_HOME/agent_defibrillator ou
	/// ~/.config/agent_defibrillator ; macOS : ~/Library/Application Support/agent_defibrillator ;
	/// Windows : %APPDATA%\agent_defibrillator)
	#[arg(long, global = true, value_name = "DOSSIER")]
	pub configDir: Option<PathBuf>,

	/// Sert le MCP en HTTP streamable sur <ADRESSE:PORT>/mcp (ex. 127.0.0.1:8766) au lieu
	/// de stdio ; jeton Bearer exigé, lu dans <dossier de configuration>/http-token
	#[arg(long, value_name = "ADRESSE:PORT")]
	pub http: Option<SocketAddr>,

	/// Windows service: detaches from the console window (set by the scheduled task).
	#[arg(long, hide = true)]
	pub background: bool,

	#[command(subcommand)]
	pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command
{
	/// Applications accessibles et leur canal de réveil
	Applist,

	/// Sessions d'une application : lister, déclarer, s'enregistrer, retirer
	Session
	{
		/// Application (voir `applist`), ex. claude-code, codex
		#[arg(value_name = "APP")]
		application: String,

		#[command(subcommand)]
		action: SessionAction,
	},

	/// Clés déclarées, toutes applications confondues
	Keys
	{
		#[command(subcommand)]
		action: KeysAction,
	},

	/// Réveil détaché d'une session
	Pulse
	{
		/// Clé de la session à réveiller
		#[arg(value_name = "CLÉ")]
		key: String,

		/// Ton secret `from` (renvoyé par `session <app> register`), pas une clé :
		/// il prouve qui réveille
		#[arg(long, value_name = "SECRET")]
		from: String,
	},

	/// Réveil d'une session et attente de la fin de son tour
	PulseWait
	{
		/// Clé de la session à réveiller
		#[arg(value_name = "CLÉ")]
		key: String,

		/// Ton secret `from` (renvoyé par `session <app> register`), pas une clé :
		/// il prouve qui réveille
		#[arg(long, value_name = "SECRET")]
		from: String,

		/// Attente maximale en secondes (plafonnée par la configuration)
		#[arg(long, value_name = "SECONDES")]
		timeout: Option<u64>,
	},

	/// Vérifie configuration, service, sessions, démon codex et commandes de repli
	Doctor,

	/// Fichier de configuration et son contenu
	Config,

	/// Installe pour l'utilisateur : binaire et commande `defib` (~/.local/bin ; Windows :
	/// %LOCALAPPDATA%\Programs\agent_defibrillator, ajouté au PATH), service HTTP local
	/// avec jeton (systemd sous Linux, launchd sous macOS, tâche planifiée sous
	/// Windows), déclaration dans Claude Code / Claude Desktop et Codex
	Install
	{
		/// Port local du service HTTP
		#[arg(long, default_value_t = PORT_DEFAULT, value_parser = clap::value_parser!(u16).range(1..))]
		port: u16,

		/// Sans service (tests, ou serveur lancé à la main)
		#[arg(long)]
		noService: bool,
	},

	/// Retire service, binaire et déclarations des clients (garde la configuration)
	Uninstall,

	/// Version du logiciel, tag et commit git de la compilation
	Version,
}

#[derive(Debug, Subcommand)]
pub enum SessionAction
{
	/// Sessions déclarées et sessions trouvées sur la machine (non déclarées)
	List
	{
		/// Filtre : nom partiel (clé, nom, dossier, identifiant)
		#[arg(value_name = "NOM_PARTIEL")]
		filter: Vec<String>,
	},

	/// Déclare une session trouvée (choix interactif)
	Add
	{
		/// Filtre : nom partiel (clé, nom, dossier, identifiant)
		#[arg(value_name = "NOM_PARTIEL")]
		filter: Vec<String>,
	},

	/// Déclare une session explicitement (non interactif)
	Declare
	{
		#[arg(value_name = "CLÉ")]
		key: String,

		/// Identifiant de session propre à l'application
		#[arg(value_name = "SESSION_ID")]
		sessionId: String,

		/// Dossier de travail absolu de la session
		#[arg(value_name = "CWD")]
		cwd: String,

		#[arg(value_name = "DESCRIPTION")]
		description: Vec<String>,
	},

	/// Auto-déclaration d'un agent : sa session (active) dans le dossier ; reprend la clé
	/// déjà déclarée pour ce dossier, sinon <dossier>-agent
	Register
	{
		/// Dossier du projet (défaut : dossier courant)
		#[arg(long, value_name = "DOSSIER")]
		cwd: Option<String>,

		/// Clé voulue
		#[arg(long, value_name = "CLÉ")]
		key: Option<String>,

		/// Identifiant de sa propre session, si plusieurs sont actives dans le dossier
		#[arg(long, value_name = "ID")]
		sessionId: Option<String>,

		/// Ce que l'agent peut répondre (projet, rôle)
		#[arg(long, value_name = "TEXTE")]
		description: Option<String>,
	},

	/// Retire une session de l'application
	Remove
	{
		#[arg(value_name = "CLÉ")]
		key: String,
	},
}

#[derive(Debug, Subcommand)]
pub enum KeysAction
{
	/// Toutes les clés déclarées et leur application
	List
	{
		/// Filtre : nom partiel (clé ou application)
		#[arg(value_name = "NOM_PARTIEL")]
		filter: Vec<String>,
	},

	/// Retire une clé
	Remove
	{
		#[arg(value_name = "CLÉ")]
		key: String,
	},

	/// IN : la session accepte ou non d'être réveillée par les autres
	In
	{
		#[arg(value_name = "CLÉ")]
		key: String,

		#[arg(value_name = "ÉTAT")]
		state: Switch,
	},

	/// OUT : la session peut ou non réveiller les autres
	Out
	{
		#[arg(value_name = "CLÉ")]
		key: String,

		#[arg(value_name = "ÉTAT")]
		state: Switch,
	},

	/// Nouveau secret `from` pour la clé (l'ancien ne marche plus), affiché une fois
	Secret
	{
		#[arg(value_name = "CLÉ")]
		key: String,
	},
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Switch
{
	On,
	Off,
}

impl Args
{
	pub fn configDir_get(&self) -> Result<PathBuf, String>
	{
		if let Some(dir) = &self.configDir
		{
			return Ok(dir.clone());
		}
		// macOS: the usual place of application data, whatever XDG_CONFIG_HOME says
		#[cfg(target_os = "macos")]
		{
			let home = home_get().ok_or("HOME n'est pas défini : utiliser --config-dir")?;
			return Ok(home
				.join("Library")
				.join("Application Support")
				.join("agent_defibrillator"));
		}
		// Windows: %APPDATA% (roaming application data)
		#[cfg(windows)]
		{
			let appData = std::env::var_os("APPDATA")
				.filter(|value| !value.is_empty())
				.ok_or("APPDATA n'est pas défini : utiliser --config-dir")?;
			return Ok(PathBuf::from(appData).join("agent_defibrillator"));
		}
		#[cfg(not(any(target_os = "macos", windows)))]
		{
			if let Some(xdg) =
				std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty())
			{
				return Ok(PathBuf::from(xdg).join("agent_defibrillator"));
			}
			let home = home_get()
				.ok_or("ni XDG_CONFIG_HOME ni HOME ne sont définis : utiliser --config-dir")?;
			return Ok(home.join(".config").join("agent_defibrillator"));
		}
	}
}

/// The user's home folder: `$HOME`, or under Windows `%USERPROFILE%`.
pub fn home_get() -> Option<PathBuf>
{
	if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty())
	{
		return Some(PathBuf::from(home));
	}
	#[cfg(windows)]
	if let Some(profile) = std::env::var_os("USERPROFILE").filter(|value| !value.is_empty())
	{
		return Some(PathBuf::from(profile));
	}
	return None;
}
