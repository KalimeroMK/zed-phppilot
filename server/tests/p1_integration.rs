use phppilot::framework::detect::{PhpFramework, detect_php_framework};
use phppilot::parse::jsonc::parse_jsonc;
use phppilot::setup::{SetupOptions, needs_setup_prompt, run_setup};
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

#[test]
fn test_g1_bootstrap_all_four_fixtures_and_idempotence() {
    let cases = [
        (
            "laravel",
            PhpFramework::Laravel,
            vec!["php", "blade", "laravel"],
            vec!["laravel-official"],
        ),
        (
            "symfony",
            PhpFramework::Symfony,
            vec!["php", "twig"],
            vec!["laravel", "laravel-official"],
        ),
        (
            "yii2",
            PhpFramework::Yii2,
            vec!["php"],
            vec!["laravel", "laravel-official", "twig"],
        ),
        (
            "yii3",
            PhpFramework::Yii3,
            vec!["php"],
            vec!["laravel", "laravel-official", "twig"],
        ),
    ];

    for (name, expected_fw, required_exts, forbidden_exts) in cases {
        let tmp_home = tempdir().unwrap();
        let tmp_proj = tempdir().unwrap();
        copy_dir_recursive(&fixture_dir(name), tmp_proj.path());

        let user_settings_path = tmp_home.path().join(".config/zed/settings.json");
        fs::create_dir_all(user_settings_path.parent().unwrap()).unwrap();
        fs::write(
            &user_settings_path,
            "// Preserved user header comment\n{\n  \"vim_mode\": true\n}\n",
        )
        .unwrap();

        assert_eq!(detect_php_framework(tmp_proj.path()), Some(expected_fw));
        assert!(
            needs_setup_prompt(tmp_proj.path()),
            "{name} fixture must prompt once before setup"
        );

        let opts = SetupOptions {
            project_root: tmp_proj.path().to_path_buf(),
            user_settings_path: user_settings_path.clone(),
            home_dir: tmp_home.path().to_path_buf(),
            cli_intelephense_key: None,
            phppilot_binary: "phppilot".to_string(),
            prefer_official_laravel: false,
            with_phpactor: true,
            write_user_settings: true,
            project_only: false,
        };

        let outcome1 = run_setup(&opts, None).unwrap();
        assert!(!needs_setup_prompt(tmp_proj.path()));
        assert!(outcome1.user_settings_changed);
        assert!(outcome1.user_settings_backup.as_ref().unwrap().is_file());
        assert!(outcome1.project_settings_changed);

        let user_raw = fs::read_to_string(&user_settings_path).unwrap();
        assert!(user_raw.contains("// Preserved user header comment"));
        let user_json = parse_jsonc(&user_raw).unwrap();
        for ext in required_exts {
            assert_eq!(
                user_json["auto_install_extensions"][ext],
                json!(true),
                "{name}: expected extension `{ext}` to be enabled"
            );
        }
        for ext in forbidden_exts {
            assert!(
                user_json["auto_install_extensions"].get(ext).is_none(),
                "{name}: extension `{ext}` must not be enabled"
            );
        }

        let proj_raw = fs::read_to_string(tmp_proj.path().join(".zed/settings.json")).unwrap();
        let proj_json = parse_jsonc(&proj_raw).unwrap();
        let php_servers = proj_json["languages"]["PHP"]["language_servers"]
            .as_array()
            .unwrap();
        assert!(php_servers.contains(&json!("intelephense")));
        assert!(php_servers.contains(&json!("phppilot")));
        assert!(
            !(php_servers.contains(&json!("laravel-lsp"))
                && php_servers.contains(&json!("laravel"))),
            "The two Laravel servers must never be enabled together"
        );

        // Second run must report zero changes
        let outcome2 = run_setup(&opts, None).unwrap();
        assert!(!outcome2.user_settings_changed);
        assert!(!outcome2.project_settings_changed);
    }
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

#[test]
fn test_lsp_protocol_end_to_end_yii3_setup_completion_and_definition() {
    let tmp_home = tempdir().unwrap();
    let tmp_proj = tempdir().unwrap();
    copy_dir_recursive(&fixture_dir("yii3"), tmp_proj.path());

    let user_settings_path = tmp_home.path().join(".config/zed/settings.json");
    let root_uri = Url::from_file_path(tmp_proj.path()).unwrap();
    let controller_path = tmp_proj.path().join("src/Controller/SiteController.php");
    let controller_uri = Url::from_file_path(&controller_path).unwrap();
    let controller_text = fs::read_to_string(&controller_path).unwrap();
    let routes_path = tmp_proj.path().join("config/routes.php");
    let routes_uri = Url::from_file_path(&routes_path).unwrap();

    let bin = env!("CARGO_BIN_EXE_phppilot");
    let mut child = Command::new(bin)
        .arg("lsp")
        .env("PHPPILOT_HOME_DIR", tmp_home.path())
        .env("PHPPILOT_USER_SETTINGS_PATH", &user_settings_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("failed to spawn phppilot lsp");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    // 1. Send `initialize`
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

    let init_resp = read_lsp_message(&mut stdout);
    assert_eq!(init_resp["id"], 1);
    assert!(init_resp["result"]["capabilities"]["completionProvider"].is_object());
    assert_eq!(
        init_resp["result"]["capabilities"]["definitionProvider"],
        json!(true)
    );

    // 2. Send `initialized` -> Server must send `window/showMessageRequest` asking once
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "initialized",
            "params": {}
        }),
    );

    // The server first registers for file-change notifications.
    let register_req = read_lsp_message(&mut stdout);
    assert_eq!(register_req["method"], "client/registerCapability");
    assert_eq!(
        register_req["params"]["registrations"][0]["method"],
        "workspace/didChangeWatchedFiles"
    );
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": register_req["id"],
            "result": null
        }),
    );

    let prompt_req = read_lsp_message(&mut stdout);
    assert_eq!(prompt_req["method"], "window/showMessageRequest");
    assert!(
        prompt_req["params"]["message"]
            .as_str()
            .unwrap()
            .contains("Yii3")
    );
    let prompt_id = prompt_req["id"].clone();

    // Reply accepting "Set up"
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": prompt_id,
            "result": {
                "title": "Set up"
            }
        }),
    );

    // Receive confirmation `window/showMessage` notification
    let confirm_msg = read_lsp_message(&mut stdout);
    assert_eq!(confirm_msg["method"], "window/showMessage");
    assert!(tmp_proj.path().join(".zed/settings.json").is_file());
    assert!(tmp_proj.path().join(".zed/phppilot.json").is_file());

    // 3. Send `textDocument/didOpen` for `SiteController.php`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": controller_uri,
                    "languageId": "php",
                    "version": 1,
                    "text": controller_text
                }
            }
        }),
    );

    // 4. Send `textDocument/completion` inside `$urlGenerator->generate('blog/index')`
    // Line 16 (0-based): `        return $urlGenerator->generate('blog/index');`
    // Cursor at column 45 (right after `'blog/`)
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/completion",
            "params": {
                "textDocument": { "uri": controller_uri },
                "position": { "line": 16, "character": 45 }
            }
        }),
    );

    let comp_resp = loop {
        let msg = read_lsp_message(&mut stdout);
        if msg.get("id").and_then(|v| v.as_i64()) == Some(2) {
            break msg;
        }
    };
    assert_eq!(comp_resp["id"], 2);
    let items = comp_resp["result"].as_array().expect("completion array");
    let labels: Vec<&str> = items.iter().filter_map(|i| i["label"].as_str()).collect();
    assert!(labels.contains(&"blog/index"));
    assert!(labels.contains(&"blog/view"));
    assert!(!labels.contains(&"site/index"));

    // 5. Send `textDocument/definition` on `'blog/index'`
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": controller_uri },
                "position": { "line": 16, "character": 45 }
            }
        }),
    );

    let def_resp = loop {
        let msg = read_lsp_message(&mut stdout);
        if msg.get("id").and_then(|v| v.as_i64()) == Some(3) {
            break msg;
        }
    };
    assert_eq!(def_resp["id"], 3);
    assert_eq!(def_resp["result"]["uri"], json!(routes_uri.as_str()));
    assert_eq!(def_resp["result"]["range"]["start"]["line"], json!(18));

    // 6. Clean shutdown
    send_lsp_message(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "shutdown",
            "params": null
        }),
    );
    let _ = read_lsp_message(&mut stdout);
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn test_mcp_protocol_routes_tool_on_yii3_fixture() {
    let bin = env!("CARGO_BIN_EXE_phppilot");
    let yii3_root = fixture_dir("yii3");

    let mut child = Command::new(bin)
        .args(["mcp", "--project"])
        .arg(&yii3_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn phppilot mcp");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        })
    )
    .unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let init_resp: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "phppilot");

    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "routes",
                "arguments": {}
            }
        })
    )
    .unwrap();
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let call_resp: Value = serde_json::from_str(&line).unwrap();
    let text = call_resp["result"]["content"][0]["text"].as_str().unwrap();
    let payload: Value = serde_json::from_str(text).unwrap();
    assert_eq!(payload["total"], 3);
    let routes = payload["items"].as_array().unwrap();
    assert!(
        routes[0]["file"].as_str().unwrap().starts_with("config/"),
        "paths are relative to the project root"
    );
    assert_eq!(routes.len(), 3);
    assert_eq!(routes[0]["name"], "site/index");
    assert_eq!(routes[1]["name"], "blog/index");
    assert_eq!(routes[2]["name"], "blog/view");

    drop(stdin);
    let _ = child.wait();
}
