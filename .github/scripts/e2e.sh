#!/usr/bin/env bash
# End-to-end check without any agent, in a throwaway HOME: install, HTTP server with
# its token (401 without, 200 with), client declarations, doctor, uninstall.
#   e2e.sh <binary> service    install the user service too (macOS: launchd)
#   e2e.sh <binary> no-service start the server by hand (Linux runners have no user systemd)
set -euo pipefail

BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
MODE="$2"
PORT=18766
URL="http://127.0.0.1:$PORT/mcp"

TMP_HOME="$(mktemp -d)"
HOME="$TMP_HOME"
export HOME
unset XDG_CONFIG_HOME CODEX_HOME CLAUDE_CONFIG_DIR
case "$(uname -s)" in
	Darwin) CONFIG="$HOME/Library/Application Support/agent_defibrillator" ;;
	*) CONFIG="$HOME/.config/agent_defibrillator" ;;
esac
# clients present: their declarations must be written
echo '{}' > "$HOME/.claude.json"
mkdir -p "$HOME/.codex"

fail() { echo "::error::$*"; exit 1; }

serverPid=""
cleanup()
{
	[ -n "$serverPid" ] && kill "$serverPid" 2>/dev/null || true
	"$HOME/.local/bin/agent_defibrillator" uninstall >/dev/null 2>&1 || true
	rm -rf "$TMP_HOME"
}
trap cleanup EXIT

if [ "$MODE" = service ]; then
	"$BIN" install --port "$PORT"
else
	"$BIN" install --port "$PORT" --no-service
	"$HOME/.local/bin/agent_defibrillator" --http "127.0.0.1:$PORT" &
	serverPid=$!
fi

[ -x "$HOME/.local/bin/agent_defibrillator" ] || fail "binary not installed"
[ -L "$HOME/.local/bin/defib" ] || fail "defib link not installed"
[ -f "$CONFIG/http-token" ] || fail "token not created in $CONFIG"
TOKEN="$(cat "$CONFIG/http-token")"
grep -q '"agent_defibrillator"' "$HOME/.claude.json" || fail "Claude Code declaration missing"
grep -q 'agent_defibrillator' "$HOME/.codex/config.toml" || fail "Codex declaration missing"

# configuration folder and token private to the user
case "$(uname -s)" in
	Darwin) mode() { stat -f '%Lp' "$1"; } ;;
	*) mode() { stat -c '%a' "$1"; } ;;
esac
[ "$(mode "$CONFIG")" = 700 ] || fail "config folder mode $(mode "$CONFIG")"
[ "$(mode "$CONFIG/http-token")" = 600 ] || fail "token mode $(mode "$CONFIG/http-token")"

for _ in $(seq 1 50); do
	curl -s -o /dev/null "$URL" && break
	sleep 0.2
done

INIT='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"e2e","version":"1"}}}'
status()
{
	curl -s -o /dev/null -w '%{http_code}' -X POST "$URL" \
		-H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
		"$@" -d "$INIT"
}
[ "$(status)" = 401 ] || fail "request without token not refused"
[ "$(status -H "Authorization: Bearer wrong")" = 401 ] || fail "wrong token not refused"
[ "$(status -H "Authorization: Bearer $TOKEN")" = 200 ] || fail "request with token refused"
[ "$(status -H "Authorization: Bearer $TOKEN" -H 'Origin: http://evil.example')" = 403 ] || fail "browser request not refused"

"$HOME/.local/bin/defib" version
"$HOME/.local/bin/defib" doctor || true

"$HOME/.local/bin/agent_defibrillator" uninstall
[ ! -e "$HOME/.local/bin/agent_defibrillator" ] || fail "binary left after uninstall"
if [ "$MODE" = service ] && [ "$(uname -s)" = Darwin ]; then
	[ ! -e "$HOME/Library/LaunchAgents/io.github.hyultis.agent_defibrillator.plist" ] || fail "launchd agent left after uninstall"
fi
echo "e2e ok"
