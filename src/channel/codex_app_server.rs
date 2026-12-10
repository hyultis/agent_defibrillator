//! Wakes a Codex thread through the local Codex app-server daemon: WebSocket on its
//! control socket `$CODEX_HOME/app-server-control/app-server-control.sock`, JSON-RPC
//! messages `initialize`, `thread/resume`, then `turn/start`. Clients connected to the
//! same daemon (Codex desktop…) see the turn live. Protocol documented by
//! `codex app-server generate-json-schema`.

use std::path::PathBuf;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use crate::channel::codex_thread::codexHome_get;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest wait for the answer to one request: a stuck daemon must not hold the call.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// An open JSON-RPC connection to the daemon.
pub struct CodexAppServer
{
	socket: WebSocketStream<Stream>,
	nextId: u64,
}

impl CodexAppServer
{
	/// Connects to the daemon control socket. `Ok(None)` when the daemon is not running
	/// (no socket, connection refused), so the caller can fall back.
	pub async fn connect() -> Result<Option<CodexAppServer>, String>
	{
		let Some(path) = controlSocket_get()
		else
		{
			return Ok(None);
		};
		let stream = match tokio::time::timeout(CONNECT_TIMEOUT, stream_connect(&path)).await
		{
			Ok(Ok(stream)) => stream,
			Ok(Err(err)) =>
			{
				htrace::HTrace!("démon codex injoignable ({}) : {}", path.display(), err);
				return Ok(None);
			}
			Err(_) => return Err(format!("connexion à {} : délai dépassé", path.display())),
		};
		let (socket, _) = tokio::time::timeout(
			CONNECT_TIMEOUT,
			tokio_tungstenite::client_async("ws://localhost/", stream),
		)
		.await
		.map_err(|_| "poignée de main WebSocket codex : délai dépassé".to_string())?
		.map_err(|err| format!("poignée de main WebSocket codex refusée : {}", err))?;

		let mut server = CodexAppServer { socket, nextId: 1 };
		server
			.request(
				"initialize",
				json!({ "clientInfo": { "name": "agent_defibrillator", "version": env!("CARGO_PKG_VERSION") } }),
			)
			.await
			.map_err(|err| format!("initialize codex : {}", err))?;
		server.notify("initialized", json!({})).await?;
		return Ok(Some(server));
	}

	/// Resumes the thread and starts a turn with `message`; returns the turn id.
	pub async fn turn_start(&mut self, threadId: &str, message: &str) -> Result<String, String>
	{
		self.request(
			"thread/resume",
			json!({ "threadId": threadId, "excludeTurns": true }),
		)
		.await
		.map_err(|err| format!("thread/resume « {} » : {}", threadId, err))?;
		let response = self
			.request(
				"turn/start",
				json!({ "threadId": threadId, "input": [{ "type": "text", "text": message }] }),
			)
			.await
			.map_err(|err| format!("turn/start « {} » : {}", threadId, err))?;
		return response
			.pointer("/turn/id")
			.and_then(Value::as_str)
			.map(str::to_string)
			.ok_or_else(|| format!("réponse turn/start sans identifiant de tour : {}", response));
	}

	/// Reads notifications until `turn/completed` for this turn; returns the last agent message.
	/// Server requests (approvals…) are left to the other clients of the daemon.
	pub async fn turnEnd_wait(&mut self, threadId: &str, turnId: &str) -> Result<String, String>
	{
		let mut lastMessage = String::new();
		loop
		{
			let message = match self.message_read().await
			{
				Some(message) => message,
				None =>
				{
					return Err("connexion au démon codex fermée avant la fin du tour".to_string());
				}
			};
			let params = message.get("params");
			let sameTurn = |params: &Value| {
				params.get("threadId").and_then(Value::as_str) == Some(threadId)
					&& params
						.get("turnId")
						.or_else(|| params.pointer("/turn/id"))
						.and_then(Value::as_str)
						== Some(turnId)
			};
			match (message.get("method").and_then(Value::as_str), params)
			{
				(Some("item/completed"), Some(params)) if sameTurn(params) =>
				{
					let item = &params["item"];
					if item["type"] == "agentMessage"
						&& let Some(text) = item["text"].as_str()
					{
						lastMessage = text.to_string();
					}
				}
				(Some("turn/completed"), Some(params)) if sameTurn(params) =>
				{
					let turn = &params["turn"];
					return match turn["status"].as_str()
					{
						Some("completed") => Ok(lastMessage),
						status => Err(format!(
							"tour codex terminé avec le statut {:?} : {}",
							status.unwrap_or("inconnu"),
							turn.get("error").unwrap_or(&Value::Null)
						)),
					};
				}
				_ =>
				{}
			}
		}
	}

	async fn request(&mut self, method: &str, params: Value) -> Result<Value, String>
	{
		let id = self.nextId;
		self.nextId += 1;
		self.message_write(
			&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
		)
		.await?;
		let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
		loop
		{
			let message = tokio::time::timeout_at(deadline, self.message_read())
				.await
				.map_err(|_| {
					format!(
						"le démon codex ne répond pas à `{}` après {:?}",
						method, REQUEST_TIMEOUT
					)
				})?
				.ok_or("connexion au démon codex fermée")?;
			// skip notifications and server requests: only our response matters here
			if message.get("method").is_some()
				|| message.get("id").and_then(Value::as_u64) != Some(id)
			{
				continue;
			}
			if let Some(error) = message.get("error")
			{
				return Err(error.to_string());
			}
			return Ok(message.get("result").cloned().unwrap_or(Value::Null));
		}
	}

	async fn notify(&mut self, method: &str, params: Value) -> Result<(), String>
	{
		return self
			.message_write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
			.await;
	}

	async fn message_write(&mut self, message: &Value) -> Result<(), String>
	{
		return self
			.socket
			.send(Message::text(message.to_string()))
			.await
			.map_err(|err| format!("écriture vers le démon codex impossible : {}", err));
	}

	/// Next JSON message (text frames), skipping control frames and unparsable text;
	/// `None` when the connection ends.
	async fn message_read(&mut self) -> Option<Value>
	{
		loop
		{
			match self.socket.next().await?.ok()?
			{
				Message::Text(text) =>
				{
					if let Ok(message) = serde_json::from_str::<Value>(text.as_str())
					{
						return Some(message);
					}
				}
				Message::Close(_) => return None,
				_ =>
				{}
			}
		}
	}
}

#[cfg(unix)]
type Stream = tokio::net::UnixStream;
#[cfg(windows)]
type Stream = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(unix)]
async fn stream_connect(path: &std::path::Path) -> std::io::Result<Stream>
{
	return tokio::net::UnixStream::connect(path).await;
}

/// Transport of the Codex daemon under Windows: still to be observed.
#[cfg(windows)]
async fn stream_connect(_path: &std::path::Path) -> std::io::Result<Stream>
{
	return Err(std::io::Error::new(
		std::io::ErrorKind::Unsupported,
		"démon codex non pris en charge sous Windows",
	));
}

/// `$CODEX_HOME/app-server-control/app-server-control.sock`.
fn controlSocket_get() -> Option<PathBuf>
{
	return Some(
		codexHome_get()?
			.join("app-server-control")
			.join("app-server-control.sock"),
	);
}
