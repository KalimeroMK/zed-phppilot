//! MCP tools that run a test or read the application log.

use crate::exec::project_command;
use crate::framework::detect::{TestRunner, detect_test_runner};
use crate::quality::{run_with_timeout, tool_timeout};
use serde::Serialize;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct TestRunReport {
    pub runner: String,
    pub command: String,
    pub passed: bool,
    pub exit_code: Option<i32>,
    /// The runner's result lines (`OK (3 tests, 7 assertions)`, `Tests: 3, Failures: 1`).
    pub summary: Vec<String>,
    /// The end of the runner's output, where failures are reported.
    pub output_tail: String,
}

const OUTPUT_TAIL_BYTES: usize = 6000;

fn tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &text[start..])
}

/// The argv for one test run. `path` is a file or directory relative to the
/// project root; `filter` is a test method or description.
pub fn test_command(
    runner: TestRunner,
    path: Option<&str>,
    filter: Option<&str>,
) -> (&'static str, Vec<String>) {
    let mut args: Vec<String> = Vec::new();
    match runner {
        TestRunner::Codeception => {
            args.push("run".into());
            match (path, filter) {
                (Some(p), Some(f)) => args.push(format!("{p}:{f}")),
                (Some(p), None) => args.push(p.to_string()),
                (None, Some(f)) => args.extend(["--filter".to_string(), f.to_string()]),
                (None, None) => {}
            }
            args.extend(["--no-colors".to_string(), "--no-interaction".to_string()]);
            ("./vendor/bin/codecept", args)
        }
        TestRunner::Pest | TestRunner::PhpUnit => {
            if let Some(p) = path {
                args.push(p.to_string());
            }
            if let Some(f) = filter {
                args.extend(["--filter".to_string(), f.to_string()]);
            }
            args.push("--colors=never".to_string());
            let bin = if runner == TestRunner::Pest {
                "./vendor/bin/pest"
            } else {
                "./vendor/bin/phpunit"
            };
            (bin, args)
        }
    }
}

fn is_result_line(line: &str) -> bool {
    let l = line.trim();
    l.starts_with("OK (")
        || l.starts_with("OK, but")
        || l.starts_with("Tests:")
        || l.starts_with("FAILURES!")
        || l.starts_with("ERRORS!")
        || l.starts_with("No tests executed")
}

pub fn run_tests(
    root: &Path,
    path: Option<&str>,
    filter: Option<&str>,
) -> Result<TestRunReport, String> {
    let runner = detect_test_runner(root)
        .ok_or_else(|| "no test runner found (vendor/bin/pest, phpunit or codecept)".to_string())?;
    let (bin, args) = test_command(runner, path, filter);
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run_with_timeout(project_command(root, bin, &arg_refs), tool_timeout())?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(TestRunReport {
        runner: format!("{runner:?}").to_ascii_lowercase(),
        command: format!("{bin} {}", args.join(" ")),
        passed: output.status.success(),
        exit_code: output.status.code(),
        summary: text
            .lines()
            .filter(|l| is_result_line(l))
            .map(|l| l.trim().to_string())
            .collect(),
        output_tail: tail(&text, OUTPUT_TAIL_BYTES),
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct LogReport {
    pub file: PathBuf,
    pub size_bytes: u64,
    /// Other log files that could be read with the `file` argument.
    pub other_files: Vec<PathBuf>,
    pub lines: Vec<String>,
}

/// Where each framework writes its application log.
const LOG_DIRS: [&str; 5] = [
    "var/log",
    "storage/logs",
    "runtime/logs",
    "runtime",
    "app/runtime/logs",
];
const LOG_READ_BYTES: u64 = 400_000;

fn log_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for dir in LOG_DIRS {
        let Ok(read) = fs::read_dir(root.join(dir)) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("log")
                && let Ok(meta) = entry.metadata()
                && meta.is_file()
                && meta.len() > 0
            {
                files.push((meta.modified().unwrap_or(std::time::UNIX_EPOCH), path));
            }
        }
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files.into_iter().map(|(_, p)| p).collect()
}

/// The last `max_lines` lines of the newest application log, or of `file`
/// (a name or project-relative path). `contains` keeps only matching lines,
/// e.g. `ERROR` or `CRITICAL`.
pub fn read_log(
    root: &Path,
    file: Option<&str>,
    contains: Option<&str>,
    max_lines: usize,
) -> Result<LogReport, String> {
    let files = log_files(root);
    let chosen = match file {
        Some(wanted) => files
            .iter()
            .find(|p| p.ends_with(wanted) || p.file_name().and_then(|n| n.to_str()) == Some(wanted))
            .cloned()
            .ok_or_else(|| format!("no log file matching '{wanted}'"))?,
        None => files
            .first()
            .cloned()
            .ok_or_else(|| format!("no .log file found in {}", LOG_DIRS.join(", ")))?,
    };

    let mut handle = fs::File::open(&chosen).map_err(|e| e.to_string())?;
    let size = handle.metadata().map_err(|e| e.to_string())?.len();
    // A log can be gigabytes; only its end is read.
    handle
        .seek(SeekFrom::Start(size.saturating_sub(LOG_READ_BYTES)))
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    handle.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes);

    let needle = contains.map(str::to_ascii_lowercase);
    let mut lines: Vec<String> = text
        .lines()
        // The first line is usually cut in half by the seek.
        .skip(usize::from(size > LOG_READ_BYTES))
        .filter(|l| !l.trim().is_empty())
        .filter(|l| {
            needle
                .as_ref()
                .is_none_or(|n| l.to_ascii_lowercase().contains(n))
        })
        .map(|l| tail(l, 2000))
        .collect();
    let keep = max_lines.clamp(1, 400);
    if lines.len() > keep {
        lines.drain(..(lines.len() - keep));
    }
    Ok(LogReport {
        file: chosen.clone(),
        size_bytes: size,
        other_files: files
            .into_iter()
            .filter(|p| p != &chosen)
            .take(10)
            .collect(),
        lines,
    })
}
