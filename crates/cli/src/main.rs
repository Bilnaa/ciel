mod init;

use anyhow::Result;
use ciel_core::{
    client::{run_mount_loop, HubClient},
    config::Config,
    executor::Executor,
    hub::{serve, HubConfig},
    mcp,
    protocol::{ChatEvent, ChatRequest, RegisterRequest},
};
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

#[derive(Parser)]
#[command(
    name = "ciel",
    version,
    about = "Remote workspace & desktop bridge for Hermes Agent"
)]
struct Cli {
    #[arg(long, global = true)]
    server: Option<String>,
    #[arg(long, global = true)]
    token: Option<String>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the central hub server (usually alongside Hermes)
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 7790)]
        port: u16,
        #[arg(long)]
        hermes_url: Option<String>,
        #[arg(long)]
        hermes_key: Option<String>,
        #[arg(long)]
        hermes_db: Option<PathBuf>,
        #[arg(long)]
        echo: bool,
    },
    /// Run the stdio MCP server exposing mounted workspaces to Hermes
    Mcp,
    /// Mount a local directory and start an interactive streaming session
    Connect {
        #[arg(default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        read_only: bool,
        #[arg(long)]
        no_exec: bool,
        /// Folder linked to this workspace (repeatable): read, write and exec allowed there too
        #[arg(long = "folder")]
        folders: Vec<PathBuf>,
        #[arg(short, long)]
        prompt: Option<String>,
        #[arg(short, long)]
        daemon: bool,
    },
    /// List mounted workspaces on the hub
    Workspaces,
    /// First-run setup on the machine running Hermes: config, pairing code, service, MCP
    Init {
        /// Hermes profile name (defaults to the only one, or asks)
        #[arg(long)]
        profile: Option<String>,
        /// Address the hub listens on (127.0.0.1 = this machine only, 0.0.0.0 = all)
        #[arg(long)]
        host: Option<String>,
        /// Hub port
        #[arg(long)]
        port: Option<u16>,
        /// Do not install the per-user service
        #[arg(long)]
        no_service: bool,
        /// Do not register the MCP server in Hermes
        #[arg(long)]
        no_mcp: bool,
        /// Accept every default without asking (non-interactive)
        #[arg(long, short = 'y')]
        yes: bool,
        /// Mint a fresh pairing code
        #[arg(long)]
        rotate_pair: bool,
    },
    /// Show or update configuration
    Config {
        #[arg(long)]
        set_server: Option<String>,
        #[arg(long)]
        set_token: Option<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut cfg = Config::load()?;
    if let Some(s) = cli.server {
        cfg.server_url = s;
    }
    if let Some(t) = cli.token {
        cfg.token = t;
    }

    match cli.command {
        Commands::Serve {
            host,
            port,
            hermes_url,
            hermes_key,
            hermes_db,
            echo,
        } => {
            let hub_cfg = HubConfig {
                token: cfg.token,
                hermes_url: hermes_url.unwrap_or(cfg.hermes_url),
                hermes_key: hermes_key.unwrap_or(cfg.hermes_key),
                hermes_db: hermes_db.or_else(|| cfg.hermes_db.map(PathBuf::from)),
                echo_mode: echo,
                state_dir: None,
                hermes_home: ciel_core::agents::hermes_root(),
            };
            serve(&host, port, hub_cfg).await?;
        }
        Commands::Mcp => {
            let client = HubClient::new(cfg.server_url, cfg.token);
            mcp::run_stdio(client).await?;
        }
        Commands::Workspaces => {
            let client = HubClient::new(cfg.server_url, cfg.token);
            let list = client.list_workspaces().await?;
            println!("{}", serde_json::to_string_pretty(&list)?);
        }
        Commands::Init {
            profile,
            host,
            port,
            no_service,
            no_mcp,
            yes,
            rotate_pair,
        } => {
            init::run(init::InitArgs {
                profile,
                host,
                port,
                no_service,
                no_mcp,
                yes,
                rotate_pair,
            })
            .await?;
        }
        Commands::Config {
            set_server,
            set_token,
        } => {
            let mut changed = false;
            if let Some(s) = set_server {
                cfg.server_url = s;
                changed = true;
            }
            if let Some(t) = set_token {
                cfg.token = t;
                changed = true;
            }
            if changed {
                let path = cfg.save()?;
                println!("Saved config to {}", path.display());
            } else {
                println!("Config path: {}", Config::path().display());
                println!("server_url = {}", cfg.server_url);
                println!("hermes_url = {}", cfg.hermes_url);
                println!("token_set  = {}", !cfg.token.is_empty());
            }
        }
        Commands::Connect {
            dir,
            name,
            read_only,
            no_exec,
            folders,
            prompt,
            daemon,
        } => {
            let mut executor = Executor::new(dir, read_only, no_exec)?;
            let linked: Vec<String> = folders
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            executor.set_extra_roots(&linked);
            let root_str = executor.root().to_string_lossy().to_string();
            let ws_name = name.unwrap_or_else(|| {
                executor
                    .root()
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "workspace".to_string())
            });
            let host = hostname::get()
                .map(|h| h.to_string_lossy().to_string())
                .unwrap_or_else(|_| "client".to_string());
            let client = HubClient::new(cfg.server_url, cfg.token);
            let ws = client
                .register(&RegisterRequest {
                    id: None,
                    name: ws_name,
                    host,
                    os: std::env::consts::OS.to_string(),
                    root: root_str,
                    folders: executor.extra_roots(),
                    read_only,
                    no_exec,
                })
                .await?;
            eprintln!("Mounted workspace '{}' ({})", ws.id, ws.root);

            let (stop_tx, stop_rx) = watch::channel(false);
            let mount_handle = tokio::spawn(run_mount_loop(
                client.clone(),
                ws.id.clone(),
                executor,
                ws.name.clone(),
                stop_rx,
            ));

            if daemon {
                tokio::signal::ctrl_c().await?;
                let _ = stop_tx.send(true);
                let _ = mount_handle.await;
                return Ok(());
            }

            // Commands run in their own process group, which Ctrl-C does not reach: unmount first.
            let stop_tx = std::sync::Arc::new(stop_tx);
            tokio::spawn({
                let stop_tx = stop_tx.clone();
                async move {
                    if tokio::signal::ctrl_c().await.is_ok() {
                        let _ = stop_tx.send(true);
                        let unmounted = stop_tx.closed();
                        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), unmounted)
                            .await;
                        std::process::exit(130);
                    }
                }
            });

            if let Some(p) = prompt {
                let req = ChatRequest {
                    message: p,
                    workspace_id: Some(ws.id.clone()),
                    session_key: Some(ws.id.clone()),
                    session_id: None,
                    stream: true,
                    agent: None,
                    mode: Default::default(),
                };
                client
                    .chat_stream(&req, |ev| match ev {
                        ChatEvent::Delta { content } => {
                            print!("{content}");
                            let _ = std::io::stdout().flush();
                        }
                        ChatEvent::ToolStart { tool, preview, .. } => {
                            eprintln!("\n[tool] {tool} {preview}");
                        }
                        ChatEvent::ToolComplete { .. } | ChatEvent::Reasoning { .. } => {}
                        ChatEvent::Approval { command, .. } => {
                            eprintln!("\n[approval needed, answer in the Ciel app] {command}");
                        }
                        ChatEvent::ApprovalOver { .. } | ChatEvent::Started { .. } => {}
                        ChatEvent::Done { .. } => println!(),
                        ChatEvent::Error { error } => eprintln!("\nError: {error}"),
                        ChatEvent::Reconnecting { attempt, max } => {
                            eprintln!("\n[reconnecting {attempt}/{max}]");
                        }
                    })
                    .await?;
                let _ = stop_tx.send(true);
                let _ = mount_handle.await;
                return Ok(());
            }

            // Interactive streaming REPL
            let mut session_id: Option<String> = None;
            let mut lines = BufReader::new(tokio::io::stdin()).lines();
            loop {
                print!("> ");
                let _ = std::io::stdout().flush();
                let Some(line) = lines.next_line().await? else {
                    break;
                };
                let msg = line.trim();
                if msg.is_empty() {
                    continue;
                }
                if msg == "/quit" || msg == "/exit" {
                    break;
                }
                let req = ChatRequest {
                    message: msg.to_string(),
                    workspace_id: Some(ws.id.clone()),
                    session_key: Some(ws.id.clone()),
                    session_id: session_id.clone(),
                    stream: true,
                    agent: None,
                    mode: Default::default(),
                };
                match client
                    .chat_stream(&req, |ev| match ev {
                        ChatEvent::Delta { content } => {
                            print!("{content}");
                            let _ = std::io::stdout().flush();
                        }
                        ChatEvent::ToolStart { tool, preview, .. } => {
                            eprintln!("\n[tool] {tool} {preview}");
                        }
                        ChatEvent::ToolComplete { .. } | ChatEvent::Reasoning { .. } => {}
                        ChatEvent::Approval { command, .. } => {
                            eprintln!("\n[approval needed, answer in the Ciel app] {command}");
                        }
                        ChatEvent::ApprovalOver { .. } | ChatEvent::Started { .. } => {}
                        ChatEvent::Done { .. } => println!(),
                        ChatEvent::Error { error } => eprintln!("\nError: {error}"),
                        ChatEvent::Reconnecting { attempt, max } => {
                            eprintln!("\n[reconnecting {attempt}/{max}]");
                        }
                    })
                    .await
                {
                    Ok(sid) => {
                        if sid.is_some() {
                            session_id = sid;
                        }
                    }
                    Err(e) => eprintln!("Error: {e}"),
                }
            }
            let _ = stop_tx.send(true);
            let _ = mount_handle.await;
        }
    }
    Ok(())
}
