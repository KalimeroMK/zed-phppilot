use crate::debug::{XDEBUG_DEFAULT_PORT, build_debug_configurations, merge_debug_scenarios};
use crate::framework::detect::{PhpFramework, ProjectProfile, detect_project_profile};
use crate::parse::jsonc::{parse_jsonc, set_jsonc_value, simple_line_diff};
use crate::tasks::{build_project_tasks, merge_task_templates};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PHPPILOT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum IntelephenseMode {
    Premium { licence_key: String, source: String },
    Free { reason: String },
}

impl IntelephenseMode {
    pub fn is_premium(&self) -> bool {
        matches!(self, Self::Premium { .. })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PhpPilotMarker {
    pub phppilot: bool,
    pub version: String,
    pub framework: Option<String>,
    pub declined: bool,
    pub intelephense_mode: String,
    pub owned_keys: Vec<String>,
    #[serde(default)]
    pub owned_values: BTreeMap<String, Value>,
    #[serde(default)]
    pub owned_tasks: BTreeMap<String, Value>,
    #[serde(default)]
    pub owned_debug_scenarios: BTreeMap<String, Value>,
}

#[derive(Debug, Clone)]
pub struct SetupOptions {
    pub project_root: PathBuf,
    pub user_settings_path: PathBuf,
    pub home_dir: PathBuf,
    pub cli_intelephense_key: Option<String>,
    pub phppilot_binary: String,
    pub prefer_official_laravel: bool,
    /// Also enable Phpactor next to Intelephense. Off by default: Zed merges the
    /// answers of every enabled server, so two general PHP servers show each
    /// hover and completion twice.
    pub with_phpactor: bool,
    /// Edit `auto_install_extensions` in the user settings file. False on a
    /// remote host, where that file belongs to the machine running the Zed UI.
    pub write_user_settings: bool,
    /// Stay inside the project: do not read or write the user's Zed settings
    /// and do not look for a licence key under the home directory. Set when
    /// the setup is started from the editor, where the language server keeps
    /// to the project; `phppilot setup` in a terminal is the user's own act.
    pub project_only: bool,
}

#[derive(Debug, Clone)]
pub struct SetupOutcome {
    pub profile: ProjectProfile,
    pub intelephense: IntelephenseMode,
    pub user_settings_changed: bool,
    pub user_settings_backup: Option<PathBuf>,
    pub user_settings_diff: String,
    /// Extension ids the project needs in the user's `auto_install_extensions`.
    pub wanted_extensions: Vec<String>,
    /// True when the user settings were left alone (`write_user_settings: false`).
    pub user_settings_skipped: bool,
    pub project_settings_changed: bool,
    pub project_settings_diff: String,
    pub tasks_changed: bool,
    pub debug_changed: bool,
    pub warnings: Vec<String>,
    pub marker_path: PathBuf,
}

pub fn is_valid_intelephense_key(candidate: &str) -> bool {
    let trimmed = candidate.trim();
    let len = trimmed.len();
    (10..=64).contains(&len)
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && trimmed.bytes().any(|b| b.is_ascii_alphanumeric())
}

fn read_key_candidate_or_file(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let as_path = Path::new(trimmed);
    if as_path.is_file()
        && let Ok(content) = fs::read_to_string(as_path)
        && is_valid_intelephense_key(&content)
    {
        return Some(content.trim().to_string());
    }
    if is_valid_intelephense_key(trimmed) {
        return Some(trimmed.to_string());
    }
    None
}

pub fn resolve_user_settings_path(home_dir: &Path, xdg_config_home: Option<&Path>) -> PathBuf {
    if cfg!(target_os = "windows")
        && let Ok(appdata) = std::env::var("APPDATA")
    {
        return PathBuf::from(appdata).join("Zed").join("settings.json");
    }
    if cfg!(any(target_os = "linux", target_os = "freebsd"))
        && let Some(xdg) = xdg_config_home
    {
        return xdg.join("zed").join("settings.json");
    }
    home_dir.join(".config").join("zed").join("settings.json")
}

pub fn resolve_intelephense_mode(
    cli_key: Option<&str>,
    home_dir: &Path,
    env_key: Option<&str>,
    existing_user_settings: Option<&Value>,
    existing_project_settings: Option<&Value>,
    prompt_fn: Option<&dyn Fn() -> Option<String>>,
) -> IntelephenseMode {
    resolve_intelephense_mode_in(
        cli_key,
        Some(home_dir),
        env_key,
        existing_user_settings,
        existing_project_settings,
        prompt_fn,
    )
}

/// `home_dir` is `None` when the home directory must not be touched: the
/// licence files and the Sublime Text settings under it are then not read,
/// and a key is not saved there.
fn resolve_intelephense_mode_in(
    cli_key: Option<&str>,
    home_dir: Option<&Path>,
    env_key: Option<&str>,
    existing_user_settings: Option<&Value>,
    existing_project_settings: Option<&Value>,
    prompt_fn: Option<&dyn Fn() -> Option<String>>,
) -> IntelephenseMode {
    let save = |key: &str| {
        if let Some(home) = home_dir {
            save_intelephense_licence_file(home, key).ok();
        }
    };
    // 1. Explicit CLI key: if provided and valid -> Premium; if provided and invalid -> Free fallback
    if let Some(raw_cli) = cli_key {
        if let Some(valid) = read_key_candidate_or_file(raw_cli) {
            save(&valid);
            return IntelephenseMode::Premium {
                licence_key: valid,
                source: "cli".to_string(),
            };
        } else {
            return IntelephenseMode::Free {
                reason: "provided licence key is invalid or empty; falling back to Free version"
                    .to_string(),
            };
        }
    }

    // 2. Environment variable
    if let Some(raw_env) = env_key
        && !raw_env.trim().is_empty()
    {
        if let Some(valid) = read_key_candidate_or_file(raw_env) {
            return IntelephenseMode::Premium {
                licence_key: valid,
                source: "env".to_string(),
            };
        } else {
            return IntelephenseMode::Free {
                reason: "INTELEPHENSE_LICENCE_KEY is invalid; falling back to Free version"
                    .to_string(),
            };
        }
    }

    // 3. ~/intelephense/licence.txt or ~/.config/intelephense/licence.txt
    for rel in [
        "intelephense/licence.txt",
        "intelephense/license.txt",
        ".config/intelephense/licence.txt",
        ".config/intelephense/license.txt",
    ] {
        let Some(home_dir) = home_dir else {
            break;
        };
        let candidate = home_dir.join(rel);
        if let Ok(content) = fs::read_to_string(&candidate)
            && let Some(valid) = read_key_candidate_or_file(&content)
        {
            return IntelephenseMode::Premium {
                licence_key: valid,
                source: candidate.display().to_string(),
            };
        }
    }

    // 4. Existing Zed project or user settings
    for (label, settings_opt) in [
        ("zed_project_settings", existing_project_settings),
        ("zed_user_settings", existing_user_settings),
    ] {
        if let Some(settings) = settings_opt
            && let Some(raw_key) = settings
                .pointer("/lsp/intelephense/initialization_options/licenceKey")
                .or_else(|| settings.pointer("/lsp/intelephense/initialization_options/licenseKey"))
                .and_then(|v| v.as_str())
            && let Some(valid) = read_key_candidate_or_file(raw_key)
        {
            return IntelephenseMode::Premium {
                licence_key: valid,
                source: label.to_string(),
            };
        }
    }

    // 5. Sublime Text LSP-intelephense.sublime-settings migration
    for rel in [
        ".config/sublime-text/Packages/User/LSP-intelephense.sublime-settings",
        "Library/Application Support/Sublime Text/Packages/User/LSP-intelephense.sublime-settings",
    ] {
        let Some(home_dir) = home_dir else {
            break;
        };
        let candidate = home_dir.join(rel);
        if let Ok(text) = fs::read_to_string(&candidate)
            && let Ok(parsed) = parse_jsonc(&text)
            && let Some(raw_key) = parsed
                .pointer("/initializationOptions/licenceKey")
                .or_else(|| parsed.pointer("/settings/intelephense.licenceKey"))
                .and_then(|v| v.as_str())
            && let Some(valid) = read_key_candidate_or_file(raw_key)
        {
            return IntelephenseMode::Premium {
                licence_key: valid,
                source: "sublime_settings".to_string(),
            };
        }
    }

    // 6. Interactive prompt if available
    if let Some(prompt) = prompt_fn
        && let Some(entered) = prompt()
    {
        if entered.trim().is_empty() {
            return IntelephenseMode::Free {
                reason: "no licence key entered; using Free version".to_string(),
            };
        }
        if let Some(valid) = read_key_candidate_or_file(&entered) {
            save(&valid);
            return IntelephenseMode::Premium {
                licence_key: valid,
                source: "interactive_prompt".to_string(),
            };
        } else {
            return IntelephenseMode::Free {
                reason: "entered licence key is invalid; falling back to Free version".to_string(),
            };
        }
    }

    IntelephenseMode::Free {
        reason: "no Intelephense Premium licence key found; using Free version".to_string(),
    }
}

pub fn save_intelephense_licence_file(home_dir: &Path, key: &str) -> Result<PathBuf> {
    let dir = home_dir.join("intelephense");
    fs::create_dir_all(&dir)?;
    let path = dir.join("licence.txt");
    fs::write(&path, key.trim())?;
    Ok(path)
}

/// True when this process runs on the server side of a Zed remote project:
/// there is no Zed user settings file here, and the session came in over SSH
/// or Zed's remote server is installed. The user's `auto_install_extensions`
/// then lives on the machine running the Zed UI, out of reach.
pub fn looks_like_remote_host(home_dir: &Path, user_settings_path: &Path) -> bool {
    if user_settings_path.is_file() {
        return false;
    }
    std::env::var_os("SSH_CONNECTION").is_some()
        || std::env::var_os("SSH_CLIENT").is_some()
        || home_dir.join(".zed_server").is_dir()
}

/// The JSONC snippet a user pastes into their local Zed `settings.json`.
pub fn user_settings_snippet(wanted_extensions: &[String]) -> String {
    let body = wanted_extensions
        .iter()
        .map(|id| format!("    \"{id}\": true"))
        .collect::<Vec<_>>()
        .join(",\n");
    format!("\"auto_install_extensions\": {{\n{body}\n  }}")
}

/// `phppilot` when that name on `PATH` is this very binary, so the project
/// settings stay valid on another machine; the absolute path otherwise.
pub fn portable_binary_command(current_exe: &Path) -> String {
    let on_path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join("phppilot"))
            .find(|candidate| candidate.is_file())
    });
    let same = on_path
        .is_some_and(|found| fs::canonicalize(found).ok() == fs::canonicalize(current_exe).ok());
    if same {
        "phppilot".to_string()
    } else {
        current_exe.to_string_lossy().into_owned()
    }
}

pub fn marker_file_path(project_root: &Path) -> PathBuf {
    project_root.join(".zed").join("phppilot.json")
}

pub fn load_marker(project_root: &Path) -> Option<PhpPilotMarker> {
    let path = marker_file_path(project_root);
    let content = fs::read_to_string(path).ok()?;
    serde_json::from_str(&content).ok()
}

pub fn needs_setup_prompt(project_root: &Path) -> bool {
    match load_marker(project_root) {
        Some(_) => false,
        None => {
            detect_project_profile(project_root).framework.is_some()
                || project_root.join("composer.json").is_file()
        }
    }
}

pub fn record_declined_setup(project_root: &Path) -> Result<PathBuf> {
    let profile = detect_project_profile(project_root);
    let zed_dir = project_root.join(".zed");
    fs::create_dir_all(&zed_dir)?;
    let marker = PhpPilotMarker {
        phppilot: true,
        version: PHPPILOT_VERSION.to_string(),
        framework: profile.framework.map(|f| f.as_str().to_string()),
        declined: true,
        intelephense_mode: "none".to_string(),
        owned_keys: Vec::new(),
        owned_values: BTreeMap::new(),
        owned_tasks: BTreeMap::new(),
        owned_debug_scenarios: BTreeMap::new(),
    };
    let path = marker_file_path(project_root);
    fs::write(&path, serde_json::to_string_pretty(&marker)? + "\n")?;
    Ok(path)
}

fn desired_extensions(
    framework: Option<PhpFramework>,
    prefer_official_laravel: bool,
    existing_auto_install: Option<&Value>,
) -> Vec<&'static str> {
    let mut ids = vec!["php"];
    match framework {
        Some(PhpFramework::Laravel) => {
            ids.push("blade");
            // Never enable both `laravel` and `laravel-official`
            let official_already_true = existing_auto_install
                .and_then(|v| v.get("laravel-official"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let community_already_true = existing_auto_install
                .and_then(|v| v.get("laravel"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            if official_already_true && !community_already_true {
                ids.push("laravel-official");
            } else if community_already_true && !official_already_true {
                ids.push("laravel");
            } else if prefer_official_laravel {
                ids.push("laravel-official");
            } else {
                ids.push("laravel");
            }
        }
        Some(PhpFramework::Symfony) => {
            ids.push("twig");
        }
        Some(PhpFramework::Yii2) | Some(PhpFramework::Yii3) | None => {}
    }
    ids
}

pub fn run_setup(
    options: &SetupOptions,
    prompt_fn: Option<&dyn Fn() -> Option<String>>,
) -> Result<SetupOutcome> {
    let profile = detect_project_profile(&options.project_root);

    let old_user_text = if !options.project_only && options.user_settings_path.is_file() {
        fs::read_to_string(&options.user_settings_path)
            .with_context(|| format!("failed to read {}", options.user_settings_path.display()))?
    } else {
        String::new()
    };
    let existing_user_json = parse_jsonc(&old_user_text).unwrap_or_else(|_| json!({}));

    let project_settings_path = options.project_root.join(".zed").join("settings.json");
    let old_project_text = if project_settings_path.is_file() {
        fs::read_to_string(&project_settings_path)
            .with_context(|| format!("failed to read {}", project_settings_path.display()))?
    } else {
        String::new()
    };
    let existing_project_json = parse_jsonc(&old_project_text).unwrap_or_else(|_| json!({}));

    let env_key = std::env::var("INTELEPHENSE_LICENCE_KEY")
        .or_else(|_| std::env::var("INTELEPHENSE_LICENSE_KEY"))
        .ok();

    let intelephense = resolve_intelephense_mode_in(
        options.cli_intelephense_key.as_deref(),
        (!options.project_only).then_some(options.home_dir.as_path()),
        env_key.as_deref(),
        Some(&existing_user_json),
        Some(&existing_project_json),
        prompt_fn,
    );

    // 1. Update user settings (`auto_install_extensions`) preserving comments & respecting `false`
    let existing_auto_install = existing_user_json.get("auto_install_extensions");
    let ext_ids = desired_extensions(
        profile.framework,
        options.prefer_official_laravel,
        existing_auto_install,
    );

    let mut new_user_text = old_user_text.clone();
    for ext_id in &ext_ids {
        // Rule 6.3: Never set an id the user already set to `false`
        if existing_auto_install
            .and_then(|m| m.get(*ext_id))
            .and_then(|v| v.as_bool())
            == Some(false)
        {
            continue;
        }
        new_user_text = set_jsonc_value(
            &new_user_text,
            &["auto_install_extensions", ext_id],
            &json!(true),
            2,
        )?;
    }

    let wanted_extensions: Vec<String> = ext_ids.iter().map(|s| s.to_string()).collect();
    let user_settings_skipped = !options.write_user_settings || options.project_only;
    if user_settings_skipped {
        new_user_text = old_user_text.clone();
    }
    let user_settings_changed = new_user_text != old_user_text;
    let user_settings_diff = simple_line_diff(&old_user_text, &new_user_text);
    let mut user_settings_backup = None;

    if user_settings_changed {
        if let Some(parent) = options.user_settings_path.parent() {
            fs::create_dir_all(parent)?;
        }
        if options.user_settings_path.is_file() {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            // Two runs in the same second must not overwrite the first backup,
            // which is the only copy of the user's original file.
            let mut backup_path = options
                .user_settings_path
                .with_extension(format!("json.phppilot-{ts}.bak"));
            let mut n = 1;
            while backup_path.exists() {
                backup_path = options
                    .user_settings_path
                    .with_extension(format!("json.phppilot-{ts}-{n}.bak"));
                n += 1;
            }
            fs::copy(&options.user_settings_path, &backup_path)?;
            user_settings_backup = Some(backup_path);
        }
        fs::write(&options.user_settings_path, &new_user_text)?;
    }

    // 2. Compute desired project settings (`.zed/settings.json`)
    let existing_marker = load_marker(&options.project_root);
    let mut desired_entries: Vec<(Vec<&str>, String, Value)> = Vec::new();

    // PHP language servers (naming trap 3.2: `laravel` extension -> `laravel-lsp` server;
    // `laravel-official` extension -> `laravel` server; never enable both!)
    let mut php_servers: Vec<Value> = vec![json!("intelephense"), json!("phppilot")];
    if profile.framework == Some(PhpFramework::Laravel) {
        let use_official = ext_ids.contains(&"laravel-official");
        if use_official {
            php_servers.push(json!("laravel"));
            php_servers.push(json!("!laravel-lsp"));
        } else {
            php_servers.push(json!("laravel-lsp"));
            php_servers.push(json!("!laravel"));
        }
    }
    php_servers.extend([
        if options.with_phpactor {
            json!("phpactor")
        } else {
            json!("!phpactor")
        },
        json!("!phptools"),
        json!("!phpantom"),
        json!("..."),
    ]);
    desired_entries.push((
        vec!["languages", "PHP", "language_servers"],
        "languages.PHP.language_servers".to_string(),
        Value::Array(php_servers),
    ));

    if profile.framework == Some(PhpFramework::Symfony) {
        desired_entries.push((
            vec!["languages", "Twig", "language_servers"],
            "languages.Twig.language_servers".to_string(),
            json!(["phppilot", "..."]),
        ));
        desired_entries.push((
            vec!["languages", "YAML", "language_servers"],
            "languages.YAML.language_servers".to_string(),
            json!(["phppilot", "..."]),
        ));
    }

    // Intelephense settings (Premium vs Free fallback + Blade exclude)
    let intelephense_val = match &intelephense {
        IntelephenseMode::Premium { licence_key, .. } => json!({
            "initialization_options": {
                "licenceKey": licence_key
            },
            "settings": {
                "files": {
                    "exclude": [
                        "**/vendor/**/.git/**",
                        "**/*.blade.php"
                    ]
                }
            }
        }),
        IntelephenseMode::Free { .. } => json!({
            "settings": {
                "files": {
                    "exclude": [
                        "**/vendor/**/.git/**",
                        "**/*.blade.php"
                    ]
                }
            }
        }),
    };
    desired_entries.push((
        vec!["lsp", "intelephense"],
        "lsp.intelephense".to_string(),
        intelephense_val,
    ));

    // Phpactor initialization_options for detected quality tools
    let mut phpactor_init = serde_json::Map::new();
    if profile.quality_tools.phpstan {
        phpactor_init.insert("language_server_phpstan.enabled".to_string(), json!(true));
    }
    if profile.quality_tools.psalm {
        phpactor_init.insert("language_server_psalm.enabled".to_string(), json!(true));
    }
    if profile.quality_tools.php_cs_fixer {
        phpactor_init.insert(
            "language_server_php_cs_fixer.enabled".to_string(),
            json!(true),
        );
    }
    if profile.quality_tools.mago {
        phpactor_init.insert("language_server_mago.enabled".to_string(), json!(true));
    }
    if profile.quality_tools.phpcs {
        phpactor_init.insert("php_code_sniffer.enabled".to_string(), json!(true));
    }
    if options.with_phpactor && !phpactor_init.is_empty() {
        desired_entries.push((
            vec!["lsp", "phpactor", "initialization_options"],
            "lsp.phpactor.initialization_options".to_string(),
            Value::Object(phpactor_init),
        ));
    }

    // Format with the project's own formatter instead of Intelephense's.
    if crate::format::detect_formatter(&options.project_root).is_some() {
        desired_entries.push((
            vec!["languages", "PHP", "formatter"],
            "languages.PHP.formatter".to_string(),
            json!({"language_server": {"name": "phppilot"}}),
        ));
    }

    // Phpactor answers file renames itself, and reports PHPStan's findings
    // when the project has PHPStan; PHPPilot doing the same would apply every
    // edit and show every finding twice.
    if options.with_phpactor {
        desired_entries.push((
            vec!["lsp", "phppilot", "initialization_options"],
            "lsp.phppilot.initialization_options".to_string(),
            json!({
                "moveClasses": false,
                "phpstan": !profile.quality_tools.phpstan
            }),
        ));
    }

    // Context server (`phppilot mcp` with `"remote": true`)
    desired_entries.push((
        vec!["context_servers", "phppilot"],
        "context_servers.phppilot".to_string(),
        json!({
            "command": options.phppilot_binary,
            "args": ["mcp"],
            "remote": true
        }),
    ));

    let mut new_project_text = old_project_text.clone();
    let mut owned_keys = Vec::new();
    let mut owned_values = BTreeMap::new();

    for (path_parts, dot_key, desired_val) in desired_entries {
        let pointer = format!("/{}", path_parts.join("/"));
        let current_val = existing_project_json.pointer(&pointer);

        // Rule 6.4: Never overwrite an entry the user wrote or edited manually
        let can_write = match (current_val, &existing_marker) {
            (None, _) => true,
            (Some(curr), Some(marker)) => {
                marker.owned_values.get(&dot_key) == Some(curr) || curr == &desired_val
            }
            (Some(curr), None) => curr == &desired_val,
        };

        if can_write {
            new_project_text = set_jsonc_value(&new_project_text, &path_parts, &desired_val, 2)?;
            owned_keys.push(dot_key.clone());
            owned_values.insert(dot_key, desired_val);
        } else if let Some(prev_marker) = &existing_marker
            && let Some(prev_owned) = prev_marker.owned_values.get(&dot_key)
        {
            owned_keys.push(dot_key.clone());
            owned_values.insert(dot_key, prev_owned.clone());
        }
    }

    let project_settings_changed = new_project_text != old_project_text;
    let project_settings_diff = simple_line_diff(&old_project_text, &new_project_text);

    let zed_dir = options.project_root.join(".zed");
    fs::create_dir_all(&zed_dir)?;

    if project_settings_changed {
        fs::write(&project_settings_path, &new_project_text)?;
    }

    // 3. Generate and merge `.zed/tasks.json` (G6 Codeception + G7 container wrapper)
    let tasks_path = zed_dir.join("tasks.json");
    let old_tasks_text = fs::read_to_string(&tasks_path).unwrap_or_default();
    let existing_tasks_arr: Vec<Value> = parse_jsonc(&old_tasks_text)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let prev_owned_tasks = existing_marker
        .as_ref()
        .map(|m| m.owned_tasks.clone())
        .unwrap_or_default();
    let generated_tasks = build_project_tasks(&options.project_root);
    let (merged_tasks, owned_tasks) = merge_task_templates(
        &existing_tasks_arr,
        &generated_tasks.tasks,
        &prev_owned_tasks,
    );
    let new_tasks_text = serde_json::to_string_pretty(&merged_tasks)? + "\n";
    let tasks_changed = new_tasks_text != old_tasks_text;
    if tasks_changed {
        fs::write(&tasks_path, &new_tasks_text)?;
    }

    // 4. Generate and merge `.zed/debug.json` (G8 Xdebug with pathMappings)
    let debug_path = zed_dir.join("debug.json");
    let old_debug_text = fs::read_to_string(&debug_path).unwrap_or_default();
    let existing_debug_arr: Vec<Value> = parse_jsonc(&old_debug_text)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let prev_owned_debug = existing_marker
        .as_ref()
        .map(|m| m.owned_debug_scenarios.clone())
        .unwrap_or_default();
    let generated_debug = build_debug_configurations(&options.project_root, XDEBUG_DEFAULT_PORT);
    let (merged_debug, owned_debug_scenarios) = merge_debug_scenarios(
        &existing_debug_arr,
        &generated_debug.scenarios,
        &prev_owned_debug,
    );
    let new_debug_text = serde_json::to_string_pretty(&merged_debug)? + "\n";
    let debug_changed = new_debug_text != old_debug_text;
    if debug_changed {
        fs::write(&debug_path, &new_debug_text)?;
    }

    let mut warnings = generated_tasks.warnings;
    warnings.extend(generated_debug.warnings);

    let marker = PhpPilotMarker {
        phppilot: true,
        version: PHPPILOT_VERSION.to_string(),
        framework: profile.framework.map(|f| f.as_str().to_string()),
        declined: false,
        intelephense_mode: if intelephense.is_premium() {
            "premium".to_string()
        } else {
            "free".to_string()
        },
        owned_keys,
        owned_values,
        owned_tasks,
        owned_debug_scenarios,
    };
    let marker_path = marker_file_path(&options.project_root);
    let new_marker_json = serde_json::to_string_pretty(&marker)? + "\n";
    let existing_marker_text = fs::read_to_string(&marker_path).unwrap_or_default();
    if existing_marker_text != new_marker_json {
        fs::write(&marker_path, new_marker_json)?;
    }

    Ok(SetupOutcome {
        profile,
        intelephense,
        user_settings_changed,
        user_settings_backup,
        user_settings_diff,
        wanted_extensions,
        user_settings_skipped,
        project_settings_changed,
        project_settings_diff,
        tasks_changed,
        debug_changed,
        warnings,
        marker_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_intelephense_premium_and_free_fallback() {
        let home = tempdir().unwrap();

        // 1. Missing key -> Free version
        let mode = resolve_intelephense_mode(None, home.path(), None, None, None, None);
        assert!(matches!(mode, IntelephenseMode::Free { .. }));

        // 2. Invalid key via CLI -> Free version fallback
        let mode = resolve_intelephense_mode(Some("bad key!"), home.path(), None, None, None, None);
        assert!(matches!(mode, IntelephenseMode::Free { .. }));

        // 3. Invalid key via interactive prompt -> Free version fallback
        let invalid_prompt = || Some("too_short".to_string());
        let mode =
            resolve_intelephense_mode(None, home.path(), None, None, None, Some(&invalid_prompt));
        assert!(matches!(mode, IntelephenseMode::Free { .. }));

        // 4. Empty interactive prompt -> Free version fallback
        let empty_prompt = || Some("   ".to_string());
        let mode =
            resolve_intelephense_mode(None, home.path(), None, None, None, Some(&empty_prompt));
        assert!(matches!(mode, IntelephenseMode::Free { .. }));

        // 5. Valid key via interactive prompt -> Premium version + saved to ~/intelephense/licence.txt
        let valid_prompt = || Some("PREM1234567890KEY".to_string());
        let mode =
            resolve_intelephense_mode(None, home.path(), None, None, None, Some(&valid_prompt));
        assert_eq!(
            mode,
            IntelephenseMode::Premium {
                licence_key: "PREM1234567890KEY".to_string(),
                source: "interactive_prompt".to_string(),
            }
        );
        assert_eq!(
            fs::read_to_string(home.path().join("intelephense/licence.txt")).unwrap(),
            "PREM1234567890KEY"
        );

        // 6. Subsequent call without prompt auto-detects from ~/intelephense/licence.txt
        let mode2 = resolve_intelephense_mode(None, home.path(), None, None, None, None);
        assert!(mode2.is_premium());
    }

    #[test]
    fn test_setup_acceptance_criteria_6_5() {
        let home = tempdir().unwrap();
        let user_settings_path = home.path().join(".config/zed/settings.json");
        fs::create_dir_all(user_settings_path.parent().unwrap()).unwrap();

        // Pre-populate user settings with comments and an explicit `false` entry
        let initial_user_settings = r#"{
  // My personal Zed settings
  "theme": "One Dark",
  "auto_install_extensions": {
    // User explicitly disabled blade
    "blade": false
  }
}
"#;
        fs::write(&user_settings_path, initial_user_settings).unwrap();

        // Create a Laravel project with PHPStan
        let project = tempdir().unwrap();
        fs::write(project.path().join("artisan"), "#!/usr/bin/env php").unwrap();
        fs::write(
            project.path().join("phpstan.neon"),
            "parameters:\n  level: 8\n",
        )
        .unwrap();

        let opts = SetupOptions {
            project_root: project.path().to_path_buf(),
            user_settings_path: user_settings_path.clone(),
            home_dir: home.path().to_path_buf(),
            cli_intelephense_key: Some("invalid".to_string()), // Should fall back to Free
            phppilot_binary: "phppilot".to_string(),
            prefer_official_laravel: false,
            with_phpactor: true,
            write_user_settings: true,
            project_only: false,
        };

        assert!(needs_setup_prompt(project.path()));
        let outcome1 = run_setup(&opts, None).unwrap();
        assert!(!needs_setup_prompt(project.path()));

        // Verify Free fallback when key is invalid
        assert!(!outcome1.intelephense.is_premium());
        assert!(outcome1.user_settings_changed);
        assert!(outcome1.user_settings_backup.as_ref().unwrap().is_file());
        assert!(outcome1.project_settings_changed);

        // Verify comments survived and `blade: false` was NOT overwritten
        let updated_user_text = fs::read_to_string(&user_settings_path).unwrap();
        assert!(updated_user_text.contains("// My personal Zed settings"));
        assert!(updated_user_text.contains("// User explicitly disabled blade"));
        let user_json = parse_jsonc(&updated_user_text).unwrap();
        assert_eq!(user_json["auto_install_extensions"]["blade"], false);
        assert_eq!(user_json["auto_install_extensions"]["php"], true);
        assert_eq!(user_json["auto_install_extensions"]["laravel"], true);
        assert!(
            user_json["auto_install_extensions"]
                .get("laravel-official")
                .is_none()
        );

        // Verify project settings: two Laravel servers are NEVER enabled together,
        // and Free mode omits `licenceKey`
        let project_text = fs::read_to_string(project.path().join(".zed/settings.json")).unwrap();
        let project_json = parse_jsonc(&project_text).unwrap();
        let servers = project_json["languages"]["PHP"]["language_servers"]
            .as_array()
            .unwrap();
        assert!(servers.contains(&json!("laravel-lsp")));
        assert!(servers.contains(&json!("!laravel")));
        assert!(
            project_json
                .pointer("/lsp/intelephense/initialization_options/licenceKey")
                .is_none()
        );
        assert_eq!(
            project_json
                .pointer("/lsp/phpactor/initialization_options/language_server_phpstan.enabled"),
            Some(&json!(true))
        );
        // With Phpactor on, PHPPilot leaves file renames and PHPStan to it.
        assert_eq!(
            project_json.pointer("/lsp/phppilot/initialization_options"),
            Some(&json!({"moveClasses": false, "phpstan": false}))
        );

        // Acceptance criterion: A second run reports no changes
        let outcome2 = run_setup(&opts, None).unwrap();
        assert!(!outcome2.user_settings_changed);
        assert!(!outcome2.project_settings_changed);
        assert!(outcome2.user_settings_diff.is_empty());
        assert!(outcome2.project_settings_diff.is_empty());
    }
}
