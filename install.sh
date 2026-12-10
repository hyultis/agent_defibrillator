#!/usr/bin/env bash
# Installe agent_defibrillator pour l'utilisateur courant :
#   - compile en release ;
#   - binaire et commande `defib` dans ~/.local/bin ;
#   - service systemd utilisateur (MCP HTTP local sur 127.0.0.1:8766, jeton Bearer) ;
#   - déclaration dans Claude Code / Claude Desktop (~/.claude.json) et Codex.
# Options transmises à `install` : --port <n>, --no-service.
# Désinstallation : defib uninstall
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# CARGO_TARGET_DIR respecté (ex. dépôt partagé entre deux systèmes)
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
cargo build --quiet --release --manifest-path "$ROOT/Cargo.toml"
exec "$TARGET/release/agent_defibrillator" install "$@"
