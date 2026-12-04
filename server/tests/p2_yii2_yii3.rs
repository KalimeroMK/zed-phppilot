use phppilot::framework::detect::{PhpFramework, detect_php_framework};
use phppilot::framework::yii_common::expand_alias_string;
use phppilot::framework::yii3::{
    detect_yii3_view_render_at_cursor, extract_with_view_path, resolve_yii3_view_candidates,
};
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
fn test_g2_yii2_all_rows_protocol_end_to_end() {
    let tmp_proj = tempdir().unwrap();
    copy_dir_recursive(&fixture_dir("yii2"), tmp_proj.path());
    record_declined_setup(tmp_proj.path()).unwrap();

    let root_uri = Url::from_file_path(tmp_proj.path()).unwrap();
    let ctrl_path = tmp_proj.path().join("controllers/SiteController.php");
    let ctrl_uri = Url::from_file_path(&ctrl_path).unwrap();
    let ctrl_text = fs::read_to_string(&ctrl_path).unwrap();

    // Verify diagnostics directly first: `missing_view` and `missing_translation`
    let mut index = ProjectIndex::new(tmp_proj.path().to_path_buf());
    let diags = compute_document_diagnostics(&mut index, &ctrl_path, &ctrl_text);
    let codes: Vec<String> = diags
        .iter()
        .filter_map(|d| match &d.code {
            Some(tower_lsp::lsp_types::NumberOrString::String(s)) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert!(
        codes.contains(&"phppilot.missing_view".to_string()),
        "expected missing_view diagnostic, got {codes:?}"
    );
    assert!(
        codes.contains(&"phppilot.missing_translation".to_string()),
        "expected missing_translation diagnostic, got {codes:?}"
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

    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": ctrl_uri,
                    "languageId": "php",
                    "version": 1,
                    "text": ctrl_text
                }
            }
        }),
    );

    // Row 1: `Yii::getAlias('@app/config/web.php')` on line 13 -> definition & hover
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 13, "character": 33 }
            }
        }),
    );
    let alias_def = read_lsp_response_for_id(&mut stdout, 10);
    let web_cfg_uri = Url::from_file_path(tmp_proj.path().join("config/web.php")).unwrap();
    assert_eq!(alias_def["result"]["uri"], json!(web_cfg_uri.as_str()));

    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 13, "character": 33 }
            }
        }),
    );
    let alias_hover = read_lsp_response_for_id(&mut stdout, 11);
    assert!(
        alias_hover["result"]["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Yii Alias")
    );

    // Row 2: `$this->render('index')` on line 20 -> definition, and `$this->render('missing_view')` on line 19 -> codeAction "Create view"
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 20, "character": 32 }
            }
        }),
    );
    let view_def = read_lsp_response_for_id(&mut stdout, 12);
    let index_view_uri = Url::from_file_path(tmp_proj.path().join("views/site/index.php")).unwrap();
    assert_eq!(view_def["result"]["uri"], json!(index_view_uri.as_str()));

    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "textDocument/codeAction",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "range": {
                    "start": { "line": 19, "character": 39 },
                    "end": { "line": 19, "character": 39 }
                },
                "context": { "diagnostics": [] }
            }
        }),
    );
    let ca_resp = read_lsp_response_for_id(&mut stdout, 13);
    let actions = ca_resp["result"].as_array().expect("codeAction array");
    assert!(!actions.is_empty());
    assert!(
        actions[0]["title"]
            .as_str()
            .unwrap()
            .contains("Create view")
    );
    assert_eq!(
        actions[0]["edit"]["documentChanges"][0]["kind"],
        json!("create")
    );

    // Row 3: `Url::to(['site/contact'])` on line 14 -> definition to `actionContact`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 14, "character": 28 }
            }
        }),
    );
    let url_def = read_lsp_response_for_id(&mut stdout, 14);
    assert_eq!(url_def["result"]["uri"], json!(ctrl_uri.as_str()));
    assert_eq!(url_def["result"]["range"]["start"]["line"], json!(23));

    // Row 4: `Yii::t('app', 'welcome')` on line 15 -> definition to `messages/en/app.php`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 15, "character": 32 }
            }
        }),
    );
    let trans_def = read_lsp_response_for_id(&mut stdout, 15);
    let msg_uri = Url::from_file_path(tmp_proj.path().join("messages/en/app.php")).unwrap();
    assert_eq!(trans_def["result"]["uri"], json!(msg_uri.as_str()));

    // Row 5: `Yii::$app->customMailer` on line 17 -> definition & hover
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 17, "character": 32 }
            }
        }),
    );
    let comp_def = read_lsp_response_for_id(&mut stdout, 16);
    assert_eq!(comp_def["result"]["uri"], json!(web_cfg_uri.as_str()));

    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 17,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 17, "character": 32 }
            }
        }),
    );
    let comp_hover = read_lsp_response_for_id(&mut stdout, 17);
    assert!(
        comp_hover["result"]["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("CustomMailer")
    );

    // Row 6: ActiveRecord `$user->email` on line 18 -> completion & hover
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 18,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 18, "character": 25 }
            }
        }),
    );
    let ar_hover = read_lsp_response_for_id(&mut stdout, 18);
    let ar_md = ar_hover["result"]["contents"]["value"].as_str().unwrap();
    assert!(ar_md.contains("User::$email"));
    assert!(ar_md.contains("string(255)"));

    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 19,
            "method": "textDocument/completion",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 18, "character": 24 }
            }
        }),
    );
    let ar_comp = read_lsp_response_for_id(&mut stdout, 19);
    let ar_labels: Vec<&str> = ar_comp["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(ar_labels.contains(&"email"));
    assert!(ar_labels.contains(&"bio"));
    assert!(ar_labels.contains(&"avatar_url"));
    assert!(ar_labels.contains(&"profile"));

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn test_g3_yii3_all_rows_protocol_end_to_end() {
    let tmp_proj = tempdir().unwrap();
    copy_dir_recursive(&fixture_dir("yii3"), tmp_proj.path());
    record_declined_setup(tmp_proj.path()).unwrap();

    let root_uri = Url::from_file_path(tmp_proj.path()).unwrap();
    let ctrl_path = tmp_proj.path().join("src/Controller/SiteController.php");
    let ctrl_uri = Url::from_file_path(&ctrl_path).unwrap();
    let ctrl_text = fs::read_to_string(&ctrl_path).unwrap();

    // Check missing route diagnostic on `$urlGenerator->generate('missing/route')`
    let mut index = ProjectIndex::new(tmp_proj.path().to_path_buf());
    let diags = compute_document_diagnostics(&mut index, &ctrl_path, &ctrl_text);
    assert!(diags.iter().any(|d| d.message.contains("missing/route")));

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

    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": ctrl_uri,
                    "languageId": "php",
                    "version": 1,
                    "text": ctrl_text
                }
            }
        }),
    );

    // Row 3: `$viewRenderer->withViewPath('@views/site')->render('index')` on line 29 -> definition
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 29, "character": 68 }
            }
        }),
    );
    let view_def = read_lsp_response_for_id(&mut stdout, 20);
    let view_uri =
        Url::from_file_path(tmp_proj.path().join("resources/views/site/index.php")).unwrap();
    assert_eq!(view_def["result"]["uri"], json!(view_uri.as_str()));

    // Row 4: DI config `PostRepositoryInterface` on line 23 -> definition to `config/common/di/repositories.php`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 23, "character": 15 }
            }
        }),
    );
    let di_def = read_lsp_response_for_id(&mut stdout, 21);
    let di_uri =
        Url::from_file_path(tmp_proj.path().join("config/common/di/repositories.php")).unwrap();
    assert_eq!(di_def["result"]["uri"], json!(di_uri.as_str()));

    // Row 5: `$translator->translate('hello', category: 'app')` on line 27 -> definition to `resources/messages/en/app.php`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 27, "character": 45 }
            }
        }),
    );
    let trans_def = read_lsp_response_for_id(&mut stdout, 22);
    let msg_uri =
        Url::from_file_path(tmp_proj.path().join("resources/messages/en/app.php")).unwrap();
    assert_eq!(trans_def["result"]["uri"], json!(msg_uri.as_str()));

    // Row 6: Yii3 ActiveRecord `$post->title` on line 28 -> hover & completion
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 23,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": ctrl_uri },
                "position": { "line": 28, "character": 25 }
            }
        }),
    );
    let post_hover = read_lsp_response_for_id(&mut stdout, 23);
    let post_md = post_hover["result"]["contents"]["value"].as_str().unwrap();
    assert!(post_md.contains("Post::$title"));
    assert!(post_md.contains("string(200)"));

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn test_real_project_yiistarter_if_present() {
    let starter = Path::new("/srv/code/yii/YiiStarter");
    if !starter.is_dir() {
        return;
    }

    assert_eq!(detect_php_framework(starter), Some(PhpFramework::Yii3));
    let mut index = ProjectIndex::new(starter.to_path_buf());

    // 1. Routes across `config/common/routes.php` and `src/Modules/*/Config/routes.php`
    let routes = index.yii3_routes();
    let route_names: Vec<&str> = routes.iter().map(|r| r.name.as_str()).collect();
    assert!(route_names.contains(&"home"));
    assert!(route_names.contains(&"product/index"));
    assert!(route_names.contains(&"product/view"));
    assert!(route_names.contains(&"product/create"));
    assert!(route_names.contains(&"category/index"));
    assert!(route_names.contains(&"tag/index"));
    assert!(route_names.contains(&"comment/index"));

    // 2. Aliases from `config/common/aliases.php`
    let aliases = index.yii_aliases();
    assert_eq!(
        expand_alias_string("@src/Web/HomePage/Action.php", &aliases),
        Some(starter.join("src/Web/HomePage/Action.php"))
    );

    // 3. ViewRenderer `__DIR__ . '/template'` in `src/Web/HomePage/Action.php`
    let home_action_path = starter.join("src/Web/HomePage/Action.php");
    let home_action_src = fs::read_to_string(&home_action_path).unwrap();
    let view_cursor = detect_yii3_view_render_at_cursor(&home_action_src, 17, 56)
        .expect("should detect viewRenderer->render(__DIR__ . '/template')");
    assert_eq!(view_cursor.view_name, "template");
    assert!(view_cursor.is_dir_relative);
    let with_vp = extract_with_view_path(&home_action_src);
    let view_candidates = resolve_yii3_view_candidates(
        &view_cursor.view_name,
        view_cursor.is_dir_relative,
        with_vp.as_deref(),
        &home_action_path,
        starter,
        &aliases,
    );
    assert_eq!(
        view_candidates[0],
        starter.join("src/Web/HomePage/template.php")
    );
    assert!(view_candidates[0].is_file());

    // 4. DI bindings across `config/common/di/*.php` and `src/Modules/*/Config/di.php`
    let di_bindings = index.yii3_di_bindings();
    assert!(
        di_bindings
            .iter()
            .any(|b| b.interface_short == "RouteCollectionInterface")
    );
    assert!(
        di_bindings
            .iter()
            .any(|b| b.interface_short == "ProductRepositoryInterface"
                && b.target_summary.contains("ActiveRecordProductRepository"))
    );

    // 5. Yii3 ActiveRecord models (`Product`, `Category`, `Tag`, `Comment`) + migrations
    let models = index.active_record_models();
    let product = models
        .get("Product")
        .expect("Product model should be indexed");
    assert_eq!(product.table_name, "products");
    let col_names: Vec<&str> = product.columns.iter().map(|c| c.name.as_str()).collect();
    assert!(col_names.contains(&"id"));
    assert!(col_names.contains(&"name"));
    assert!(col_names.contains(&"slug"));
    assert!(col_names.contains(&"price"));
    assert!(col_names.contains(&"category_id"));
    let rel_names: Vec<&str> = product.relations.iter().map(|r| r.name.as_str()).collect();
    assert!(rel_names.contains(&"category"));
    assert!(rel_names.contains(&"tags"));
    assert!(rel_names.contains(&"comments"));
}
