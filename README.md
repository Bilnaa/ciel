# hermes-desk

Utiliser une instance centrale de [Hermes Agent](https://hermes-agent.nousresearch.com/) comme si elle était installée sur une autre machine : espace de travail distant monté côté Hermes, et une application de bureau (Rune) qui parlent à la même instance qu'en local.

Le dépôt est un espace de travail Rust de quatre crates :

| Crate | Rôle |
| --- | --- |
| `crates/core` (`hermes-desk-core`) | Protocole partagé, exécuteur local confiné, hub HTTP/SSE (Axum), client HTTP/SSE, serveur MCP stdio. |
| `crates/cli` (`hermes-desk`) | Un seul binaire : `serve`, `mcp`, `connect`, `workspaces`, `config`. |
| `crates/app` (`hermes-desk-app`) | Application de bureau : interface, chat en continu, pièces jointes, terminal interactif. S'appuie sur Rune et sur les composants OpenCode (`rune_kit`, `rune_theme_opencode`). |
| `crates/terminal` (`hermes-desk-terminal`) | Cœur de terminal VT (`libghostty-vt` v1.4.0, commit `83fb95624b`) et rendu d'écran, repris du paquet terminal d'OpenCode. |

## Comment ça tient ensemble

```
machine Hermes (WSL, serveur…)                Mac / PC
┌──────────────────────────────────┐        ┌──────────────────────────┐
│ hermes-desk serve  (hub 7790)    │ ◄────► │ hermes-desk-app          │
│   ├─ /chat  → Hermes API server  │  HTTP  │   chat, terminal, image  │
│   ├─ /media, /sessions, …        │  + SSE │   config ~/.config/      │
│   └─ /agent/* → montages MCP     │        └──────────────────────────┘
│ hermes-desk mcp (stdio)          │
│   └─ Hermes : mcp_servers.hermes_desk
└──────────────────────────────────┘
```

- **Le hub** (`serve`) tourne à côté de Hermes. Il relaie les messages de l'application vers le serveur d'API de Hermes, sert les pièces jointes `MEDIA:` émises par l'agent, et donne les titres de session et la liste des sessions.
- **Le serveur MCP** (`mcp`) expose à Hermes les dossiers montés par les postes clients (`connect`), pour que l'agent lise, écrive, modifie et exécute dessus.
- **L'application** (`hermes-desk-app`) est le poste client : un onglet par session, l'historique, le déroulé des appels d'outils, les images (clic pour agrandir) et un terminal.

### Routes du hub

Toutes les routes exigent `Authorization: Bearer <token>` sauf `/health`.

| Méthode | Route | Effet |
| --- | --- | --- |
| GET | `/health` | État du hub. |
| GET | `/workspaces` | Dossiers montés. |
| POST | `/workspaces/{id}/call` | Appel d'un outil de l'exécuteur sur un montage. |
| POST | `/agent/register`, `/agent/unregister` | Un poste annonce un montage. |
| GET | `/agent/poll` | Un montage attend un appel d'outil de Hermes. |
| POST | `/agent/reply` | Réponse de l'exécuteur distant. |
| POST | `/chat` | Tour de conversation vers Hermes, flux SSE (`ChatEvent`). `stream: false` pour une réponse simple. |
| GET | `/sessions` | Sessions `api_server` de Hermes (id, titre, date, nombre de messages). |
| GET | `/session-title?id=<sid>` | Titre d'une session, tel que Hermes l'a nommée. |
| GET | `/media?path=<absolu>` | Contenu d'une pièce jointe `MEDIA:` (chemin absolu, fichier régulier, sous `$HOME` ou `/tmp`, 64 Mo max). |

## Prérequis

- Rust stable récent (édition 2021 pour `core`, `cli`, `app` ; **édition 2024** pour `terminal`).
- Pour `hermes-desk-terminal` : `zig` 0.17 ou un cache chaud ; `build.rs` télécharge et construit `libghostty-vt` une fois, ou utilise `GHOSTTY_VT_LIB=/chemin/libghostty-vt.a`.
- Pour l'application : macOS (le poste client vise macOS ; Windows et Linux ne sont pas testés).

## Construire

```sh
cargo build --release                 # les quatre crates
cargo build --release -p hermes-desk-cli
cargo build --release -p hermes-desk-app
cargo test --workspace
```

## Configuration

Fichier : `~/.config/hermes-desk/config.toml` (ou `$XDG_CONFIG_HOME/hermes-desk/config.toml`).

| Clé | Variable d'environnement | Défaut | Rôle |
| --- | --- | --- | --- |
| `server_url` | `HERMES_DESK_URL` | `http://127.0.0.1:7790` | Adresse du hub. |
| `token` | `HERMES_DESK_TOKEN` | — | Jeton partagé entre le hub et les clients. |
| `hermes_url` | `HERMES_API_URL` | `http://127.0.0.1:8642/v1/chat/completions` | Serveur d'API de Hermes. |
| `hermes_key` | `HERMES_API_KEY` puis `API_SERVER_KEY` | — | Clé du serveur d'API. |
| `hermes_db` | `HERMES_STATE_DB` | — | `state.db` du profil Hermes, pour les titres et la liste des sessions. |

Les variables d'environnement l'emportent sur le fichier.

## Démarrer

1. Le hub, à côté de Hermes :

   ```sh
   HERMES_API_KEY=... HERMES_DESK_TOKEN=... HERMES_STATE_DB=~/.hermes/profiles/<profil>/state.db \
     hermes-desk serve --host 127.0.0.1 --port 7792
   ```

2. Le serveur MCP dans la configuration de Hermes :

   ```yaml
   mcp_servers:
     hermes_desk:
       command: hermes-desk
       args: ["mcp"]
       env:
         HERMES_DESK_URL: "http://127.0.0.1:7792"
         HERMES_DESK_TOKEN: "..."
   ```

3. Sur le poste client, monter un dossier puis converser :

   ```sh
   hermes-desk config --set-server http://<hote>:7792 --set-token <token>
   hermes-desk connect .
   ```

   Ou ouvrir l'application, renseigner l'adresse du hub et le jeton dans **Réglages**, et discuter.

## Pièces jointes

L'agent annonce une image en fin de réponse par une ligne `MEDIA:<chemin absolu>`, sur le côté machine Hermes. L'application retire cette ligne du texte, demande le fichier au hub (`GET /media`), et l'affiche dans la conversation. Un clic l'ouvre en plein écran : zoom, déplacement, Échap ou clic sur le fond pour fermer.

## Terminal

`hermes-desk-terminal` embarque `libghostty-vt` et son rendu. Il sert le terminal interactif de l'application : un vrai shell, saisi directement dans la grille, sans zone de saisie séparée.

## Contrôles

Les mêmes garde-fous que la CI OpenCode, en plus léger :

```sh
bash scripts/guardrails.sh         # cargo fmt --check puis clippy -D warnings
cargo test --workspace
```

`.github/workflows/check.yml` les rejoue sur chaque PR et sur `main` (Ubuntu 24.04, cache Cargo et cache `libghostty-vt`). `rust-toolchain.toml` fixe la version de Rust du dépôt.

## Licence

MIT — voir [`LICENSE`](LICENSE).
