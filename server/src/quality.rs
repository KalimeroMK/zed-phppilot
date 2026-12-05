use crate::exec::project_command;
use crate::framework::detect::detect_quality_tools;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyleFinding {
    pub file: String,
    pub fixers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisFinding {
    pub file: String,
    pub line: Option<u32>,
    pub message: String,
    pub identifier: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityReport {
    pub pint: Vec<StyleFinding>,
    pub php_cs_fixer: Vec<StyleFinding>,
    pub phpstan: Vec<AnalysisFinding>,
    pub psalm: Vec<AnalysisFinding>,
    pub phpcs: Vec<AnalysisFinding>,
    pub skipped: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchReviewReport {
    pub base_ref: String,
    pub changed_files: Vec<String>,
    pub changed_php_files: Vec<String>,
    pub diff_stat: String,
    pub quality: QualityReport,
}

pub fn extract_json_payload(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut candidates = Vec::new();
    if let Some(pos) = trimmed.find('[') {
        candidates.push((pos, '[', ']'));
    }
    if let Some(pos) = trimmed.find('{') {
        candidates.push((pos, '{', '}'));
    }
    candidates.sort_by_key(|(pos, _, _)| *pos);

    for (start, _opener, closer) in candidates {
        if let Some(end) = trimmed.rfind(closer)
            && end > start
            && let Ok(val) = serde_json::from_str::<Value>(&trimmed[start..=end])
        {
            return Some(val);
        }
    }
    None
}

pub fn parse_pint_output(out: &str) -> Vec<StyleFinding> {
    let Some(payload) = extract_json_payload(out) else {
        return Vec::new();
    };
    let Some(files) = payload.get("files").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    for item in files {
        if let Some(path_str) = item.as_str() {
            findings.push(StyleFinding {
                file: path_str.to_string(),
                fixers: Vec::new(),
            });
            continue;
        }
        let name = item
            .get("path")
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str());
        if let Some(file_name) = name {
            let fixers = item
                .get("fixers")
                .or_else(|| item.get("appliedFixers"))
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            findings.push(StyleFinding {
                file: file_name.to_string(),
                fixers,
            });
        }
    }
    findings
}

pub fn parse_phpstan_output(out: &str) -> Vec<AnalysisFinding> {
    let Some(payload) = extract_json_payload(out) else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    if let Some(files) = payload.get("files").and_then(|v| v.as_object()) {
        for (file_path, body) in files {
            if let Some(messages) = body.get("messages").and_then(|v| v.as_array()) {
                for m in messages {
                    findings.push(AnalysisFinding {
                        file: file_path.clone(),
                        line: m.get("line").and_then(|v| v.as_u64()).map(|n| n as u32),
                        message: m
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        identifier: m
                            .get("identifier")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                }
            }
        }
    }
    if let Some(errors) = payload.get("errors").and_then(|v| v.as_array()) {
        for err in errors {
            if let Some(msg) = err.as_str() {
                findings.push(AnalysisFinding {
                    file: String::new(),
                    line: None,
                    message: msg.to_string(),
                    identifier: String::new(),
                });
            }
        }
    }
    findings
}

pub fn parse_psalm_output(out: &str) -> Vec<AnalysisFinding> {
    let Some(payload) = extract_json_payload(out) else {
        return Vec::new();
    };
    let Some(arr) = payload.as_array() else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    for item in arr {
        if let Some(sev) = item.get("severity").and_then(|v| v.as_str())
            && sev != "error"
        {
            continue;
        }
        let file = item
            .get("file_name")
            .or_else(|| item.get("file_path"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let line = item
            .get("line_from")
            .and_then(|v| v.as_u64())
            .map(|n| n as u32);
        let message = item
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let identifier = item
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        findings.push(AnalysisFinding {
            file,
            line,
            message,
            identifier,
        });
    }
    findings
}

pub fn parse_phpcs_output(out: &str) -> Vec<AnalysisFinding> {
    let Some(payload) = extract_json_payload(out) else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    if let Some(files) = payload.get("files").and_then(|v| v.as_object()) {
        for (file_path, body) in files {
            if let Some(messages) = body.get("messages").and_then(|v| v.as_array()) {
                for m in messages {
                    findings.push(AnalysisFinding {
                        file: file_path.clone(),
                        line: m.get("line").and_then(|v| v.as_u64()).map(|n| n as u32),
                        message: m
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        identifier: m
                            .get("source")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                }
            }
        }
    }
    findings
}

/// How long an external project tool may run before it is killed. A whole
/// project PHPStan run can take minutes, and the MCP server answers one
/// request at a time, so a hung tool would block every later call.
pub fn tool_timeout() -> Duration {
    std::env::var("PHPPILOT_TOOL_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(300))
}

/// Runs a command to completion, killing it when it exceeds `timeout`.
pub fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Result<Output, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    // Drain both pipes on their own threads so a chatty tool cannot fill a
    // pipe buffer and stall while we wait for it.
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let started = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {}s", timeout.as_secs()));
            }
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    };

    Ok(Output {
        status,
        stdout: out_thread.join().unwrap_or_default(),
        stderr: err_thread.join().unwrap_or_default(),
    })
}

fn run_vendor_tool(
    root: &Path,
    bin_name: &str,
    args: &[&str],
    extra_paths: &[String],
) -> Result<String, String> {
    run_vendor_tool_within(root, bin_name, args, extra_paths, tool_timeout())
}

fn run_vendor_tool_within(
    root: &Path,
    bin_name: &str,
    args: &[&str],
    extra_paths: &[String],
    timeout: Duration,
) -> Result<String, String> {
    let local_bin = root.join("vendor").join("bin").join(bin_name);
    if !local_bin.is_file() {
        return Err(format!("vendor/bin/{bin_name} not installed"));
    }
    let relative_bin = format!("./vendor/bin/{bin_name}");
    let mut all_args: Vec<&str> = args.to_vec();
    all_args.extend(extra_paths.iter().map(String::as_str));
    let cmd = project_command(root, &relative_bin, &all_args);
    let output = run_with_timeout(cmd, timeout)?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if stdout.trim().is_empty() && !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        return Err(stderr.trim().to_string());
    }
    Ok(stdout)
}

/// How long PHPStan may take on the one file the editor just saved.
const EDITOR_PHPSTAN_TIMEOUT: Duration = Duration::from_secs(120);

/// Whether the project has PHPStan configured and installed.
pub fn phpstan_available(root: &Path) -> bool {
    detect_quality_tools(root).phpstan && root.join("vendor/bin/phpstan").is_file()
}

/// PHPStan's findings for one file, given relative to the project root. The
/// run uses the project's own configuration and result cache, on the host or
/// in the container like every other project tool.
pub fn run_phpstan_on_file(root: &Path, rel_path: &str) -> Result<Vec<AnalysisFinding>, String> {
    let out = run_vendor_tool_within(
        root,
        "phpstan",
        &[
            "analyse",
            "--error-format=json",
            "--no-progress",
            "--memory-limit=1G",
        ],
        &[rel_path.to_string()],
        EDITOR_PHPSTAN_TIMEOUT.min(tool_timeout()),
    )?;
    if extract_json_payload(&out).is_none() {
        return Err(out.trim().lines().last().unwrap_or("no output").to_string());
    }
    Ok(findings_for_file(parse_phpstan_output(&out), rel_path))
}

/// Keeps the findings that belong to `rel_path`. PHPStan reports absolute
/// paths, which are container paths when it ran there, and marks a trait
/// analysed through a class as `Trait.php (in context of class X)`.
pub fn findings_for_file(findings: Vec<AnalysisFinding>, rel_path: &str) -> Vec<AnalysisFinding> {
    let rel = rel_path.replace('\\', "/");
    findings
        .into_iter()
        .filter(|f| {
            let file = f.file.split(" (in context of").next().unwrap_or("");
            let file = file.replace('\\', "/");
            file == rel || file.ends_with(&format!("/{rel}"))
        })
        .collect()
}

pub fn run_quality_checks(root: &Path, paths: &[String]) -> QualityReport {
    run_selected_quality_checks(root, paths, None)
}

/// `only` restricts the run to the named tools (`pint`, `php-cs-fixer`,
/// `phpstan`, `psalm`, `phpcs`); `None` runs every tool the project configures.
pub fn run_selected_quality_checks(
    root: &Path,
    paths: &[String],
    only: Option<&[String]>,
) -> QualityReport {
    let mut tools = detect_quality_tools(root);
    if let Some(only) = only {
        let wanted = |name: &str| only.iter().any(|t| t.eq_ignore_ascii_case(name));
        tools.pint &= wanted("pint");
        tools.php_cs_fixer &= wanted("php-cs-fixer") || wanted("php_cs_fixer");
        tools.phpstan &= wanted("phpstan");
        tools.psalm &= wanted("psalm");
        tools.phpcs &= wanted("phpcs");
    }
    let mut report = QualityReport::default();

    if tools.pint {
        match run_vendor_tool(root, "pint", &["--test", "--format=json"], paths) {
            Ok(out) => report.pint = parse_pint_output(&out),
            Err(reason) => report.skipped.push(format!("pint ({reason})")),
        }
    } else if tools.php_cs_fixer {
        match run_vendor_tool(
            root,
            "php-cs-fixer",
            &[
                "fix",
                "--dry-run",
                "--format=json",
                "--using-cache=no",
                "-v",
            ],
            paths,
        ) {
            Ok(out) => report.php_cs_fixer = parse_pint_output(&out),
            Err(reason) => report.skipped.push(format!("php-cs-fixer ({reason})")),
        }
    } else {
        report
            .skipped
            .push("pint/php-cs-fixer (not configured)".to_string());
    }

    if tools.phpstan {
        match run_vendor_tool(
            root,
            "phpstan",
            &[
                "analyse",
                "--error-format=json",
                "--no-progress",
                "--memory-limit=512M",
            ],
            paths,
        ) {
            Ok(out) => report.phpstan = parse_phpstan_output(&out),
            Err(reason) => report.skipped.push(format!("phpstan ({reason})")),
        }
    } else {
        report.skipped.push("phpstan (no phpstan.neon)".to_string());
    }

    if tools.psalm {
        match run_vendor_tool(
            root,
            "psalm",
            &["--output-format=json", "--no-progress"],
            paths,
        ) {
            Ok(out) => report.psalm = parse_psalm_output(&out),
            Err(reason) => report.skipped.push(format!("psalm ({reason})")),
        }
    }

    if tools.phpcs {
        match run_vendor_tool(root, "phpcs", &["--report=json"], paths) {
            Ok(out) => report.phpcs = parse_phpcs_output(&out),
            Err(reason) => report.skipped.push(format!("phpcs ({reason})")),
        }
    }

    report
}

pub fn run_branch_review(root: &Path, base_branch: Option<&str>) -> BranchReviewReport {
    let requested_base = base_branch.unwrap_or("main");
    let mut effective_base = requested_base.to_string();

    // Verify if requested_base exists in git; otherwise fall back to HEAD
    let check_ref = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--verify", requested_base])
        .output();
    if !check_ref.is_ok_and(|o| o.status.success()) {
        effective_base = "HEAD".to_string();
    }

    let names_out = Command::new("git")
        .current_dir(root)
        .args(["diff", "--name-only", &effective_base])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    let mut changed_files: Vec<String> = names_out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    if changed_files.is_empty() {
        let status_out = Command::new("git")
            .current_dir(root)
            .args(["status", "--porcelain"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        for line in status_out.lines() {
            if line.len() > 3 {
                let file = line[3..].trim().to_string();
                if !file.is_empty() && !changed_files.contains(&file) {
                    changed_files.push(file);
                }
            }
        }
    }

    let diff_stat = Command::new("git")
        .current_dir(root)
        .args(["diff", "--stat", &effective_base])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    let changed_php_files: Vec<String> = changed_files
        .iter()
        .filter(|f| f.ends_with(".php"))
        .cloned()
        .collect();

    let quality = run_quality_checks(root, &changed_php_files);

    BranchReviewReport {
        base_ref: effective_base,
        changed_files,
        changed_php_files,
        diff_stat,
        quality,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_phpstan_psalm_and_pint_with_banners() {
        let phpstan_raw = r#"Note: Using configuration file /app/phpstan.neon.
{"totals":{"errors":0,"file_errors":1},"files":{"/app/src/User.php":{"errors":1,"messages":[{"message":"Call to an undefined method User::foo().","line":42,"ignorable":true,"identifier":"method.notFound"}]}},"errors":[]}
Warning: some trailing notice"#;

        let stan = parse_phpstan_output(phpstan_raw);
        assert_eq!(stan.len(), 1);
        assert_eq!(stan[0].file, "/app/src/User.php");
        assert_eq!(stan[0].line, Some(42));
        assert_eq!(stan[0].identifier, "method.notFound");

        let psalm_raw = r#"[{"severity":"error","line_from":15,"type":"UndefinedVariable","message":"Cannot find referenced variable $bar","file_name":"src/Service.php"}]"#;
        let psalm = parse_psalm_output(psalm_raw);
        assert_eq!(psalm.len(), 1);
        assert_eq!(psalm[0].file, "src/Service.php");
        assert_eq!(psalm[0].line, Some(15));
        assert_eq!(psalm[0].identifier, "UndefinedVariable");

        let pint_raw = r#"{"files":[{"name":"app/Models/User.php","fixers":["ordered_imports"]}]}"#;
        let pint = parse_pint_output(pint_raw);
        assert_eq!(pint.len(), 1);
        assert_eq!(pint[0].file, "app/Models/User.php");
        assert_eq!(pint[0].fixers, vec!["ordered_imports"]);
    }
}
