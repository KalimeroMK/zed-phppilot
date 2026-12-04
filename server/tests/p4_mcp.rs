use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn fixture_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn call_mcp_tool(
    stdin: &mut impl Write,
    stdout: &mut impl BufRead,
    id: i64,
    name: &str,
    args: Value,
) -> Value {
    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": args
            }
        })
    )
    .unwrap();
    stdin.flush().unwrap();

    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let resp: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(resp["id"], json!(id));
    let text = resp["result"]["content"][0]["text"]
        .as_str()
        .expect("MCP tool response text");
    serde_json::from_str(text).expect("MCP tool response JSON payload")
}

#[test]
fn test_g5_mcp_all_eight_tools_across_all_fixtures() {
    let bin = env!("CARGO_BIN_EXE_phppilot");

    // 1. Test tools/list and Laravel static fallback (`routes`, `schema`, `models`, `module`, `config`, `commands`, `quality`, `branch_review`)
    {
        let mut child = Command::new(bin)
            .args(["mcp", "--project"])
            .arg(fixture_dir("laravel"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());

        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list",
                "params": {}
            })
        )
        .unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let list_resp: Value = serde_json::from_str(&line).unwrap();
        let tools = list_resp["result"]["tools"].as_array().unwrap();
        let tool_names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(
            tool_names,
            vec![
                "routes",
                "schema",
                "models",
                "module",
                "config",
                "commands",
                "quality",
                "services",
                "tests",
                "logs",
                "branch_review"
            ]
        );

        let routes = call_mcp_tool(&mut stdin, &mut stdout, 2, "routes", json!({}));
        assert_eq!(routes["items"][0]["name"], json!("orders.index"));
        assert_eq!(routes["items"][0]["path"], json!("/orders"));

        let schema = call_mcp_tool(&mut stdin, &mut stdout, 3, "schema", json!({}));
        let order_cols = schema["tables"]["orders"]
            .as_array()
            .expect("orders table columns");
        let col_names: Vec<&str> = order_cols
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        assert!(col_names.contains(&"id"));
        assert!(col_names.contains(&"number"));
        assert!(col_names.contains(&"total"));
        assert!(col_names.contains(&"created_at"));

        let models = call_mcp_tool(&mut stdin, &mut stdout, 4, "models", json!({}));
        assert_eq!(models["items"][0]["class_name"], json!("Order"));
        assert_eq!(models["items"][0]["relations"][0]["name"], json!("items"));

        let module = call_mcp_tool(
            &mut stdin,
            &mut stdout,
            5,
            "module",
            json!({"name": "order"}),
        );
        assert!(!module["models"].as_array().unwrap().is_empty());
        assert!(!module["routes"].as_array().unwrap().is_empty());

        let config = call_mcp_tool(
            &mut stdin,
            &mut stdout,
            6,
            "config",
            json!({"key": "app.name"}),
        );
        assert_eq!(config["items"][0]["key"], json!("app.name"));

        let commands = call_mcp_tool(&mut stdin, &mut stdout, 7, "commands", json!({}));
        assert_eq!(commands["items"][0]["name"], json!("orders:sync"));

        let quality = call_mcp_tool(&mut stdin, &mut stdout, 8, "quality", json!({}));
        assert!(quality["skipped"].is_array());

        let review = call_mcp_tool(&mut stdin, &mut stdout, 9, "branch_review", json!({}));
        assert!(review["base_ref"].is_string());

        drop(stdin);
        let _ = child.wait();
    }

    // 2. Test Symfony fixture (`routes`, `schema`, `models`, `config`, `commands`)
    {
        let mut child = Command::new(bin)
            .args(["mcp", "--project"])
            .arg(fixture_dir("symfony"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());

        let routes = call_mcp_tool(&mut stdin, &mut stdout, 10, "routes", json!({}));
        let rnames: Vec<&str> = routes["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["name"].as_str())
            .collect();
        assert!(rnames.contains(&"blog_list"));
        assert!(rnames.contains(&"yaml_home"));

        let schema = call_mcp_tool(&mut stdin, &mut stdout, 11, "schema", json!({}));
        assert!(schema["tables"]["articles"].is_array());

        let models = call_mcp_tool(&mut stdin, &mut stdout, 12, "models", json!({}));
        assert_eq!(models["items"][0]["class_name"], json!("Article"));
        assert_eq!(
            models["items"][0]["relations"][0]["name"],
            json!("category")
        );

        let config = call_mcp_tool(
            &mut stdin,
            &mut stdout,
            13,
            "config",
            json!({"key": "admin_email"}),
        );
        assert_eq!(config["items"][0]["key"], json!("app.admin_email"));

        let commands = call_mcp_tool(&mut stdin, &mut stdout, 14, "commands", json!({}));
        assert_eq!(commands["items"][0]["name"], json!("app:sync-users"));

        drop(stdin);
        let _ = child.wait();
    }

    // 3. Test Yii2 and Yii3 fixtures (`routes`, `schema`, `models`, `module`)
    for (fx, expected_model, expected_slice) in [("yii2", "User", "user"), ("yii3", "Post", "blog")]
    {
        let mut child = Command::new(bin)
            .args(["mcp", "--project"])
            .arg(fixture_dir(fx))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());

        let routes = call_mcp_tool(&mut stdin, &mut stdout, 20, "routes", json!({}));
        assert!(!routes["items"].as_array().unwrap().is_empty());

        let schema = call_mcp_tool(&mut stdin, &mut stdout, 21, "schema", json!({}));
        assert!(!schema["tables"].as_object().unwrap().is_empty());

        let models = call_mcp_tool(&mut stdin, &mut stdout, 22, "models", json!({}));
        assert_eq!(models["items"][0]["class_name"], json!(expected_model));

        let module = call_mcp_tool(
            &mut stdin,
            &mut stdout,
            23,
            "module",
            json!({"name": expected_slice}),
        );
        assert_eq!(module["module"], json!(expected_slice));

        drop(stdin);
        let _ = child.wait();
    }
}
