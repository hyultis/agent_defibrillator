# agent_defibrillator

Serveur MCP qui permet à un agent IA de **réveiller une autre session d'agent**
(sur un autre projet), par exemple après lui avoir déposé une demande
d'information dans sa boîte Agent Mail.

Le serveur **ne fait que réveiller** : la session réveillée reçoit uniquement
le message de réveil défini dans la configuration, jamais un contenu fourni
par l'appelant, et aucun outil MCP ne permet de définir une commande.

Les sessions réveillables sont déclarées sous une **clé explicite unique**
(ex. `projet1-agent`) qui pointe vers une **application**
(`claude-code`, `codex`…) et un identifiant de session propre à cette
application.

## Canaux de réveil

| canal (`channel`) | application | fonctionnement |
|---|---|---|
| `claude-peer` | `claude-code` (Claude Desktop, CLI) | session **ouverte** : le réveil est déposé sur son socket de messagerie local, comme un message d'une autre session Claude ; elle le traite dès qu'elle est inactive. Session fermée : repli sur la commande (`claude --resume … -p …`). |
| `codex-app-server` | `codex` | démon `codex app-server` lancé : nouveau tour sur le thread (`thread/resume` + `turn/start`) via son socket de contrôle, visible des clients du démon. Démon arrêté : repli sur la commande (`codex exec resume …`). |
| `command` | toute autre | lance `command` + `args`. |

Pour `claude-peer` et `codex-app-server`, `args` vide interdit le repli.

`claude-peer` repose sur le protocole **interne et non documenté** de Claude
Code (observé en 2.1.x, `peerProtocol` 1) : registre
`~/.claude/sessions/<pid>.json`, jeton `peerToken` du fichier
`<pid>.<sha256>.key`. Une mise à jour de Claude Code peut le casser ; le serveur
refuse alors un `peerProtocol` différent.

Avec `pulse_wait` :

- `command` : renvoie la sortie de la commande ;
- `codex-app-server` : renvoie le dernier message de l'agent pour ce tour ;
- `claude-peer` : attend que la session redevienne inactive, sans réponse (elle
  répond par ses propres moyens).

## Construction

```bash
cargo build --release
```

## Configuration et tests en ligne de commande

Le script `./defib` (à la racine) compile le binaire si besoin et lance une
commande, sans client MCP :

```bash
./defib                               # aide
./defib applist                       # applications et leur canal
./defib session claude-code list      # sessions déclarées + sessions trouvées non déclarées
./defib session codex list projet1    # filtrées par nom partiel (clé, nom, dossier, id)
./defib session claude-code add       # déclare une session trouvée (choix interactif)
./defib session codex disable <clé>   # reste déclarée, réveil refusé (enable pour réactiver)
./defib session codex remove <clé>
./defib pulse <clé> --from <clé>
./defib pulse-wait <clé> --timeout 60
./defib doctor                        # vérifie config, sessions, démon codex, commandes de repli
```

Sessions trouvées : sessions Claude Code / Claude Desktop ouvertes (registre
local), threads Codex récents (`~/.codex/session_index.jsonl`, hors
sous-agents). Autres commandes : `sessions` (toutes les sessions déclarées),
`config`, `session <app> declare <clé> <sessionId> <cwd> [description]`
(sans interaction). Option globale `--config-dir <dossier>` avant la
commande (ex. `./defib --config-dir /tmp/test doctor`).

## Lancement

```bash
# stdio (défaut) : le client MCP lance le binaire
agent_defibrillator

# HTTP streamable : un serveur résident, sur http://127.0.0.1:7878/mcp
agent_defibrillator --http 127.0.0.1:7878

# dossier de configuration explicite
agent_defibrillator --config-dir ~/.config/agent_defibrillator
```

Le mode HTTP n'accepte qu'une adresse locale (pas d'authentification) et
refuse les requêtes de navigateur (en-tête `Origin`). Les traces ne sont
écrites que dans des fichiers (`traces/`), jamais sur la console.

Exemple de déclaration côté Claude Code :

```bash
claude mcp add --scope user agent_defibrillator -- /chemin/vers/agent_defibrillator
```

## Outils MCP

| outil | rôle |
|---|---|
| `guide` | explication détaillée : concepts, placeholders, démarche |
| `session_list` | sessions réveillables (clé, application, répertoire, description) |
| `session_discover` | sessions trouvées sur la machine par application (`application` optionnel) : sessions Claude ouvertes, threads Codex récents (`sessionId`, répertoire, nom, état, clés déjà déclarées) |
| `session_declare` / `session_remove` | déclarer ou retirer une session |
| `application_list` | applications et leur commande de reprise (lecture seule) |
| `pulse` | réveil **détaché** (recommandé) |
| `pulse_wait` | réveil et **attente** de la fin de la session (déconseillé : quota de tokens) |

`pulse` et `pulse_wait` n'acceptent que `key` (session à réveiller), `from`
(clé déclarée de l'appelant) et, pour `pulse_wait`, `timeoutSecs`.

## Configuration

Fichier `defibrillator.json` dans le dossier de configuration
(défaut : `$XDG_CONFIG_HOME/agent_defibrillator` ou `~/.config/agent_defibrillator`),
éditable à la main ; les sessions sont aussi déclarables via MCP, les
applications **uniquement** dans ce fichier :

```json
{
	"applications": {
		"claude-code": { "description": "…", "channel": "claude-peer", "command": "claude", "args": ["--resume", "{sessionId}", "-p", "{message}"] },
		"codex": { "description": "…", "channel": "codex-app-server", "command": "codex", "args": ["exec", "resume", "{sessionId}", "{message}"] }
	},
	"sessions": {
		"projet1-agent": {
			"application": "codex",
			"sessionId": "<identifiant de la session codex>",
			"cwd": "/home/moi/projets/projet1",
			"description": "agent principal de projet1",
			"enabled": true
		}
	},
	"pulse": {
		"wakeMessage": "[agent_defibrillator] Réveil demandé par la session « {from} ». Consulte ta boîte Agent Mail et traite les messages en attente.",
		"waitTimeoutSecs": 600,
		"maxOutputBytes": 20000
	}
}
```

Placeholders utilisables dans `args` : `{sessionId}`, `{message}` (le message
de réveil `pulse/wakeMessage`), `{cwd}`, `{key}`, `{from}` ; `{{` et `}}` pour
des accolades littérales. La commande est lancée **sans shell**, dans le
répertoire `cwd` de la session. Un `sessionId` est un identifiant
(alphanumérique, `-`, `_`, `.`, `:`, sans `-` initial) : il ne peut pas
injecter d'option.

Le message de réveil reçu porte en plus l'heure du réveil (Claude Code ignore
un message identique au précédent du même expéditeur).

Les applications `claude-code` et `codex` sont préréglées à la première
exécution. Pour le repli de Claude Code en mode non interactif, ajouter si
besoin un `--permission-mode` dans `args`. Si `claude` n'est pas dans le `PATH`
du serveur (installation via Claude Desktop seule), mettre son chemin complet
dans `command` ou vider `args`.

Autres dossiers :

- `pulses/` : sortie de chaque `pulse` détaché (`<clé>_<horodatage>.log`) ;
- `traces/` : traces Htrace du serveur.
