use crate::exec::project_command;
use crate::extra::resolve_at;
use crate::format::{detect_formatter, format_php, is_formattable};
use crate::framework::detect::{PhpFramework, detect_php_framework};
use crate::framework::extra_index::psr4_roots;
use crate::framework::symfony::{
    SymfonyCallAtCursor, detect_symfony_call_at_cursor, find_all_symfony_references_in_document,
    list_symfony_templates, resolve_symfony_template_candidates,
};
use crate::framework::yii_common::{
    TranslationCursor, detect_member_access_at_cursor, detect_translation_call_at_cursor,
    expand_alias_string, find_all_yii_t_calls, should_skip_dir, string_literal_at_cursor,
};
use crate::framework::yii2::{
    detect_yii2_app_component_at_cursor, detect_yii2_render_call_at_cursor,
    detect_yii2_url_route_at_cursor, find_all_yii2_render_calls, list_yii2_controller_views,
    resolve_yii2_view_candidates,
};
use crate::framework::yii3::{
    TextRange, detect_identifier_at_cursor, detect_yii3_url_generator_call,
    detect_yii3_view_render_at_cursor, extract_with_view_path, find_all_yii3_url_generator_calls,
    list_yii3_views, resolve_yii3_view_candidates,
};
use crate::index::ProjectIndex;
use crate::moves::{class_moves, expand_renames, namespace_moves, plan_class_moves, position_at};
use crate::outline::{OutlineKind, document_outline};
use crate::quality::{
    AnalysisFinding, phpstan_available, run_phpstan_on_file, run_with_timeout, tool_timeout,
};
use crate::setup::{
    SetupOptions, looks_like_remote_host, needs_setup_prompt, portable_binary_command,
    record_declined_setup, resolve_user_settings_path, run_setup,
};
use crate::tasks::cest_target_at_line;
use crate::usages::{
    SymbolKind as UsageKind, definition_sites, is_valid_route_name, references_to, symbol_at,
};
use serde_json::json;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer, LspService, Server};

pub const RUN_CODECEPTION_COMMAND: &str = "phppilot.runCodeception";

/// The lines of a Codeception run worth showing in a notification: the
/// result line (`OK (1 test, 2 assertions)` / `Tests: 3, Failures: 1`) and
/// the first failure headings.
pub fn summarize_codecept_output(output: &str) -> String {
    let mut picked: Vec<&str> = Vec::new();
    for line in output.lines().map(str::trim) {
        let is_result = line.starts_with("OK (")
            || line.starts_with("Tests:")
            || line.starts_with("FAILURES!")
            || line.starts_with("ERRORS!");
        let is_failure_heading = line
            .split_once(") ")
            .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if (is_result || is_failure_heading) && picked.len() < 6 {
            picked.push(line);
        }
    }
    if picked.is_empty() {
        // No result line: Codeception stopped before running (missing
        // `codecept build`, bad config). Show its error, not the usage text.
        let error_lines: Vec<&str> = output
            .lines()
            .map(str::trim)
            .filter(|l| {
                !l.is_empty()
                    && !l.starts_with("run [")
                    && !l.starts_with("Codeception PHP Testing Framework")
                    && !l.starts_with("Powered by")
            })
            .take(4)
            .collect();
        if error_lines.is_empty() {
            "no output".to_string()
        } else {
            error_lines.join("\n")
        }
    } else {
        picked.join("\n")
    }
}

fn to_lsp_range(r: &TextRange) -> Range {
    Range {
        start: Position {
            line: r.start_line,
            character: r.start_character,
        },
        end: Position {
            line: r.end_line,
            character: r.end_character,
        },
    }
}

pub fn compute_document_diagnostics(
    index: &mut ProjectIndex,
    file_path: &Path,
    doc_text: &str,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let ext = file_path.extension().and_then(|e| e.to_str()).unwrap_or("");

    // `%env(NAME)%` that no dotenv file of the project defines. A hint, not a
    // warning: the variable can also come from the server's environment.
    if matches!(ext, "yaml" | "yml") && doc_text.contains("%env(") {
        for (line_idx, line_str) in doc_text.lines().enumerate() {
            if line_str.trim_start().starts_with('#') {
                continue;
            }
            let mut from = 0;
            while let Some(pos) = line_str[from..].find("%env(") {
                let open = from + pos + 5;
                let close = line_str[open..]
                    .find(')')
                    .map_or(line_str.len(), |c| open + c);
                // `%env(default:fallback:NAME)%` is allowed to be undefined.
                if line_str[open..close].contains("default:") {
                    from = close.max(open);
                    continue;
                }
                if let Some(found) =
                    resolve_at(index, file_path, doc_text, line_idx as u32, close as u32)
                    && found.is_unknown()
                {
                    diagnostics.push(Diagnostic {
                        range: to_lsp_range(&found.range),
                        severity: Some(DiagnosticSeverity::HINT),
                        code: Some(NumberOrString::String(
                            "phppilot.undefined_env".to_string(),
                        )),
                        source: Some("phppilot".to_string()),
                        message: format!(
                            "Environment variable '{}' is not defined in any .env file of the project",
                            found.value
                        ),
                        ..Default::default()
                    });
                }
                from = close.max(open);
            }
        }
    }

    // Symfony diagnostics (routes, templates, translations across PHP and Twig)
    if index.framework == Some(PhpFramework::Symfony) || ext == "twig" {
        let sym_routes = index.symfony_routes();
        let sym_trans = index.symfony_translations();
        for call in find_all_symfony_references_in_document(doc_text, file_path) {
            match call {
                SymfonyCallAtCursor::Route { name, range, .. } => {
                    if !sym_routes.is_empty() && !sym_routes.iter().any(|r| r.name == name) {
                        diagnostics.push(Diagnostic {
                            range: to_lsp_range(&range),
                            severity: Some(DiagnosticSeverity::WARNING),
                            code: Some(NumberOrString::String(
                                "phppilot.missing_route".to_string(),
                            )),
                            source: Some("phppilot".to_string()),
                            message: format!("Symfony route '{name}' is not defined"),
                            ..Default::default()
                        });
                    }
                }
                SymfonyCallAtCursor::Template { name, range, .. } => {
                    let candidates = resolve_symfony_template_candidates(&name, &index.root);
                    if !candidates.is_empty() && !candidates.iter().any(|p| p.is_file()) {
                        let preferred_target = &candidates[0];
                        let display_rel = preferred_target
                            .strip_prefix(&index.root)
                            .unwrap_or(preferred_target)
                            .display();
                        diagnostics.push(Diagnostic {
                            range: to_lsp_range(&range),
                            severity: Some(DiagnosticSeverity::WARNING),
                            code: Some(NumberOrString::String(
                                "phppilot.missing_template".to_string(),
                            )),
                            source: Some("phppilot".to_string()),
                            message: format!("Template file '{display_rel}' does not exist"),
                            data: Some(json!({
                                "kind": "create_template",
                                "target_path": preferred_target.to_string_lossy(),
                                "display_rel": display_rel.to_string(),
                            })),
                            ..Default::default()
                        });
                    }
                }
                SymfonyCallAtCursor::Translation { key, range, .. } => {
                    if !sym_trans.is_empty() && !sym_trans.iter().any(|t| t.key == key) {
                        diagnostics.push(Diagnostic {
                            range: to_lsp_range(&range),
                            severity: Some(DiagnosticSeverity::WARNING),
                            code: Some(NumberOrString::String(
                                "phppilot.missing_translation".to_string(),
                            )),
                            source: Some("phppilot".to_string()),
                            message: format!("Translation key '{key}' is not defined"),
                            ..Default::default()
                        });
                    }
                }
                SymfonyCallAtCursor::Parameter { .. } => {}
            }
        }
        return diagnostics;
    }

    if !matches!(
        index.framework,
        Some(PhpFramework::Yii2) | Some(PhpFramework::Yii3)
    ) {
        return diagnostics;
    }

    // 1. Missing Yii2 / Yii3 controller views (`$this->render('missing')`)
    for (view_name, range) in find_all_yii2_render_calls(doc_text) {
        let candidates = if index.framework == Some(PhpFramework::Yii3) {
            let aliases = index.yii_aliases();
            let with_vp = extract_with_view_path(doc_text);
            resolve_yii3_view_candidates(
                &view_name,
                false,
                with_vp.as_deref(),
                file_path,
                &index.root,
                &aliases,
            )
        } else {
            resolve_yii2_view_candidates(&view_name, file_path, &index.root)
        };

        if !candidates.is_empty() && !candidates.iter().any(|p| p.is_file()) {
            let preferred_target = &candidates[0];
            let display_rel = preferred_target
                .strip_prefix(&index.root)
                .unwrap_or(preferred_target)
                .display();
            diagnostics.push(Diagnostic {
                range: to_lsp_range(&range),
                severity: Some(DiagnosticSeverity::WARNING),
                code: Some(NumberOrString::String("phppilot.missing_view".to_string())),
                source: Some("phppilot".to_string()),
                message: format!("View file '{display_rel}' does not exist"),
                data: Some(json!({
                    "kind": "create_view",
                    "target_path": preferred_target.to_string_lossy(),
                    "display_rel": display_rel.to_string(),
                })),
                ..Default::default()
            });
        }
    }

    // 2. Missing Yii2 translations (`Yii::t('category', 'missing_key')`)
    let translations = index.yii_translations();
    if !translations.is_empty() {
        for (cat, msg, range) in find_all_yii_t_calls(doc_text) {
            let category_exists = translations.iter().any(|t| t.category == cat);
            let key_exists = translations
                .iter()
                .any(|t| t.category == cat && t.key == msg);
            if category_exists && !key_exists {
                diagnostics.push(Diagnostic {
                    range: to_lsp_range(&range),
                    severity: Some(DiagnosticSeverity::WARNING),
                    code: Some(NumberOrString::String(
                        "phppilot.missing_translation".to_string(),
                    )),
                    source: Some("phppilot".to_string()),
                    message: format!("Translation key '{msg}' not found in category '{cat}'"),
                    ..Default::default()
                });
            }
        }
    }

    // 3. Missing Yii3 routes (`$urlGenerator->generate('missing_route')`)
    if index.framework == Some(PhpFramework::Yii3) {
        let routes = index.yii3_routes();
        if !routes.is_empty() {
            for (route_name, range) in find_all_yii3_url_generator_calls(doc_text) {
                if !routes.iter().any(|r| r.name == route_name) {
                    diagnostics.push(Diagnostic {
                        range: to_lsp_range(&range),
                        severity: Some(DiagnosticSeverity::WARNING),
                        code: Some(NumberOrString::String("phppilot.missing_route".to_string())),
                        source: Some("phppilot".to_string()),
                        message: format!("Route '{route_name}' is not defined"),
                        ..Default::default()
                    });
                }
            }
        }
    }

    diagnostics
}

/// When PHPStan runs on a file for the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhpstanMode {
    Off,
    OnSave,
    OnOpenAndSave,
}

/// `lsp.phppilot.initialization_options` in the Zed settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LspOptions {
    /// `"phpstan": true` (on open and on save, the default), `"onSave"`, or `false`.
    pub phpstan: PhpstanMode,
    /// `"moveClasses": false` leaves the namespace and the references of a
    /// moved class file to another language server.
    pub move_classes: bool,
    /// `"format": false` leaves formatting to another language server even
    /// when the project has Pint or PHP-CS-Fixer.
    pub format: bool,
}

impl Default for LspOptions {
    fn default() -> Self {
        Self {
            phpstan: PhpstanMode::OnOpenAndSave,
            move_classes: true,
            format: true,
        }
    }
}

impl LspOptions {
    pub fn from_initialization_options(options: Option<&serde_json::Value>) -> Self {
        let mut out = Self::default();
        let Some(options) = options else {
            return out;
        };
        match options.get("phpstan") {
            Some(serde_json::Value::Bool(false)) => out.phpstan = PhpstanMode::Off,
            Some(serde_json::Value::String(s)) if s.eq_ignore_ascii_case("onSave") => {
                out.phpstan = PhpstanMode::OnSave
            }
            Some(serde_json::Value::String(s)) if s.eq_ignore_ascii_case("off") => {
                out.phpstan = PhpstanMode::Off
            }
            _ => {}
        }
        if options.get("moveClasses") == Some(&serde_json::Value::Bool(false)) {
            out.move_classes = false;
        }
        if options.get("format") == Some(&serde_json::Value::Bool(false)) {
            out.format = false;
        }
        out
    }
}

/// PHPStan findings as diagnostics. PHPStan reports a line and no column, so
/// the range is the line's text without its indentation.
pub fn phpstan_diagnostics(findings: &[AnalysisFinding], text: &str) -> Vec<Diagnostic> {
    let lines: Vec<&str> = text.lines().collect();
    let width = |s: &str| s.encode_utf16().count() as u32;
    findings
        .iter()
        .map(|finding| {
            let line = finding.line.unwrap_or(1).saturating_sub(1);
            let line_text = lines.get(line as usize).copied().unwrap_or("");
            let indent = line_text.len() - line_text.trim_start().len();
            Diagnostic {
                range: Range {
                    start: Position {
                        line,
                        character: width(&line_text[..indent]),
                    },
                    end: Position {
                        line,
                        character: width(line_text.trim_end()),
                    },
                },
                severity: Some(DiagnosticSeverity::ERROR),
                code: (!finding.identifier.is_empty())
                    .then(|| NumberOrString::String(finding.identifier.clone())),
                source: Some("phpstan".to_string()),
                message: finding.message.clone(),
                ..Default::default()
            }
        })
        .collect()
}

/// Whether PHPStan should look at this file: PHP source of the project, not
/// a Blade template and not under `vendor` or a cache directory.
pub fn phpstan_target(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let rel = rel.to_string_lossy().replace('\\', "/");
    if !rel.ends_with(".php") || rel.ends_with(".blade.php") || rel.split('/').any(should_skip_dir)
    {
        return None;
    }
    Some(rel)
}

/// The edits for a set of renamed files and directories: the class in a moved
/// PHP file with everything that names it, and the name of a moved Twig
/// template wherever it is rendered, extended or included.
pub fn rename_files_edits(
    index: &mut ProjectIndex,
    renames: &[(PathBuf, PathBuf)],
    move_classes: bool,
) -> HashMap<Url, Vec<TextEdit>> {
    let files = expand_renames(renames);
    let mut changes: HashMap<Url, Vec<TextEdit>> = HashMap::new();

    if move_classes {
        let root = index.root.clone();
        let roots = psr4_roots(&root);
        let read = |p: &Path| index.get_document_text(p);
        let moves = class_moves(&roots, &files, &read);
        let namespaces = namespace_moves(&roots, renames);
        for (path, edits) in plan_class_moves(&root, &roots, &moves, &namespaces, &read) {
            let (Some(text), Ok(uri)) = (read(&path), Url::from_file_path(&path)) else {
                continue;
            };
            let at = |offset: usize| {
                let (line, character) = position_at(&text, offset);
                Position { line, character }
            };
            changes
                .entry(uri)
                .or_default()
                .extend(edits.into_iter().map(|e| TextEdit {
                    range: Range {
                        start: at(e.start),
                        end: at(e.end),
                    },
                    new_text: e.new_text,
                }));
        }
    }

    if index.framework == Some(PhpFramework::Symfony) {
        let templates = index.root.join("templates");
        let name = |p: &Path| {
            p.strip_prefix(&templates)
                .ok()
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        };
        // Ranges come from a fresh scan: a stale range would corrupt a file.
        index.invalidate_project_caches();
        for (old, new) in &files {
            let (Some(old_name), Some(new_name)) = (name(old), name(new)) else {
                continue;
            };
            for usage in references_to(index, UsageKind::SymfonyTemplate, &old_name, false) {
                if let Ok(uri) = Url::from_file_path(&usage.file) {
                    changes.entry(uri).or_default().push(TextEdit {
                        range: to_lsp_range(&usage.range),
                        new_text: new_name.clone(),
                    });
                }
            }
        }
    }
    changes
}

#[derive(Default)]
struct PhpstanState {
    findings: HashMap<PathBuf, Vec<Diagnostic>>,
    /// Counts the runs asked for per file, so a run that was overtaken by a
    /// later save is dropped instead of publishing stale findings.
    generation: HashMap<PathBuf, u64>,
}

pub struct PhpPilotLsp {
    client: Client,
    state: Arc<RwLock<Option<ProjectIndex>>>,
    options: Arc<RwLock<LspOptions>>,
    phpstan: Arc<Mutex<PhpstanState>>,
    /// One PHPStan process at a time.
    phpstan_run: Arc<Mutex<()>>,
}

impl PhpPilotLsp {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            state: Arc::new(RwLock::new(None)),
            options: Arc::new(RwLock::new(LspOptions::default())),
            phpstan: Arc::new(Mutex::new(PhpstanState::default())),
            phpstan_run: Arc::new(Mutex::new(())),
        }
    }

    /// Runs PHPStan on one file in the background and publishes what it finds
    /// together with PHPPilot's own diagnostics for that file.
    async fn schedule_phpstan(&self, uri: Url, path: PathBuf, opened: bool) {
        match self.options.read().await.phpstan {
            PhpstanMode::Off => return,
            PhpstanMode::OnSave if opened => return,
            _ => {}
        }
        let Some(root) = self.state.read().await.as_ref().map(|i| i.root.clone()) else {
            return;
        };
        let Some(rel) = phpstan_target(&root, &path) else {
            return;
        };
        if !phpstan_available(&root) {
            return;
        }
        let generation = {
            let mut phpstan = self.phpstan.lock().await;
            let counter = phpstan.generation.entry(path.clone()).or_insert(0);
            *counter += 1;
            *counter
        };
        let client = self.client.clone();
        let state = self.state.clone();
        let phpstan = self.phpstan.clone();
        let run = self.phpstan_run.clone();
        tokio::spawn(async move {
            let _running = run.lock().await;
            if phpstan.lock().await.generation.get(&path) != Some(&generation) {
                return;
            }
            let (run_root, run_rel) = (root.clone(), rel.clone());
            let result =
                tokio::task::spawn_blocking(move || run_phpstan_on_file(&run_root, &run_rel)).await;
            let findings = match result {
                Ok(Ok(findings)) => findings,
                Ok(Err(reason)) => {
                    client
                        .log_message(
                            MessageType::WARNING,
                            format!("PHPPilot: phpstan did not analyse {rel}: {reason}"),
                        )
                        .await;
                    Vec::new()
                }
                Err(_) => return,
            };
            let (text, mut diagnostics) = {
                let mut guard = state.write().await;
                let Some(index) = guard.as_mut() else {
                    return;
                };
                let text = index.get_document_text(&path).unwrap_or_default();
                let own = compute_document_diagnostics(index, &path, &text);
                (text, own)
            };
            let found = phpstan_diagnostics(&findings, &text);
            {
                let mut phpstan = phpstan.lock().await;
                if phpstan.generation.get(&path) != Some(&generation) {
                    return;
                }
                phpstan.findings.insert(path.clone(), found.clone());
            }
            diagnostics.extend(found);
            client.publish_diagnostics(uri, diagnostics, None).await;
        });
    }

    fn resolve_home_and_user_settings() -> (PathBuf, PathBuf) {
        let home_dir = std::env::var_os("PHPPILOT_HOME_DIR")
            .or_else(|| std::env::var_os("HOME"))
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));

        let user_settings_path =
            if let Some(custom) = std::env::var_os("PHPPILOT_USER_SETTINGS_PATH") {
                PathBuf::from(custom)
            } else {
                let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
                resolve_user_settings_path(&home_dir, xdg.as_deref())
            };

        (home_dir, user_settings_path)
    }

    async fn publish_diagnostics_for_uri(&self, uri: Url, path: &Path, text: &str) {
        let mut diags = {
            let mut guard = self.state.write().await;
            match guard.as_mut() {
                Some(index) => compute_document_diagnostics(index, path, text),
                None => Vec::new(),
            }
        };
        // A publish replaces everything this server said about the file, so
        // the last PHPStan findings go out again with every one.
        if let Some(found) = self.phpstan.lock().await.findings.get(path) {
            diags.extend(found.iter().cloned());
        }
        self.client.publish_diagnostics(uri, diags, None).await;
    }
}

#[tower_lsp::async_trait]
impl LanguageServer for PhpPilotLsp {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        let root_path = params
            .root_uri
            .as_ref()
            .and_then(|u| u.to_file_path().ok())
            .or_else(|| {
                params
                    .workspace_folders
                    .as_ref()
                    .and_then(|folders| folders.first())
                    .and_then(|f| f.uri.to_file_path().ok())
            });

        let options =
            LspOptions::from_initialization_options(params.initialization_options.as_ref());
        // Formatting is offered only where the project has a formatter. Zed
        // would otherwise ask this server and get nothing where another
        // server could have formatted the file.
        let formats = options.format && root_path.as_deref().and_then(detect_formatter).is_some();
        if let Some(root) = root_path {
            let mut guard = self.state.write().await;
            *guard = Some(ProjectIndex::new(root));
        }
        *self.options.write().await = options;

        // Zed asks before it renames or moves a file or directory, and applies
        // the edits it gets back.
        let rename_filter = |glob: &str, kind| FileOperationFilter {
            scheme: Some("file".to_string()),
            pattern: FileOperationPattern {
                glob: glob.to_string(),
                matches: Some(kind),
                options: None,
            },
        };

        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Options(
                    TextDocumentSyncOptions {
                        open_close: Some(true),
                        change: Some(TextDocumentSyncKind::FULL),
                        save: Some(TextDocumentSyncSaveOptions::Supported(true)),
                        ..Default::default()
                    },
                )),
                completion_provider: Some(CompletionOptions {
                    resolve_provider: Some(false),
                    trigger_characters: Some(vec![
                        "'".to_string(),
                        "\"".to_string(),
                        "/".to_string(),
                        ".".to_string(),
                        "@".to_string(),
                        ">".to_string(),
                        "%".to_string(),
                        "|".to_string(),
                    ]),
                    ..Default::default()
                }),
                definition_provider: Some(OneOf::Left(true)),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                workspace_symbol_provider: Some(OneOf::Left(true)),
                references_provider: Some(OneOf::Left(true)),
                rename_provider: Some(OneOf::Right(RenameOptions {
                    prepare_provider: Some(true),
                    work_done_progress_options: Default::default(),
                })),
                code_lens_provider: Some(CodeLensOptions {
                    resolve_provider: Some(false),
                }),
                document_symbol_provider: Some(OneOf::Left(true)),
                document_formatting_provider: formats.then_some(OneOf::Left(true)),
                execute_command_provider: Some(ExecuteCommandOptions {
                    commands: vec![RUN_CODECEPTION_COMMAND.to_string()],
                    ..Default::default()
                }),
                workspace: Some(WorkspaceServerCapabilities {
                    workspace_folders: None,
                    file_operations: Some(WorkspaceFileOperationsServerCapabilities {
                        will_rename: Some(FileOperationRegistrationOptions {
                            filters: vec![
                                rename_filter("**/*.php", FileOperationPatternKind::File),
                                rename_filter("**/*.twig", FileOperationPatternKind::File),
                                rename_filter("**", FileOperationPatternKind::Folder),
                            ],
                        }),
                        ..Default::default()
                    }),
                }),
                ..Default::default()
            },
            server_info: Some(ServerInfo {
                name: "phppilot".to_string(),
                version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
        })
    }

    async fn initialized(&self, _params: InitializedParams) {
        // Files change on disk without passing through an open buffer (git
        // checkout, generators, another editor); ask the client to tell us.
        let watchers = ["php", "yaml", "yml", "twig", "xlf", "xliff", "xml"]
            .iter()
            .map(|ext| FileSystemWatcher {
                glob_pattern: GlobPattern::String(format!("**/*.{ext}")),
                kind: None,
            })
            .collect();
        let _ = self
            .client
            .register_capability(vec![Registration {
                id: "phppilot-watched-files".to_string(),
                method: "workspace/didChangeWatchedFiles".to_string(),
                register_options: serde_json::to_value(DidChangeWatchedFilesRegistrationOptions {
                    watchers,
                })
                .ok(),
            }])
            .await;

        let root_opt = {
            let guard = self.state.read().await;
            guard.as_ref().map(|idx| idx.root.clone())
        };

        let Some(root) = root_opt else {
            return;
        };

        if !needs_setup_prompt(&root) {
            return;
        }

        let fw_name = detect_php_framework(&root)
            .map(|f| f.display_name())
            .unwrap_or("PHP");

        let req_params = ShowMessageRequestParams {
            typ: MessageType::INFO,
            message: format!(
                "PHPPilot: this is a {fw_name} project. Set up Zed for it? This writes \
                 .zed/settings.json, .zed/tasks.json and .zed/debug.json in the project and, \
                 on a local project, adds the PHP extensions to auto_install_extensions in \
                 your Zed settings (a backup is kept)."
            ),
            actions: Some(vec![
                MessageActionItem {
                    title: "Set up".to_string(),
                    properties: Default::default(),
                },
                MessageActionItem {
                    title: "Not now".to_string(),
                    properties: Default::default(),
                },
                MessageActionItem {
                    title: "Never for this project".to_string(),
                    properties: Default::default(),
                },
            ]),
        };

        if let Ok(Some(chosen)) = self
            .client
            .send_request::<request::ShowMessageRequest>(req_params)
            .await
        {
            match chosen.title.as_str() {
                "Set up" => {
                    let (home_dir, user_settings_path) = Self::resolve_home_and_user_settings();
                    let bin_path = std::env::current_exe()
                        .map(|p| portable_binary_command(&p))
                        .unwrap_or_else(|_| "phppilot".to_string());
                    let write_user_settings =
                        !looks_like_remote_host(&home_dir, &user_settings_path);
                    let opts = SetupOptions {
                        project_root: root,
                        user_settings_path,
                        home_dir,
                        cli_intelephense_key: None,
                        phppilot_binary: bin_path,
                        prefer_official_laravel: false,
                        with_phpactor: false,
                        write_user_settings,
                    };
                    match run_setup(&opts, None) {
                        Ok(outcome) => {
                            let mode_label = if outcome.intelephense.is_premium() {
                                "Intelephense Premium"
                            } else {
                                "Intelephense Free"
                            };
                            let extensions_note = if outcome.user_settings_skipped {
                                format!(
                                    " This is a remote project, so add these to \
                                     auto_install_extensions in your local Zed settings: {}.",
                                    outcome.wanted_extensions.join(", ")
                                )
                            } else {
                                String::new()
                            };
                            self.client
                                .show_message(
                                    MessageType::INFO,
                                    format!(
                                        "PHPPilot: Zed configured for {fw_name} ({mode_label}).{extensions_note}"
                                    ),
                                )
                                .await;
                        }
                        Err(err) => {
                            self.client
                                .show_message(
                                    MessageType::ERROR,
                                    format!("PHPPilot setup failed: {err}"),
                                )
                                .await;
                        }
                    }
                }
                "Never for this project" => {
                    let _ = record_declined_setup(&root);
                }
                _ => {}
            }
        }
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri;
        let text = params.text_document.text;
        if let Ok(path) = uri.to_file_path() {
            {
                let mut guard = self.state.write().await;
                if let Some(index) = guard.as_mut() {
                    index.update_open_buffer(path.clone(), text.clone());
                }
            }
            self.publish_diagnostics_for_uri(uri.clone(), &path, &text)
                .await;
            self.schedule_phpstan(uri, path, true).await;
        }
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        if let Ok(path) = uri.to_file_path()
            && let Some(change) = params.content_changes.into_iter().last()
        {
            let text = change.text;
            {
                let mut guard = self.state.write().await;
                if let Some(index) = guard.as_mut() {
                    index.update_open_buffer(path.clone(), text.clone());
                }
            }
            self.publish_diagnostics_for_uri(uri, &path, &text).await;
        }
    }

    async fn did_save(&self, params: DidSaveTextDocumentParams) {
        let uri = params.text_document.uri;
        let path = uri.to_file_path().ok();
        {
            let mut guard = self.state.write().await;
            if let Some(index) = guard.as_mut() {
                if let Some(path) = &path {
                    index.forget_file(path);
                }
                index.invalidate_project_caches();
            }
        }
        if let Some(path) = path {
            self.schedule_phpstan(uri, path, false).await;
        }
    }

    async fn formatting(&self, params: DocumentFormattingParams) -> Result<Option<Vec<TextEdit>>> {
        if !self.options.read().await.format {
            return Ok(None);
        }
        let Ok(path) = params.text_document.uri.to_file_path() else {
            return Ok(None);
        };
        let (root, text) = {
            let guard = self.state.read().await;
            let Some(index) = guard.as_ref() else {
                return Ok(None);
            };
            let Some(text) = index.get_document_text(&path) else {
                return Ok(None);
            };
            (index.root.clone(), text)
        };
        let Some(rel) = path
            .strip_prefix(&root)
            .ok()
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .filter(|r| is_formattable(r))
        else {
            return Ok(None);
        };
        let Some(formatter) = detect_formatter(&root) else {
            return Ok(None);
        };
        let source = text.clone();
        let result =
            tokio::task::spawn_blocking(move || format_php(&root, formatter, &rel, &source)).await;
        match result {
            Ok(Ok(Some(formatted))) => {
                let (line, character) = position_at(&text, text.len());
                Ok(Some(vec![TextEdit {
                    range: Range {
                        start: Position {
                            line: 0,
                            character: 0,
                        },
                        end: Position { line, character },
                    },
                    new_text: formatted,
                }]))
            }
            Ok(Ok(None)) => Ok(None),
            Ok(Err(reason)) => {
                self.client
                    .log_message(
                        MessageType::WARNING,
                        format!(
                            "PHPPilot: {} did not format the file: {reason}",
                            formatter.name()
                        ),
                    )
                    .await;
                Ok(None)
            }
            Err(_) => Ok(None),
        }
    }

    async fn will_rename_files(&self, params: RenameFilesParams) -> Result<Option<WorkspaceEdit>> {
        let renames: Vec<(PathBuf, PathBuf)> = params
            .files
            .iter()
            .filter_map(|f| {
                Some((
                    Url::parse(&f.old_uri).ok()?.to_file_path().ok()?,
                    Url::parse(&f.new_uri).ok()?.to_file_path().ok()?,
                ))
            })
            .collect();
        let move_classes = self.options.read().await.move_classes;
        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };
        let changes = rename_files_edits(index, &renames, move_classes);
        if changes.is_empty() {
            return Ok(None);
        }
        Ok(Some(WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        }))
    }

    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        let mut guard = self.state.write().await;
        if let Some(index) = guard.as_mut() {
            for change in &params.changes {
                if let Ok(path) = change.uri.to_file_path() {
                    index.forget_file(&path);
                }
            }
            index.invalidate_project_caches();
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        if let Ok(path) = params.text_document.uri.to_file_path() {
            let mut guard = self.state.write().await;
            if let Some(index) = guard.as_mut() {
                index.close_open_buffer(&path);
            }
        }
    }

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let pos = params.text_document_position.position;
        let Ok(file_path) = params
            .text_document_position
            .text_document
            .uri
            .to_file_path()
        else {
            return Ok(None);
        };

        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };
        let Some(doc_text) = index.get_document_text(&file_path) else {
            return Ok(None);
        };

        // Names defined elsewhere in the project: env variables, services,
        // Doctrine fields, ActiveRecord columns and relations, RBAC items.
        if let Some(found) = resolve_at(index, &file_path, &doc_text, pos.line, pos.character)
            && !found.candidates.is_empty()
        {
            let edit_range = to_lsp_range(&found.range);
            let prefix = found.prefix.to_ascii_lowercase();
            let items: Vec<CompletionItem> = found
                .candidates
                .iter()
                .filter(|c| c.label.to_ascii_lowercase().starts_with(&prefix))
                .map(|c| CompletionItem {
                    label: c.label.clone(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: Some(if c.detail.is_empty() {
                        found.what.to_string()
                    } else {
                        format!("{} · {}", found.what, c.detail)
                    }),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: edit_range,
                        new_text: c.label.clone(),
                    })),
                    ..Default::default()
                })
                .collect();
            if !items.is_empty() {
                return Ok(Some(CompletionResponse::Array(items)));
            }
        }

        let ext = file_path.extension().and_then(|e| e.to_str()).unwrap_or("");

        // 0. Symfony calls across PHP, Twig, and YAML (`#[Route]`, Twig templates, translations, `%param%`)
        if (index.framework == Some(PhpFramework::Symfony)
            || matches!(ext, "twig" | "yaml" | "yml"))
            && let Some(sym_call) =
                detect_symfony_call_at_cursor(&doc_text, &file_path, pos.line, pos.character)
        {
            let mut items = Vec::new();
            match sym_call {
                SymfonyCallAtCursor::Route { prefix, range, .. } => {
                    let edit_range = to_lsp_range(&range);
                    for route in index.symfony_routes() {
                        if route.name.starts_with(&prefix) {
                            let methods = route.methods.join("|");
                            items.push(CompletionItem {
                                label: route.name.clone(),
                                kind: Some(CompletionItemKind::VALUE),
                                detail: Some(format!(
                                    "[{methods}] {} ({})",
                                    route.path, route.controller_action
                                )),
                                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                    range: edit_range,
                                    new_text: route.name,
                                })),
                                ..Default::default()
                            });
                        }
                    }
                }
                SymfonyCallAtCursor::Template { prefix, range, .. } => {
                    let edit_range = to_lsp_range(&range);
                    for (tname, tpath) in list_symfony_templates(&index.root) {
                        if tname.starts_with(&prefix) {
                            items.push(CompletionItem {
                                label: tname.clone(),
                                kind: Some(CompletionItemKind::FILE),
                                detail: Some(tpath.display().to_string()),
                                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                    range: edit_range,
                                    new_text: tname,
                                })),
                                ..Default::default()
                            });
                        }
                    }
                }
                SymfonyCallAtCursor::Translation { prefix, range, .. } => {
                    let edit_range = to_lsp_range(&range);
                    let mut seen = BTreeSet::new();
                    for entry in index.symfony_translations() {
                        if entry.key.starts_with(&prefix) && seen.insert(entry.key.clone()) {
                            items.push(CompletionItem {
                                label: entry.key.clone(),
                                kind: Some(CompletionItemKind::TEXT),
                                detail: Some(format!(
                                    "[{}.{}] {}",
                                    entry.domain, entry.locale, entry.value
                                )),
                                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                    range: edit_range,
                                    new_text: entry.key,
                                })),
                                ..Default::default()
                            });
                        }
                    }
                }
                SymfonyCallAtCursor::Parameter { prefix, range, .. } => {
                    let edit_range = to_lsp_range(&range);
                    for (pname, param) in index.symfony_parameters() {
                        if pname.starts_with(&prefix) {
                            items.push(CompletionItem {
                                label: pname.clone(),
                                kind: Some(CompletionItemKind::CONSTANT),
                                detail: Some(param.value),
                                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                    range: edit_range,
                                    new_text: pname,
                                })),
                                ..Default::default()
                            });
                        }
                    }
                }
            }
            return Ok(Some(CompletionResponse::Array(items)));
        }

        // 1. Yii alias completion (`'@app/...'`)
        if let Some(str_lit) = string_literal_at_cursor(&doc_text, pos.line, pos.character)
            && str_lit.value.starts_with('@')
        {
            let aliases = index.yii_aliases();
            let edit_range = to_lsp_range(&str_lit.content_range);
            let mut items = Vec::new();

            if let Some((alias_prefix, rel_prefix)) = str_lit.prefix.split_once('/') {
                if let Some(entry) = aliases.get(alias_prefix) {
                    let parent_rel = match rel_prefix.rfind('/') {
                        Some(idx) => &rel_prefix[..idx],
                        None => "",
                    };
                    let search_dir = if parent_rel.is_empty() {
                        entry.resolved_path.clone()
                    } else {
                        entry.resolved_path.join(parent_rel)
                    };
                    if let Ok(read_dir) = fs::read_dir(&search_dir) {
                        for dir_entry in read_dir.flatten() {
                            if let Some(name) = dir_entry.file_name().to_str() {
                                if name.starts_with('.') {
                                    continue;
                                }
                                let candidate = if parent_rel.is_empty() {
                                    format!("{alias_prefix}/{name}")
                                } else {
                                    format!("{alias_prefix}/{parent_rel}/{name}")
                                };
                                if candidate.starts_with(&str_lit.prefix) {
                                    items.push(CompletionItem {
                                        label: candidate.clone(),
                                        kind: Some(CompletionItemKind::FILE),
                                        detail: Some(dir_entry.path().display().to_string()),
                                        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                            range: edit_range,
                                            new_text: candidate,
                                        })),
                                        ..Default::default()
                                    });
                                }
                            }
                        }
                    }
                }
            } else {
                for (alias, entry) in aliases {
                    if alias.starts_with(&str_lit.prefix) {
                        items.push(CompletionItem {
                            label: alias.clone(),
                            kind: Some(CompletionItemKind::FOLDER),
                            detail: Some(entry.resolved_path.display().to_string()),
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                range: edit_range,
                                new_text: alias,
                            })),
                            ..Default::default()
                        });
                    }
                }
            }
            return Ok(Some(CompletionResponse::Array(items)));
        }

        // 2. Yii3 `$urlGenerator->generate('...')` route completion
        if let Some(cursor_call) =
            detect_yii3_url_generator_call(&doc_text, pos.line, pos.character)
        {
            let routes = index.yii3_routes();
            let edit_range = to_lsp_range(&cursor_call.arg_content_range);
            let mut items = Vec::new();
            for route in routes {
                if !cursor_call.prefix.is_empty() && !route.name.starts_with(&cursor_call.prefix) {
                    continue;
                }
                let methods_label = route.methods.join("|");
                let detail = format!("[{methods_label}] {}", route.pattern);
                let doc_str = match &route.action {
                    Some(action) => format!(
                        "Handler: `{action}`\nDefined in: `{}`",
                        route.file_path.display()
                    ),
                    None => format!("Defined in: `{}`", route.file_path.display()),
                };

                items.push(CompletionItem {
                    label: route.name.clone(),
                    kind: Some(CompletionItemKind::VALUE),
                    detail: Some(detail),
                    documentation: Some(Documentation::MarkupContent(MarkupContent {
                        kind: MarkupKind::Markdown,
                        value: doc_str,
                    })),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: edit_range,
                        new_text: route.name,
                    })),
                    ..Default::default()
                });
            }
            return Ok(Some(CompletionResponse::Array(items)));
        }

        // 3. Translations (`Yii::t` & `$translator->translate`)
        if let Some(trans_cursor) =
            detect_translation_call_at_cursor(&doc_text, pos.line, pos.character)
        {
            let entries = index.yii_translations();
            let mut items = Vec::new();
            match trans_cursor {
                TranslationCursor::Yii2Category { prefix, range, .. } => {
                    let edit_range = to_lsp_range(&range);
                    let categories: BTreeSet<String> =
                        entries.into_iter().map(|e| e.category).collect();
                    for cat in categories {
                        if cat.starts_with(&prefix) {
                            items.push(CompletionItem {
                                label: cat.clone(),
                                kind: Some(CompletionItemKind::MODULE),
                                detail: Some("Translation category".to_string()),
                                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                    range: edit_range,
                                    new_text: cat,
                                })),
                                ..Default::default()
                            });
                        }
                    }
                }
                TranslationCursor::Yii2Message {
                    category,
                    prefix,
                    range,
                    ..
                } => {
                    let edit_range = to_lsp_range(&range);
                    let mut seen = BTreeSet::new();
                    for entry in entries {
                        if entry.category == category
                            && entry.key.starts_with(&prefix)
                            && seen.insert(entry.key.clone())
                        {
                            items.push(CompletionItem {
                                label: entry.key.clone(),
                                kind: Some(CompletionItemKind::TEXT),
                                detail: Some(format!("[{}] {}", entry.language, entry.value)),
                                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                    range: edit_range,
                                    new_text: entry.key,
                                })),
                                ..Default::default()
                            });
                        }
                    }
                }
                TranslationCursor::Yii3Translate {
                    category,
                    prefix,
                    range,
                    ..
                } => {
                    let edit_range = to_lsp_range(&range);
                    let mut seen = BTreeSet::new();
                    for entry in entries {
                        let cat_ok = category.as_ref().is_none_or(|c| &entry.category == c);
                        if cat_ok
                            && entry.key.starts_with(&prefix)
                            && seen.insert(entry.key.clone())
                        {
                            items.push(CompletionItem {
                                label: entry.key.clone(),
                                kind: Some(CompletionItemKind::TEXT),
                                detail: Some(format!(
                                    "[{}:{}] {}",
                                    entry.category, entry.language, entry.value
                                )),
                                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                    range: edit_range,
                                    new_text: entry.key,
                                })),
                                ..Default::default()
                            });
                        }
                    }
                }
            }
            return Ok(Some(CompletionResponse::Array(items)));
        }

        // 4. Yii2 `Url::to(['site/index'])` / `Url::toRoute` / `redirect`
        if let Some(url_lit) = detect_yii2_url_route_at_cursor(&doc_text, pos.line, pos.character) {
            let actions = index.yii2_controller_actions();
            let edit_range = to_lsp_range(&url_lit.content_range);
            let clean_prefix = url_lit.prefix.trim_start_matches('/');
            let mut items = Vec::new();
            for act in actions {
                if act.route.starts_with(clean_prefix) {
                    items.push(CompletionItem {
                        label: act.route.clone(),
                        kind: Some(CompletionItemKind::FUNCTION),
                        detail: Some(format!("{}::{}", act.controller_class, act.action_method)),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                            range: edit_range,
                            new_text: act.route,
                        })),
                        ..Default::default()
                    });
                }
            }
            return Ok(Some(CompletionResponse::Array(items)));
        }

        // 5. Yii2 / Yii3 View completion (`$this->render('...')` or `$this->viewRenderer->render('...')`)
        if index.framework == Some(PhpFramework::Yii3)
            && let Some(vcursor) =
                detect_yii3_view_render_at_cursor(&doc_text, pos.line, pos.character)
        {
            let aliases = index.yii_aliases();
            let with_vp = extract_with_view_path(&doc_text);
            let views = list_yii3_views(&file_path, &index.root, with_vp.as_deref(), &aliases);
            let edit_range = to_lsp_range(&vcursor.content_range);
            let mut items = Vec::new();
            for (vname, vpath) in views {
                if vname.starts_with(&vcursor.prefix) {
                    items.push(CompletionItem {
                        label: vname.clone(),
                        kind: Some(CompletionItemKind::FILE),
                        detail: Some(vpath.display().to_string()),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                            range: edit_range,
                            new_text: vname,
                        })),
                        ..Default::default()
                    });
                }
            }
            return Ok(Some(CompletionResponse::Array(items)));
        }

        if let Some(render_lit) =
            detect_yii2_render_call_at_cursor(&doc_text, pos.line, pos.character)
        {
            let views = list_yii2_controller_views(&file_path, &index.root);
            let edit_range = to_lsp_range(&render_lit.content_range);
            let mut items = Vec::new();
            for (vname, vpath) in views {
                if vname.starts_with(&render_lit.prefix) {
                    items.push(CompletionItem {
                        label: vname.clone(),
                        kind: Some(CompletionItemKind::FILE),
                        detail: Some(vpath.display().to_string()),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                            range: edit_range,
                            new_text: vname,
                        })),
                        ..Default::default()
                    });
                }
            }
            return Ok(Some(CompletionResponse::Array(items)));
        }

        // 6. Yii2 `Yii::$app->componentId` completion
        if let Some(comp_prefix) =
            detect_yii2_app_component_at_cursor(&doc_text, pos.line, pos.character)
        {
            let components = index.yii2_components();
            let mut items = Vec::new();
            for (id, entry) in components {
                if id.starts_with(&comp_prefix) {
                    items.push(CompletionItem {
                        label: id,
                        kind: Some(CompletionItemKind::PROPERTY),
                        detail: Some(entry.class_name),
                        ..Default::default()
                    });
                }
            }
            return Ok(Some(CompletionResponse::Array(items)));
        }

        // 7. Yii2 & Yii3 ActiveRecord `$model->column` / `$model->relation` completion
        let models = index.active_record_models();
        if !models.is_empty()
            && let Some(access) =
                detect_member_access_at_cursor(&doc_text, pos.line, pos.character, &models)
            && let Some(class_name) = access.inferred_class
            && let Some(model) = models.get(&class_name)
        {
            let mut items = Vec::new();
            for col in &model.columns {
                if col.name.starts_with(&access.prefix) {
                    let null_tag = if col.nullable { ", nullable" } else { "" };
                    items.push(CompletionItem {
                        label: col.name.clone(),
                        kind: Some(CompletionItemKind::FIELD),
                        detail: Some(format!("{} ({}{null_tag})", col.col_type, model.table_name)),
                        ..Default::default()
                    });
                }
            }
            for rel in &model.relations {
                if rel.name.starts_with(&access.prefix) {
                    items.push(CompletionItem {
                        label: rel.name.clone(),
                        kind: Some(CompletionItemKind::REFERENCE),
                        detail: Some(format!("{}: {}", rel.kind, rel.target_class)),
                        ..Default::default()
                    });
                }
            }
            return Ok(Some(CompletionResponse::Array(items)));
        }

        Ok(None)
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let pos = params.text_document_position_params.position;
        let Ok(file_path) = params
            .text_document_position_params
            .text_document
            .uri
            .to_file_path()
        else {
            return Ok(None);
        };

        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };
        let Some(doc_text) = index.get_document_text(&file_path) else {
            return Ok(None);
        };

        if let Some(found) = resolve_at(index, &file_path, &doc_text, pos.line, pos.character)
            && !found.targets.is_empty()
        {
            let locations: Vec<Location> = found
                .targets
                .iter()
                .filter_map(|t| {
                    let position = Position {
                        line: t.line,
                        character: t.character,
                    };
                    Some(Location {
                        uri: Url::from_file_path(&t.file).ok()?,
                        range: Range {
                            start: position,
                            end: position,
                        },
                    })
                })
                .collect();
            if !locations.is_empty() {
                return Ok(Some(GotoDefinitionResponse::Array(locations)));
            }
        }

        let ext = file_path.extension().and_then(|e| e.to_str()).unwrap_or("");

        // 0. Symfony calls across PHP, Twig, and YAML (`#[Route]`, Twig templates, translations, `%param%`)
        if (index.framework == Some(PhpFramework::Symfony)
            || matches!(ext, "twig" | "yaml" | "yml"))
            && let Some(sym_call) =
                detect_symfony_call_at_cursor(&doc_text, &file_path, pos.line, pos.character)
        {
            let mut locations = Vec::new();
            match sym_call {
                SymfonyCallAtCursor::Route { name, .. } => {
                    for route in index.symfony_routes() {
                        if route.name == name
                            && let Ok(uri) = Url::from_file_path(&route.file_path)
                        {
                            locations.push(Location {
                                uri,
                                range: to_lsp_range(&route.range),
                            });
                        }
                    }
                }
                SymfonyCallAtCursor::Template { name, .. } => {
                    for cand in resolve_symfony_template_candidates(&name, &index.root) {
                        if cand.is_file()
                            && let Ok(uri) = Url::from_file_path(&cand)
                        {
                            locations.push(Location {
                                uri,
                                range: Range::default(),
                            });
                            break;
                        }
                    }
                }
                SymfonyCallAtCursor::Translation { key, .. } => {
                    for entry in index.symfony_translations() {
                        if entry.key == key
                            && let Ok(uri) = Url::from_file_path(&entry.file_path)
                        {
                            locations.push(Location {
                                uri,
                                range: to_lsp_range(&entry.range),
                            });
                        }
                    }
                }
                SymfonyCallAtCursor::Parameter { name, .. } => {
                    let params_map = index.symfony_parameters();
                    if let Some(param) = params_map.get(&name)
                        && let Ok(uri) = Url::from_file_path(&param.file_path)
                    {
                        locations.push(Location {
                            uri,
                            range: to_lsp_range(&param.range),
                        });
                    }
                }
            }
            if !locations.is_empty() {
                return Ok(Some(if locations.len() == 1 {
                    GotoDefinitionResponse::Scalar(locations.into_iter().next().unwrap())
                } else {
                    GotoDefinitionResponse::Array(locations)
                }));
            }
        }

        // Doctrine Entity ↔ Repository bidirectional go-to-definition
        if let Some(ident) = detect_identifier_at_cursor(&doc_text, pos.line, pos.character) {
            for pair in index.doctrine_entity_repositories() {
                if file_path == pair.entity_file
                    && (ident == pair.entity_class || ident == pair.repository_class)
                    && let Ok(uri) = Url::from_file_path(&pair.repository_file)
                {
                    return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                        uri,
                        range: to_lsp_range(&pair.repository_range),
                    })));
                }
                if file_path == pair.repository_file
                    && (ident == pair.repository_class || ident == pair.entity_class)
                    && let Ok(uri) = Url::from_file_path(&pair.entity_file)
                {
                    return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                        uri,
                        range: to_lsp_range(&pair.entity_range),
                    })));
                }
            }
        }

        // 1. Yii alias go-to-definition (`'@app/...'` or `Yii::getAlias('@app/...')`)
        if let Some(str_lit) = string_literal_at_cursor(&doc_text, pos.line, pos.character)
            && str_lit.value.starts_with('@')
        {
            let aliases = index.yii_aliases();
            if let Some(resolved) = expand_alias_string(&str_lit.value, &aliases) {
                if resolved.is_file()
                    && let Ok(uri) = Url::from_file_path(&resolved)
                {
                    return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                        uri,
                        range: Range::default(),
                    })));
                }
                let prefix = str_lit
                    .value
                    .split('/')
                    .next()
                    .unwrap_or(str_lit.value.as_str());
                if let Some(entry) = aliases.get(prefix)
                    && let (Some(cfg), Some(range)) = (&entry.config_file, &entry.range)
                    && let Ok(uri) = Url::from_file_path(cfg)
                {
                    return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                        uri,
                        range: to_lsp_range(range),
                    })));
                }
            }
        }

        // 2. Yii3 `$urlGenerator->generate('route')`
        if let Some(cursor_call) =
            detect_yii3_url_generator_call(&doc_text, pos.line, pos.character)
        {
            let routes = index.yii3_routes();
            let mut locations = Vec::new();
            for route in routes {
                if route.name == cursor_call.route_name
                    && let Ok(uri) = Url::from_file_path(&route.file_path)
                {
                    locations.push(Location {
                        uri,
                        range: to_lsp_range(&route.range),
                    });
                }
            }
            if !locations.is_empty() {
                return Ok(Some(if locations.len() == 1 {
                    GotoDefinitionResponse::Scalar(locations.into_iter().next().unwrap())
                } else {
                    GotoDefinitionResponse::Array(locations)
                }));
            }
        }

        // 3. Translations (`Yii::t` & `$translator->translate`)
        if let Some(trans_cursor) =
            detect_translation_call_at_cursor(&doc_text, pos.line, pos.character)
        {
            let entries = index.yii_translations();
            let mut locations = Vec::new();
            match trans_cursor {
                TranslationCursor::Yii2Category { category, .. } => {
                    for e in entries {
                        if e.category == category
                            && let Ok(uri) = Url::from_file_path(&e.file_path)
                        {
                            locations.push(Location {
                                uri,
                                range: Range::default(),
                            });
                            break;
                        }
                    }
                }
                TranslationCursor::Yii2Message {
                    category, message, ..
                } => {
                    for e in entries {
                        if e.category == category
                            && e.key == message
                            && let Ok(uri) = Url::from_file_path(&e.file_path)
                        {
                            locations.push(Location {
                                uri,
                                range: to_lsp_range(&e.range),
                            });
                        }
                    }
                }
                TranslationCursor::Yii3Translate {
                    category, message, ..
                } => {
                    for e in entries {
                        let cat_ok = category.as_ref().is_none_or(|c| &e.category == c);
                        if cat_ok
                            && e.key == message
                            && let Ok(uri) = Url::from_file_path(&e.file_path)
                        {
                            locations.push(Location {
                                uri,
                                range: to_lsp_range(&e.range),
                            });
                        }
                    }
                }
            }
            if !locations.is_empty() {
                return Ok(Some(if locations.len() == 1 {
                    GotoDefinitionResponse::Scalar(locations.into_iter().next().unwrap())
                } else {
                    GotoDefinitionResponse::Array(locations)
                }));
            }
        }

        // 4. Yii2 `Url::to(['site/index'])` / `Url::toRoute` / `redirect`
        if let Some(url_lit) = detect_yii2_url_route_at_cursor(&doc_text, pos.line, pos.character) {
            let cleaned = url_lit.value.trim_matches('/');
            let normalized = if !cleaned.contains('/') && !cleaned.is_empty() {
                format!("{cleaned}/index")
            } else {
                cleaned.to_string()
            };
            let actions = index.yii2_controller_actions();
            for act in actions {
                if (act.route == normalized || act.route.ends_with(&format!("/{normalized}")))
                    && let Ok(uri) = Url::from_file_path(&act.file_path)
                {
                    return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                        uri,
                        range: to_lsp_range(&act.range),
                    })));
                }
            }
        }

        // 5. Yii3 `$this->viewRenderer->render(...)` (including `__DIR__ . '/template'` and `withViewPath`)
        if let Some(vcursor) = detect_yii3_view_render_at_cursor(&doc_text, pos.line, pos.character)
        {
            let aliases = index.yii_aliases();
            let with_vp = extract_with_view_path(&doc_text);
            let candidates = resolve_yii3_view_candidates(
                &vcursor.view_name,
                vcursor.is_dir_relative,
                with_vp.as_deref(),
                &file_path,
                &index.root,
                &aliases,
            );
            for cand in candidates {
                if cand.is_file()
                    && let Ok(uri) = Url::from_file_path(&cand)
                {
                    return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                        uri,
                        range: Range::default(),
                    })));
                }
            }
        }

        // 6. Yii2 `$this->render('view')`, `renderPartial`, `renderAjax`
        if let Some(render_lit) =
            detect_yii2_render_call_at_cursor(&doc_text, pos.line, pos.character)
        {
            for cand in resolve_yii2_view_candidates(&render_lit.value, &file_path, &index.root) {
                if cand.is_file()
                    && let Ok(uri) = Url::from_file_path(&cand)
                {
                    return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                        uri,
                        range: Range::default(),
                    })));
                }
            }
        }

        // 7. Yii2 `Yii::$app->componentId`
        if let Some(comp_id) =
            detect_yii2_app_component_at_cursor(&doc_text, pos.line, pos.character)
            && !comp_id.is_empty()
        {
            let comps = index.yii2_components();
            if let Some(entry) = comps.get(&comp_id)
                && let (Some(cfg), Some(range)) = (&entry.config_file, &entry.range)
                && let Ok(uri) = Url::from_file_path(cfg)
            {
                return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                    uri,
                    range: to_lsp_range(range),
                })));
            }
        }

        // 8. Yii3 DI Interface -> DI config array entry (`config/common/di/*.php`, `src/Modules/*/Config/di.php`)
        if let Some(ident) = detect_identifier_at_cursor(&doc_text, pos.line, pos.character) {
            let bindings = index.yii3_di_bindings();
            let mut locations = Vec::new();
            for b in bindings {
                if (b.interface_short == ident || b.interface_fqn == ident)
                    && let Ok(uri) = Url::from_file_path(&b.config_file)
                {
                    locations.push(Location {
                        uri,
                        range: to_lsp_range(&b.range),
                    });
                }
            }
            if !locations.is_empty() {
                return Ok(Some(if locations.len() == 1 {
                    GotoDefinitionResponse::Scalar(locations.into_iter().next().unwrap())
                } else {
                    GotoDefinitionResponse::Array(locations)
                }));
            }
        }

        Ok(None)
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let pos = params.text_document_position_params.position;
        let Ok(file_path) = params
            .text_document_position_params
            .text_document
            .uri
            .to_file_path()
        else {
            return Ok(None);
        };

        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };
        let Some(doc_text) = index.get_document_text(&file_path) else {
            return Ok(None);
        };

        if let Some(found) = resolve_at(index, &file_path, &doc_text, pos.line, pos.character)
            && let Some(markdown) = found.hover.clone()
        {
            return Ok(Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: markdown,
                }),
                range: Some(to_lsp_range(&found.range)),
            }));
        }

        // 1. Yii alias hover (`'@app/...'`)
        if let Some(str_lit) = string_literal_at_cursor(&doc_text, pos.line, pos.character)
            && str_lit.value.starts_with('@')
        {
            let aliases = index.yii_aliases();
            if let Some(resolved) = expand_alias_string(&str_lit.value, &aliases) {
                let status = if resolved.exists() {
                    "exists"
                } else {
                    "not found on disk"
                };
                let md = format!(
                    "**Yii Alias** `{}`\n\nResolved path: `{}` ({status})",
                    str_lit.value,
                    resolved.display()
                );
                return Ok(Some(Hover {
                    contents: HoverContents::Markup(MarkupContent {
                        kind: MarkupKind::Markdown,
                        value: md,
                    }),
                    range: Some(to_lsp_range(&str_lit.full_node_range)),
                }));
            }
        }

        // 2. Yii2 `Yii::$app->componentId` hover
        if let Some(comp_id) =
            detect_yii2_app_component_at_cursor(&doc_text, pos.line, pos.character)
            && !comp_id.is_empty()
        {
            let comps = index.yii2_components();
            if let Some(entry) = comps.get(&comp_id) {
                let source_info = match &entry.config_file {
                    Some(cfg) => format!("Configured in `{}`", cfg.display()),
                    None => "Core Yii2 application component".to_string(),
                };
                let md = format!(
                    "**Yii::$app->{}**\n\nClass: `{}`\n\n{}",
                    entry.id, entry.class_name, source_info
                );
                return Ok(Some(Hover {
                    contents: HoverContents::Markup(MarkupContent {
                        kind: MarkupKind::Markdown,
                        value: md,
                    }),
                    range: None,
                }));
            }
        }

        // 3. ActiveRecord `$model->column` / `$model->relation` hover (Yii2 & Yii3)
        let models = index.active_record_models();
        if !models.is_empty()
            && let Some(access) =
                detect_member_access_at_cursor(&doc_text, pos.line, pos.character, &models)
            && !access.property_name.is_empty()
            && let Some(class_name) = access.inferred_class
            && let Some(model) = models.get(&class_name)
        {
            if let Some(col) = model
                .columns
                .iter()
                .find(|c| c.name == access.property_name)
            {
                let null_str = if col.nullable { "nullable" } else { "not null" };
                let md = format!(
                    "**{}::${}** — `{}` ({null_str})\n\nTable: `{}`\nSource: `{}:{}`",
                    model.class_name,
                    col.name,
                    col.col_type,
                    model.table_name,
                    col.source_file.display(),
                    col.line + 1
                );
                return Ok(Some(Hover {
                    contents: HoverContents::Markup(MarkupContent {
                        kind: MarkupKind::Markdown,
                        value: md,
                    }),
                    range: None,
                }));
            }
            if let Some(rel) = model
                .relations
                .iter()
                .find(|r| r.name == access.property_name)
            {
                let md = format!(
                    "**{}::${}** — `{}` relation to `{}`",
                    model.class_name, rel.name, rel.kind, rel.target_class
                );
                return Ok(Some(Hover {
                    contents: HoverContents::Markup(MarkupContent {
                        kind: MarkupKind::Markdown,
                        value: md,
                    }),
                    range: None,
                }));
            }
        }

        // 4. Yii3 DI Interface hover
        if let Some(ident) = detect_identifier_at_cursor(&doc_text, pos.line, pos.character) {
            let bindings = index.yii3_di_bindings();
            for b in bindings {
                if b.interface_short == ident || b.interface_fqn == ident {
                    let md = format!(
                        "**Yii3 DI Binding** `{}`\n\nBound to: `{}`\nDefined in: `{}:{}`",
                        b.interface_fqn,
                        b.target_summary,
                        b.config_file.display(),
                        b.range.start_line + 1
                    );
                    return Ok(Some(Hover {
                        contents: HoverContents::Markup(MarkupContent {
                            kind: MarkupKind::Markdown,
                            value: md,
                        }),
                        range: None,
                    }));
                }
            }
        }

        Ok(None)
    }

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let Ok(file_path) = params.text_document.uri.to_file_path() else {
            return Ok(None);
        };

        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };
        let Some(doc_text) = index.get_document_text(&file_path) else {
            return Ok(None);
        };

        let diags = compute_document_diagnostics(index, &file_path, &doc_text);
        let req_line = params.range.start.line;
        let mut actions = Vec::new();

        for diag in diags {
            if diag.range.start.line <= req_line
                && req_line <= diag.range.end.line
                && let Some(data) = &diag.data
                && let Some(kind) = data.get("kind").and_then(|v| v.as_str())
                && matches!(kind, "create_view" | "create_template")
                && let Some(target_path_str) = data.get("target_path").and_then(|v| v.as_str())
                && let Ok(target_uri) = Url::from_file_path(target_path_str)
            {
                let display_rel = data
                    .get("display_rel")
                    .and_then(|v| v.as_str())
                    .unwrap_or(target_path_str);

                let (title, initial_content) = if kind == "create_template" {
                    (
                        format!("Create template '{display_rel}'"),
                        "{# Template created by PHPPilot #}\n".to_string(),
                    )
                } else {
                    (
                        format!("Create view '{display_rel}'"),
                        "<?php\n\ndeclare(strict_types=1);\n".to_string(),
                    )
                };

                let create_op = DocumentChangeOperation::Op(ResourceOp::Create(CreateFile {
                    uri: target_uri.clone(),
                    options: Some(CreateFileOptions {
                        overwrite: Some(false),
                        ignore_if_exists: Some(true),
                    }),
                    annotation_id: None,
                }));
                let stub_edit = DocumentChangeOperation::Edit(TextDocumentEdit {
                    text_document: OptionalVersionedTextDocumentIdentifier {
                        uri: target_uri,
                        version: None,
                    },
                    edits: vec![OneOf::Left(TextEdit {
                        range: Range::default(),
                        new_text: initial_content,
                    })],
                });

                actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title,
                    kind: Some(CodeActionKind::QUICKFIX),
                    diagnostics: Some(vec![diag]),
                    edit: Some(WorkspaceEdit {
                        changes: None,
                        document_changes: Some(DocumentChanges::Operations(vec![
                            create_op, stub_edit,
                        ])),
                        change_annotations: None,
                    }),
                    is_preferred: Some(true),
                    ..Default::default()
                }));
            }
        }

        // Codeception: the `php` extension's gutter icons only match `*Test`
        // classes, so a Cest method is run from the code action menu instead.
        let is_cest = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with("Cest.php"));
        if is_cest
            && index.root.join("vendor/bin/codecept").is_file()
            && let Some(target) = cest_target_at_line(&doc_text, req_line)
        {
            let rel = file_path
                .strip_prefix(&index.root)
                .unwrap_or(&file_path)
                .to_string_lossy()
                .replace('\\', "/");
            let mut runs = Vec::new();
            if let Some(method) = &target.method {
                runs.push((
                    format!("Run Codeception test {}::{method}", target.class_name),
                    format!("{rel}:{method}"),
                ));
            }
            runs.push((
                format!("Run all Codeception tests in {}", target.class_name),
                rel.clone(),
            ));
            for (title, codecept_target) in runs {
                actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title: title.clone(),
                    command: Some(Command {
                        title,
                        command: RUN_CODECEPTION_COMMAND.to_string(),
                        arguments: Some(vec![json!(codecept_target)]),
                    }),
                    ..Default::default()
                }));
            }
        }

        if actions.is_empty() {
            Ok(None)
        } else {
            Ok(Some(actions))
        }
    }

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let pos = params.text_document_position.position;
        let Ok(file_path) = params
            .text_document_position
            .text_document
            .uri
            .to_file_path()
        else {
            return Ok(None);
        };
        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };
        let Some(doc_text) = index.get_document_text(&file_path) else {
            return Ok(None);
        };
        let Some((kind, name, _)) =
            symbol_at(index, &file_path, &doc_text, pos.line, pos.character)
        else {
            return Ok(None);
        };
        let locations: Vec<Location> =
            references_to(index, kind, &name, params.context.include_declaration)
                .iter()
                .filter_map(|u| {
                    Some(Location {
                        uri: Url::from_file_path(&u.file).ok()?,
                        range: to_lsp_range(&u.range),
                    })
                })
                .collect();
        Ok((!locations.is_empty()).then_some(locations))
    }

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        let Ok(file_path) = params.text_document.uri.to_file_path() else {
            return Ok(None);
        };
        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };
        let Some(doc_text) = index.get_document_text(&file_path) else {
            return Ok(None);
        };
        Ok(symbol_at(
            index,
            &file_path,
            &doc_text,
            params.position.line,
            params.position.character,
        )
        .filter(|(kind, _, _)| kind.renameable())
        .map(
            |(_, name, range)| PrepareRenameResponse::RangeWithPlaceholder {
                range: to_lsp_range(&range),
                placeholder: name,
            },
        ))
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let pos = params.text_document_position.position;
        let Ok(file_path) = params
            .text_document_position
            .text_document
            .uri
            .to_file_path()
        else {
            return Ok(None);
        };
        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };
        let Some(doc_text) = index.get_document_text(&file_path) else {
            return Ok(None);
        };
        let Some((kind, name, _)) =
            symbol_at(index, &file_path, &doc_text, pos.line, pos.character)
        else {
            return Ok(None);
        };
        if !kind.renameable() {
            return Err(tower_lsp::jsonrpc::Error::invalid_params(format!(
                "PHPPilot cannot rename a {}",
                kind.label()
            )));
        }
        if !is_valid_route_name(&params.new_name) {
            return Err(tower_lsp::jsonrpc::Error::invalid_params(
                "A route name may contain letters, digits and _ . - / :",
            ));
        }
        // Ranges come from a fresh scan: a stale range would corrupt a file.
        index.invalidate_project_caches();
        if definition_sites(index, kind, &name).is_empty() {
            return Err(tower_lsp::jsonrpc::Error::invalid_params(format!(
                "The definition of route '{name}' was not found, so it is not renamed"
            )));
        }
        let mut changes: std::collections::HashMap<Url, Vec<TextEdit>> =
            std::collections::HashMap::new();
        for usage in references_to(index, kind, &name, true) {
            if let Ok(uri) = Url::from_file_path(&usage.file) {
                changes.entry(uri).or_default().push(TextEdit {
                    range: to_lsp_range(&usage.range),
                    new_text: params.new_name.clone(),
                });
            }
        }
        Ok(Some(WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        }))
    }

    async fn code_lens(&self, params: CodeLensParams) -> Result<Option<Vec<CodeLens>>> {
        let Ok(file_path) = params.text_document.uri.to_file_path() else {
            return Ok(None);
        };
        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };
        let routes: Vec<(UsageKind, String)> = match index.framework {
            Some(PhpFramework::Symfony) => index
                .symfony_routes()
                .into_iter()
                .filter(|r| r.file_path == file_path)
                .map(|r| (UsageKind::SymfonyRoute, r.name))
                .collect(),
            Some(PhpFramework::Yii3) => index
                .yii3_routes()
                .into_iter()
                .filter(|r| r.file_path == file_path)
                .map(|r| (UsageKind::Yii3Route, r.name))
                .collect(),
            _ => Vec::new(),
        };
        let mut lenses = Vec::new();
        for (kind, name) in routes {
            let count = references_to(index, kind, &name, false).len();
            for site in definition_sites(index, kind, &name) {
                if site.file != file_path {
                    continue;
                }
                let title = match count {
                    0 => format!("route '{name}': no references"),
                    1 => format!("route '{name}': 1 reference"),
                    n => format!("route '{name}': {n} references"),
                };
                lenses.push(CodeLens {
                    range: to_lsp_range(&site.range),
                    command: Some(Command {
                        title,
                        command: String::new(),
                        arguments: None,
                    }),
                    data: None,
                });
            }
        }
        Ok((!lenses.is_empty()).then_some(lenses))
    }

    #[allow(deprecated)]
    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri;
        let Ok(file_path) = uri.to_file_path() else {
            return Ok(None);
        };
        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };
        let Some(doc_text) = index.get_document_text(&file_path) else {
            return Ok(None);
        };
        let symbols: Vec<SymbolInformation> = document_outline(index, &file_path, &doc_text)
            .into_iter()
            .map(|item| SymbolInformation {
                name: if item.detail.is_empty() {
                    item.name
                } else {
                    format!("{} ({})", item.name, item.detail)
                },
                kind: match item.kind {
                    OutlineKind::Route => SymbolKind::EVENT,
                    OutlineKind::TwigBlock => SymbolKind::NAMESPACE,
                    OutlineKind::TwigMacro => SymbolKind::FUNCTION,
                },
                tags: None,
                deprecated: None,
                location: Location {
                    uri: uri.clone(),
                    range: to_lsp_range(&item.range),
                },
                container_name: None,
            })
            .collect();
        Ok((!symbols.is_empty()).then_some(DocumentSymbolResponse::Flat(symbols)))
    }

    async fn execute_command(
        &self,
        params: ExecuteCommandParams,
    ) -> Result<Option<serde_json::Value>> {
        if params.command != RUN_CODECEPTION_COMMAND {
            return Ok(None);
        }
        let Some(target) = params
            .arguments
            .first()
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned)
        else {
            return Ok(None);
        };
        let root = {
            let guard = self.state.read().await;
            guard.as_ref().map(|idx| idx.root.clone())
        };
        let Some(root) = root else {
            return Ok(None);
        };

        self.client
            .log_message(MessageType::INFO, format!("codecept run {target}"))
            .await;
        let run_target = target.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let cmd = project_command(
                &root,
                "./vendor/bin/codecept",
                &["run", &run_target, "--no-colors", "--no-interaction"],
            );
            run_with_timeout(cmd, tool_timeout())
        })
        .await;

        let (passed, summary, full) = match outcome {
            Ok(Ok(output)) => {
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                (
                    output.status.success(),
                    summarize_codecept_output(&text),
                    text,
                )
            }
            Ok(Err(reason)) => (false, reason.clone(), reason),
            Err(join_err) => (false, join_err.to_string(), join_err.to_string()),
        };

        self.client.log_message(MessageType::LOG, full).await;
        let (level, verdict) = if passed {
            (MessageType::INFO, "passed")
        } else {
            (MessageType::ERROR, "failed")
        };
        self.client
            .show_message(level, format!("Codeception {verdict}: {target}\n{summary}"))
            .await;
        Ok(Some(json!({ "passed": passed, "summary": summary })))
    }

    #[allow(deprecated)]
    async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<Vec<SymbolInformation>>> {
        let mut guard = self.state.write().await;
        let Some(index) = guard.as_mut() else {
            return Ok(None);
        };

        let query = params.query.to_ascii_lowercase();
        let mut symbols = Vec::new();
        for cmd in index.symfony_commands() {
            if (query.is_empty()
                || cmd.name.to_ascii_lowercase().contains(&query)
                || cmd.class_name.to_ascii_lowercase().contains(&query))
                && let Ok(uri) = Url::from_file_path(&cmd.file_path)
            {
                symbols.push(SymbolInformation {
                    name: cmd.name,
                    kind: SymbolKind::FUNCTION,
                    tags: None,
                    deprecated: None,
                    location: Location {
                        uri,
                        range: to_lsp_range(&cmd.range),
                    },
                    container_name: Some(cmd.class_name),
                });
            }
        }
        Ok(Some(symbols))
    }
}

pub async fn run_lsp_stdio() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let (service, socket) = LspService::new(PhpPilotLsp::new);
    Server::new(stdin, stdout, socket).serve(service).await;
}
