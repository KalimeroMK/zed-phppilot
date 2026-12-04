//! Running the project's own tools (`vendor/bin/phpstan`, `php artisan`, …)
//! either on the host or inside the project's container.

use crate::debug::guess_compose_container_root;
use crate::framework::detect::{ContainerKind, detect_container};
use crate::tasks::{detect_compose_php_services, wrap_command_for_container};
use std::path::Path;
use std::process::Command;

/// Where the project's tools run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecTarget {
    Host,
    Container(ContainerKind),
}

fn host_has(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

/// `PHPPILOT_EXEC=host|container` decides. Without it the host is used when it
/// has `php`, and the container (Sail, DDEV, Lando, Docker Compose) when it
/// does not, which is the usual shape of a project that only runs in Docker.
pub fn exec_target(root: &Path) -> ExecTarget {
    resolve_exec_target(
        std::env::var("PHPPILOT_EXEC").ok().as_deref(),
        detect_container(root),
        host_has("php"),
    )
}

pub fn resolve_exec_target(
    requested: Option<&str>,
    container: Option<ContainerKind>,
    host_has_php: bool,
) -> ExecTarget {
    match (requested.map(str::trim), container) {
        (Some("host"), _) | (_, None) => ExecTarget::Host,
        (Some("container"), Some(kind)) => ExecTarget::Container(kind),
        (_, Some(kind)) if !host_has_php => ExecTarget::Container(kind),
        _ => ExecTarget::Host,
    }
}

/// The program and arguments that run `raw_cmd raw_args` on `target`.
pub fn wrapped_argv(
    root: &Path,
    target: ExecTarget,
    raw_cmd: &str,
    raw_args: &[&str],
) -> (String, Vec<String>) {
    let ExecTarget::Container(kind) = target else {
        return (
            raw_cmd.to_string(),
            raw_args.iter().map(|s| (*s).to_string()).collect(),
        );
    };
    let services = detect_compose_php_services(root);
    let (program, mut args) = wrap_command_for_container(
        Some(kind),
        services.first().map(String::as_str),
        raw_cmd,
        raw_args,
    );
    // No terminal is attached here; `docker compose exec` allocates a TTY
    // unless told not to, and fails without one.
    if kind == ContainerKind::DockerCompose
        && let Some(pos) = args.iter().position(|a| a == "exec")
    {
        args.insert(pos + 1, "-T".to_string());
    }
    (program, args)
}

/// A `Command` for one of the project's tools, run from the project root.
pub fn project_command(root: &Path, raw_cmd: &str, raw_args: &[&str]) -> Command {
    let (program, args) = wrapped_argv(root, exec_target(root), raw_cmd, raw_args);
    let mut cmd = Command::new(program);
    cmd.current_dir(root).args(args);
    cmd
}

/// The directory the project is mounted at inside the container. Tools that
/// run there report paths under it.
pub fn container_project_root(root: &Path, kind: ContainerKind) -> String {
    match kind {
        ContainerKind::Sail | ContainerKind::Ddev => "/var/www/html".to_string(),
        ContainerKind::Lando => "/app".to_string(),
        ContainerKind::DockerCompose => guess_compose_container_root(root),
    }
}
