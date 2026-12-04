use anyhow::Result;
use clap::{Parser, Subcommand};
use phppilot::lsp::run_lsp_stdio;
use phppilot::mcp::run_mcp_stdio;
use phppilot::setup::{IntelephenseMode, SetupOptions, resolve_user_settings_path, run_setup};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "phppilot",
    version,
    about = "PHPPilot for Zed — PHP, Yii2, Yii3, Symfony, and Laravel LSP, MCP server, and project bootstrapper"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Start the PHPPilot Language Server over stdio
    Lsp,
    /// Start the PHPPilot Model Context Protocol (MCP) server over stdio
    Mcp {
        /// Project root directory (defaults to current working directory)
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Detect the PHP framework/tools and configure Zed user and project settings
    Setup {
        /// Project root directory (defaults to current working directory)
        #[arg(long)]
        project: Option<PathBuf>,
        /// Intelephense Premium licence key (falls back to Free version if invalid or omitted)
        #[arg(long)]
        intelephense_key: Option<String>,
        /// Custom path to Zed user settings.json
        #[arg(long)]
        user_settings: Option<PathBuf>,
        /// Prefer the official `laravel-official` extension over Community Edition `laravel`
        #[arg(long, default_value_t = false)]
        official_laravel: bool,
        /// Do not prompt interactively for an Intelephense key
        #[arg(long, default_value_t = false)]
        non_interactive: bool,
    },
}

fn interactive_key_prompt() -> Option<String> {
    eprint!("Enter Intelephense Premium licence key (or press Enter for Free version): ");
    io::stderr().flush().ok();
    let mut buf = String::new();
    io::stdin().read_line(&mut buf).ok()?;
    Some(buf)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Lsp => {
            run_lsp_stdio().await;
            Ok(())
        }
        Commands::Mcp { project } => {
            let root = match project {
                Some(p) => p,
                None => std::env::current_dir()?,
            };
            run_mcp_stdio(root)
        }
        Commands::Setup {
            project,
            intelephense_key,
            user_settings,
            official_laravel,
            non_interactive,
        } => {
            let project_root = match project {
                Some(p) => p,
                None => std::env::current_dir()?,
            };
            let home_dir = std::env::var_os("PHPPILOT_HOME_DIR")
                .or_else(|| std::env::var_os("HOME"))
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));

            let user_settings_path = match user_settings {
                Some(p) => p,
                None => {
                    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
                    resolve_user_settings_path(&home_dir, xdg.as_deref())
                }
            };

            let binary_path = std::env::current_exe()
                .ok()
                .and_then(|p| p.to_str().map(ToOwned::to_owned))
                .unwrap_or_else(|| "phppilot".to_string());

            let opts = SetupOptions {
                project_root,
                user_settings_path: user_settings_path.clone(),
                home_dir,
                cli_intelephense_key: intelephense_key,
                phppilot_binary: binary_path,
                prefer_official_laravel: official_laravel,
            };

            let can_prompt = !non_interactive && io::stdin().is_terminal();
            let prompt_ref: Option<&dyn Fn() -> Option<String>> = if can_prompt {
                Some(&interactive_key_prompt)
            } else {
                None
            };

            let outcome = run_setup(&opts, prompt_ref)?;
            let fw_label = outcome
                .profile
                .framework
                .map(|f| f.display_name())
                .unwrap_or("PHP");

            println!("PHPPilot setup complete for {fw_label} project.");
            match &outcome.intelephense {
                IntelephenseMode::Premium { source, .. } => {
                    println!("Intelephense: Premium version enabled (key source: {source}).");
                }
                IntelephenseMode::Free { reason } => {
                    println!("Intelephense: Free version enabled ({reason}).");
                }
            }

            if outcome.user_settings_changed {
                if let Some(bak) = &outcome.user_settings_backup {
                    println!("Backup written to: {}", bak.display());
                }
                println!(
                    "User settings diff ({}):\n{}",
                    user_settings_path.display(),
                    outcome.user_settings_diff.trim_end()
                );
            } else {
                println!("User settings: no changes needed.");
            }

            if outcome.project_settings_changed {
                println!(
                    "Project settings diff (.zed/settings.json):\n{}",
                    outcome.project_settings_diff.trim_end()
                );
            } else {
                println!("Project settings: no changes needed.");
            }

            Ok(())
        }
    }
}
