use phppilot::index::ProjectIndex;
use phppilot::lsp::compute_document_diagnostics;
use phppilot::setup::record_declined_setup;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::tempdir;
use url::Url;

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dst.join(entry.file_name()));
        } else {
            fs::copy(entry.path(), dst.join(entry.file_name())).unwrap();
        }
    }
}

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn send_lsp_message(stdin: &mut impl Write, payload: &Value) {
    let body = serde_json::to_string(payload).unwrap();
    write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    stdin.flush().unwrap();
}

fn read_lsp_message(reader: &mut impl BufRead) -> Value {
    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "unexpected EOF reading LSP headers");
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(len_str) = trimmed.strip_prefix("Content-Length:") {
            content_length = len_str.trim().parse().unwrap();
        }
    }
    let mut buf = vec![0u8; content_length];
    reader.read_exact(&mut buf).unwrap();
    serde_json::from_slice(&buf).unwrap()
}

fn read_lsp_response_for_id(reader: &mut impl BufRead, expected_id: i64) -> Value {
    loop {
        let msg = read_lsp_message(reader);
        if msg.get("id").and_then(|v| v.as_i64()) == Some(expected_id) {
            return msg;
        }
    }
}

#[test]
fn test_g4_symfony_all_rows_protocol_end_to_end() {
    let tmp_proj = tempdir().unwrap();
    copy_dir_recursive(&fixture_dir("symfony"), tmp_proj.path());
    record_declined_setup(tmp_proj.path()).unwrap();

    let root_uri = Url::from_file_path(tmp_proj.path()).unwrap();
    let ctrl_path = tmp_proj.path().join("src/Controller/HomeController.php");
    let ctrl_uri = Url::from_file_path(&ctrl_path).unwrap();
    let ctrl_text = fs::read_to_string(&ctrl_path).unwrap();

    let twig_path = tmp_proj.path().join("templates/home/index.html.twig");
    let twig_uri = Url::from_file_path(&twig_path).unwrap();
    let twig_text = fs::read_to_string(&twig_path).unwrap();

    let services_path = tmp_proj.path().join("config/services.yaml");
    let services_uri = Url::from_file_path(&services_path).unwrap();
    let services_text = fs::read_to_string(&services_path).unwrap();

    let entity_path = tmp_proj.path().join("src/Entity/Article.php");
    let entity_uri = Url::from_file_path(&entity_path).unwrap();
    let entity_text = fs::read_to_string(&entity_path).unwrap();

    let repo_path = tmp_proj.path().join("src/Repository/ArticleRepository.php");
    let repo_uri = Url::from_file_path(&repo_path).unwrap();
    let repo_text = fs::read_to_string(&repo_path).unwrap();

    // Verify diagnostics on PHP controller and Twig template
    let mut index = ProjectIndex::new(tmp_proj.path().to_path_buf());
    let php_diags = compute_document_diagnostics(&mut index, &ctrl_path, &ctrl_text);
    let php_codes: Vec<String> = php_diags
        .iter()
        .filter_map(|d| match &d.code {
            Some(tower_lsp::lsp_types::NumberOrString::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert!(php_codes.contains(&"phppilot.missing_route".to_string()));
    assert!(php_codes.contains(&"phppilot.missing_template".to_string()));
    assert!(php_codes.contains(&"phppilot.missing_translation".to_string()));

    let twig_diags = compute_document_diagnostics(&mut index, &twig_path, &twig_text);
    assert!(
        twig_diags
            .iter()
            .any(|d| d.message.contains("missing_partial.html.twig"))
    );

    let bin = env!("CARGO_BIN_EXE_phppilot");
    let mut child = Command::new(bin)
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": null,
                "rootUri": root_uri,
                "capabilities": {}
            }
        }),
    );
    let _ = read_lsp_response_for_id(&mut stdout, 1);

    for (uri, lang, text) in [
        (&ctrl_uri, "php", &ctrl_text),
        (&twig_uri, "twig", &twig_text),
        (&services_uri, "yaml", &services_text),
        (&entity_uri, "php", &entity_text),
        (&repo_uri, "php", &repo_text),
    ] {
        send_lsp_message(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": uri,
                        "languageId": lang,
                        "version": 1,
                        "text": text
                    }
                }
            }),
        );
    }

    // Row 1 & 2: Symfony routes from `#[Route]` and `config/routes.yaml`
    // In `HomeController.php`:
    // Line 17: `        $url = $this->generateUrl('yaml_home');` -> col 38 is inside `'yaml_home'`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 30,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 17, "character": 38 }
            }
        }),
    );
    let yaml_route_def = read_lsp_response_for_id(&mut stdout, 30);
    let routes_yaml_uri = Url::from_file_path(tmp_proj.path().join("config/routes.yaml")).unwrap();
    assert_eq!(
        yaml_route_def["result"]["uri"],
        json!(routes_yaml_uri.as_str())
    );

    // In `templates/home/index.html.twig`:
    // Line 3: `    <a href="{{ path('blog_list') }}">{{ 'nav.home'|trans }}</a>` -> col 25 is inside `'blog_list'`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 31,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": twig_uri },
                "position": { "line": 3, "character": 25 }
            }
        }),
    );
    let twig_route_def = read_lsp_response_for_id(&mut stdout, 31);
    assert_eq!(twig_route_def["result"]["uri"], json!(ctrl_uri.as_str()));
    assert_eq!(
        twig_route_def["result"]["range"]["start"]["line"],
        json!(14)
    );

    // Row 3: Twig template resolution + "Create template" quick action
    // Line 0 of `templates/home/index.html.twig`: `{% extends 'base.html.twig' %}` -> col 16
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 32,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": twig_uri },
                "position": { "line": 0, "character": 16 }
            }
        }),
    );
    let base_tpl_def = read_lsp_response_for_id(&mut stdout, 32);
    let base_tpl_uri =
        Url::from_file_path(tmp_proj.path().join("templates/base.html.twig")).unwrap();
    assert_eq!(base_tpl_def["result"]["uri"], json!(base_tpl_uri.as_str()));

    // Line 23 of `HomeController.php`: `        $missingTpl = $this->render('home/missing.html.twig');` -> codeAction
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 33,
            "method": "textDocument/codeAction",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "range": {
                    "start": { "line": 23, "character": 40 },
                    "end": { "line": 23, "character": 40 }
                },
                "context": { "diagnostics": [] }
            }
        }),
    );
    let tpl_ca = read_lsp_response_for_id(&mut stdout, 33);
    let actions = tpl_ca["result"].as_array().expect("codeAction array");
    assert!(!actions.is_empty());
    assert!(
        actions[0]["title"]
            .as_str()
            .unwrap()
            .contains("Create template")
    );

    // Row 4: Translations (`$translator->trans('nav.home')` in PHP and `'nav.home'|trans` in Twig)
    // Line 3 of `templates/home/index.html.twig`, col 44 is inside `'nav.home'|trans`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 34,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": twig_uri },
                "position": { "line": 3, "character": 44 }
            }
        }),
    );
    let trans_def = read_lsp_response_for_id(&mut stdout, 34);
    let trans_yaml_uri =
        Url::from_file_path(tmp_proj.path().join("translations/messages.en.yaml")).unwrap();
    assert_eq!(trans_def["result"]["uri"], json!(trans_yaml_uri.as_str()));
    assert_eq!(trans_def["result"]["range"]["start"]["line"], json!(1));

    // Row 5: `%param%` in YAML and `getParameter('app.admin_email')` in PHP
    // Line 7 of `config/services.yaml`: `            $sender: '%app.admin_email%'` -> col 28
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 35,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": services_uri },
                "position": { "line": 7, "character": 28 }
            }
        }),
    );
    let param_def = read_lsp_response_for_id(&mut stdout, 35);
    assert_eq!(param_def["result"]["uri"], json!(services_uri.as_str()));
    assert_eq!(param_def["result"]["range"]["start"]["line"], json!(1));

    // Row 6: Doctrine Entity ↔ Repository bidirectional definition
    // `Article.php` line 10 (`class Article`) -> jumps to `ArticleRepository.php`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 36,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": entity_uri },
                "position": { "line": 10, "character": 8 }
            }
        }),
    );
    let to_repo = read_lsp_response_for_id(&mut stdout, 36);
    assert_eq!(to_repo["result"]["uri"], json!(repo_uri.as_str()));

    // `ArticleRepository.php` line 6 (`class ArticleRepository`) -> jumps back to `Article.php`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 37,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": repo_uri },
                "position": { "line": 6, "character": 10 }
            }
        }),
    );
    let to_entity = read_lsp_response_for_id(&mut stdout, 37);
    assert_eq!(to_entity["result"]["uri"], json!(entity_uri.as_str()));

    // Row 7: Console command names in `#[AsCommand(name: 'app:sync-users')]` via `workspace/symbol`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 38,
            "method": "workspace/symbol",
            "params": {
                "query": "sync-users"
            }
        }),
    );
    let sym_resp = read_lsp_response_for_id(&mut stdout, 38);
    let symbols = sym_resp["result"].as_array().expect("symbol array");
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0]["name"], json!("app:sync-users"));
    let cmd_uri =
        Url::from_file_path(tmp_proj.path().join("src/Command/SyncUsersCommand.php")).unwrap();
    assert_eq!(symbols[0]["location"]["uri"], json!(cmd_uri.as_str()));

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
}
