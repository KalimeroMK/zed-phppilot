//! Formatting a PHP buffer with the project's own formatter, Laravel Pint or
//! PHP-CS-Fixer, on the host or in the project's container.
//!
//! Neither tool formats standard input, so the buffer goes to a temporary
//! file inside the project (the container has to see it, and the tool has to
//! find the project's configuration), under the file's own name: fixers such
//! as `psr_autoloading` compare the class name with the file name.

use crate::exec::project_command;
use crate::framework::detect::detect_quality_tools;
use crate::quality::run_with_timeout;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const FORMAT_TIMEOUT: Duration = Duration::from_secs(30);
/// Holds the temporary copies. Removed again when it is empty.
pub const FORMAT_DIR: &str = ".phppilot-format";

static COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Formatter {
    Pint,
    PhpCsFixer,
}

impl Formatter {
    pub fn name(self) -> &'static str {
        match self {
            Self::Pint => "pint",
            Self::PhpCsFixer => "php-cs-fixer",
        }
    }

    fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::Pint => &[],
            Self::PhpCsFixer => &["fix", "--using-cache=no", "--quiet"],
        }
    }
}

/// The formatter the project uses: Pint when it is installed, PHP-CS-Fixer
/// when the project configures it.
pub fn detect_formatter(root: &Path) -> Option<Formatter> {
    let tools = detect_quality_tools(root);
    let installed = |name: &str| root.join("vendor/bin").join(name).is_file();
    if tools.pint && installed("pint") {
        Some(Formatter::Pint)
    } else if tools.php_cs_fixer && installed("php-cs-fixer") {
        Some(Formatter::PhpCsFixer)
    } else {
        None
    }
}

/// Whether `rel_path` is a file the formatter should touch.
pub fn is_formattable(rel_path: &str) -> bool {
    rel_path.ends_with(".php") && !rel_path.ends_with(".blade.php")
}

struct TempCopy {
    dir: PathBuf,
    file: PathBuf,
    rel: String,
}

impl TempCopy {
    fn create(root: &Path, rel_path: &str, text: &str) -> Result<Self, String> {
        let name = Path::new(rel_path)
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("no file name")?;
        let unique = format!(
            "{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let dir = root.join(FORMAT_DIR).join(&unique);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = dir.join(name);
        fs::write(&file, text).map_err(|e| e.to_string())?;
        Ok(Self {
            dir,
            file,
            rel: format!("{FORMAT_DIR}/{unique}/{name}"),
        })
    }
}

impl Drop for TempCopy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
        // Fails, as it should, while another format is in flight.
        if let Some(parent) = self.dir.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
}

/// The formatted text of `text`, or `None` when the formatter changes nothing.
pub fn format_php(
    root: &Path,
    formatter: Formatter,
    rel_path: &str,
    text: &str,
) -> Result<Option<String>, String> {
    let copy = TempCopy::create(root, rel_path, text)?;
    let bin = format!("./vendor/bin/{}", formatter.name());
    let mut args: Vec<&str> = formatter.arguments().to_vec();
    args.push(&copy.rel);
    let output = run_with_timeout(project_command(root, &bin, &args), FORMAT_TIMEOUT)?;
    let formatted = fs::read_to_string(&copy.file).map_err(|e| e.to_string())?;
    if formatted != text {
        return Ok(Some(formatted));
    }
    // Pint and PHP-CS-Fixer leave a file they cannot parse untouched and say
    // so through the exit code; anything else unchanged is simply clean.
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let reason = stderr
            .lines()
            .chain(stdout.lines())
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("the formatter failed");
        return Err(reason.to_string());
    }
    Ok(None)
}
