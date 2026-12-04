use crate::framework::detect::detect_php_framework;
use crate::framework::yii3::detect_yii3_url_generator_call;
use crate::index::ProjectIndex;
use crate::setup::{
    SetupOptions, needs_setup_prompt, record_declined_setup, resolve_user_settings_path, run_setup,
};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer, LspService, Server};

pub struct PhpPilotLsp {
    client: Client,
    state: Arc<RwLock<Option<ProjectIndex>>>,
}

impl PhpPilotLsp {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            state: Arc::new(RwLock::new(None)),
        }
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

        if let Some(root) = root_path {
            let mut guard = self.state.write().await;
            *guard = Some(ProjectIndex::new(root));
        }

        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::FULL,
                )),
                completion_provider: Some(CompletionOptions {
                    resolve_provider: Some(false),
                    trigger_characters: Some(vec![
                        "'".to_string(),
                        "\"".to_string(),
                        "/".to_string(),
                        ".".to_string(),
                    ]),
                    ..Default::default()
                }),
                definition_provider: Some(OneOf::Left(true)),
                ..Default::default()
            },
            server_info: Some(ServerInfo {
                name: "phppilot".to_string(),
                version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
        })
    }

    async fn initialized(&self, _params: InitializedParams) {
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
            message: format!("PHPPilot: this is a {fw_name} project. Set up Zed for it?"),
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
                        .ok()
                        .and_then(|p| p.to_str().map(ToOwned::to_owned))
                        .unwrap_or_else(|| "phppilot".to_string());
                    let opts = SetupOptions {
                        project_root: root,
                        user_settings_path,
                        home_dir,
                        cli_intelephense_key: None,
                        phppilot_binary: bin_path,
                        prefer_official_laravel: false,
                    };
                    match run_setup(&opts, None) {
                        Ok(outcome) => {
                            let mode_label = if outcome.intelephense.is_premium() {
                                "Intelephense Premium"
                            } else {
                                "Intelephense Free"
                            };
                            self.client
                                .show_message(
                                    MessageType::INFO,
                                    format!(
                                        "PHPPilot: Zed configured for {fw_name} ({mode_label})."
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
        if let Ok(path) = params.text_document.uri.to_file_path() {
            let mut guard = self.state.write().await;
            if let Some(index) = guard.as_mut() {
                index.update_open_buffer(path, params.text_document.text);
            }
        }
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        if let Ok(path) = params.text_document.uri.to_file_path()
            && let Some(change) = params.content_changes.into_iter().last()
        {
            let mut guard = self.state.write().await;
            if let Some(index) = guard.as_mut() {
                index.update_open_buffer(path, change.text);
            }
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

        let Some(cursor_call) = detect_yii3_url_generator_call(&doc_text, pos.line, pos.character)
        else {
            return Ok(None);
        };

        let routes = index.yii3_routes();
        let edit_range = Range {
            start: Position {
                line: cursor_call.arg_content_range.start_line,
                character: cursor_call.arg_content_range.start_character,
            },
            end: Position {
                line: cursor_call.arg_content_range.end_line,
                character: cursor_call.arg_content_range.end_character,
            },
        };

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

        Ok(Some(CompletionResponse::Array(items)))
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

        let Some(cursor_call) = detect_yii3_url_generator_call(&doc_text, pos.line, pos.character)
        else {
            return Ok(None);
        };

        let routes = index.yii3_routes();
        let mut locations = Vec::new();
        for route in routes {
            if route.name == cursor_call.route_name
                && let Ok(uri) = Url::from_file_path(&route.file_path)
            {
                locations.push(Location {
                    uri,
                    range: Range {
                        start: Position {
                            line: route.range.start_line,
                            character: route.range.start_character,
                        },
                        end: Position {
                            line: route.range.end_line,
                            character: route.range.end_character,
                        },
                    },
                });
            }
        }

        match locations.len() {
            0 => Ok(None),
            1 => Ok(Some(GotoDefinitionResponse::Scalar(
                locations.into_iter().next().unwrap(),
            ))),
            _ => Ok(Some(GotoDefinitionResponse::Array(locations))),
        }
    }
}

pub async fn run_lsp_stdio() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let (service, socket) = LspService::new(PhpPilotLsp::new);
    Server::new(stdin, stdout, socket).serve(service).await;
}
