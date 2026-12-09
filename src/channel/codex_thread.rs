//! Codex threads known locally, read from `$CODEX_HOME/session_index.jsonl` (id, name,
//! last update) and the first line of each rollout file `sessions/**/rollout-…-<id>.jsonl`
//! (`session_meta`: cwd, parent thread). Undocumented files of Codex 0.17x.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Largest part of the thread index read (it grows with every update).
const INDEX_MAX: u64 = 64 * 1024 * 1024;
/// Largest first rollout line read (`session_meta`, holds the base instructions).
const META_MAX: u64 = 4 * 1024 * 1024;

/// Number of most recent threads returned.
const RECENT_MAX: usize = 40;

/// A rollout written to within this delay belongs to a thread running a turn.
const ACTIVE_WITHIN: std::time::Duration = std::time::Duration::from_secs(120);

/// A user thread of Codex (sub-agent threads are left out).
pub struct CodexThread
{
	pub id: String,
	pub name: String,
	pub cwd: String,
	/// ISO 8601 timestamp of the last update.
	pub updatedAt: String,
	/// Rollout written to very recently: the thread is probably running a turn.
	pub active: bool,
}

#[derive(Deserialize)]
struct IndexLine
{
	id: String,
	#[serde(default)]
	thread_name: String,
	#[serde(default)]
	updated_at: String,
}

#[derive(Deserialize)]
struct RolloutFirstLine
{
	payload: SessionMeta,
}

#[derive(Deserialize)]
struct SessionMeta
{
	#[serde(default)]
	cwd: String,
	#[serde(default)]
	parent_thread_id: Option<String>,
}

impl CodexThread
{
	/// Most recent user threads first, at most `RECENT_MAX`.
	pub fn recent_get() -> Vec<CodexThread>
	{
		let Some(home) = codexHome_get()
		else
		{
			return Vec::new();
		};
		let Ok(index) = std::fs::File::open(home.join("session_index.jsonl"))
		else
		{
			return Vec::new();
		};

		// the index appends a line per update: keep the last one of each thread
		let mut latest: HashMap<String, IndexLine> = HashMap::new();
		for line in BufReader::new(index.take(INDEX_MAX))
			.lines()
			.map_while(Result::ok)
		{
			if let Ok(entry) = serde_json::from_str::<IndexLine>(&line)
			{
				latest.insert(entry.id.clone(), entry);
			}
		}
		let mut entries: Vec<IndexLine> = latest.into_values().collect();
		entries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

		let rollouts = rollouts_get(&home.join("sessions"));
		return entries
			.into_iter()
			.filter_map(|entry| {
				let rollout = rollouts.get(&entry.id)?;
				let meta = sessionMeta_read(rollout)?;
				if meta.parent_thread_id.is_some()
				{
					return None;
				}
				return Some(CodexThread {
					id: entry.id,
					name: entry.thread_name,
					cwd: meta.cwd,
					updatedAt: entry.updated_at.chars().take(19).collect(),
					active: rollout_isActive(rollout),
				});
			})
			.take(RECENT_MAX)
			.collect();
	}
}

/// Thread id → rollout file, from `sessions/<year>/<month>/<day>/rollout-…-<id>.jsonl`.
fn rollouts_get(dir: &Path) -> HashMap<String, PathBuf>
{
	let mut rollouts = HashMap::new();
	let mut pending = vec![(dir.to_path_buf(), 0)];
	while let Some((current, depth)) = pending.pop()
	{
		let Ok(entries) = std::fs::read_dir(&current)
		else
		{
			continue;
		};
		for entry in entries.flatten()
		{
			let path = entry.path();
			if path.is_dir()
			{
				if depth < 3
				{
					pending.push((path, depth + 1));
				}
				continue;
			}
			let Some(name) = path.file_name().and_then(|name| name.to_str())
			else
			{
				continue;
			};
			// the id is the last 36 characters before `.jsonl` (uuid)
			if let Some(stem) = name
				.strip_prefix("rollout-")
				.and_then(|name| name.strip_suffix(".jsonl"))
				&& stem.len() > 36
				&& stem.is_char_boundary(stem.len() - 36)
			{
				rollouts.insert(stem[stem.len() - 36..].to_string(), path);
			}
		}
	}
	return rollouts;
}

/// Thread id and directory of a rollout file `rollout-…-<id>.jsonl` (sub-agent threads
/// left out).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn rollout_thread(path: &Path) -> Option<(String, String)>
{
	let name = path.file_name()?.to_str()?;
	let stem = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
	if stem.len() <= 36 || !stem.is_char_boundary(stem.len() - 36)
	{
		return None;
	}
	let meta = sessionMeta_read(path)?;
	if meta.parent_thread_id.is_some()
	{
		return None;
	}
	return Some((stem[stem.len() - 36..].to_string(), meta.cwd));
}

fn rollout_isActive(path: &Path) -> bool
{
	return std::fs::metadata(path)
		.and_then(|meta| meta.modified())
		.ok()
		.and_then(|modified| modified.elapsed().ok())
		.is_some_and(|elapsed| elapsed <= ACTIVE_WITHIN);
}

fn sessionMeta_read(path: &Path) -> Option<SessionMeta>
{
	let mut line = String::new();
	BufReader::new(std::fs::File::open(path).ok()?.take(META_MAX))
		.read_line(&mut line)
		.ok()?;
	return serde_json::from_str::<RolloutFirstLine>(&line)
		.ok()
		.map(|first| first.payload);
}

/// `$CODEX_HOME`, or `~/.codex`.
pub fn codexHome_get() -> Option<PathBuf>
{
	if let Some(dir) = std::env::var_os("CODEX_HOME").filter(|value| !value.is_empty())
	{
		return Some(PathBuf::from(dir));
	}
	return Some(PathBuf::from(std::env::var_os("HOME")?).join(".codex"));
}
