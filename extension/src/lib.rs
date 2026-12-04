use std::fs;
use zed_extension_api::settings::{ContextServerSettings, LspSettings};
use zed_extension_api::{
    self as zed, Architecture, ContextServerId, DownloadedFileType, GithubReleaseOptions,
    LanguageServerId, LanguageServerInstallationStatus, Os, Project, Result, Worktree, serde_json,
};

const GITHUB_REPO: &str = "KalimeroMK/zed-phppilot";

pub struct PhpPilotExtension {
    cached_binary_path: Option<String>,
}

impl PhpPilotExtension {
    pub const LANGUAGE_SERVER_ID: &'static str = "phppilot";
    pub const CONTEXT_SERVER_ID: &'static str = "phppilot";
    pub const INTELEPHENSE_ID: &'static str = "intelephense";

    fn platform_asset_name(
        os: Os,
        arch: Architecture,
    ) -> Result<(String, DownloadedFileType, &'static str)> {
        let (os_str, file_type, bin_name) = match os {
            Os::Mac => ("apple-darwin", DownloadedFileType::GzipTar, "phppilot"),
            // Statically linked musl build: a remote host can run an older glibc
            // than the machine the release was built on.
            Os::Linux => (
                "unknown-linux-musl",
                DownloadedFileType::GzipTar,
                "phppilot",
            ),
            Os::Windows => ("pc-windows-msvc", DownloadedFileType::Zip, "phppilot.exe"),
        };
        let arch_str = match arch {
            Architecture::Aarch64 => "aarch64",
            Architecture::X8664 => "x86_64",
            Architecture::X86 => return Err("32-bit x86 is not supported by phppilot".to_string()),
        };
        let ext = match file_type {
            DownloadedFileType::GzipTar => "tar.gz",
            DownloadedFileType::Zip => "zip",
            _ => "tar.gz",
        };
        Ok((
            format!("phppilot-{arch_str}-{os_str}.{ext}"),
            file_type,
            bin_name,
        ))
    }

    fn resolve_binary_path(
        &mut self,
        language_server_id: Option<&LanguageServerId>,
        worktree: Option<&Worktree>,
    ) -> Result<String> {
        if let Some(worktree) = worktree {
            if let Ok(lsp_settings) = LspSettings::for_worktree(Self::LANGUAGE_SERVER_ID, worktree)
                && let Some(binary) = lsp_settings.binary
                && let Some(path) = binary.path
            {
                return Ok(path);
            }
            if let Some(path) = worktree.which("phppilot") {
                return Ok(path);
            }
        }

        if let Some(path) = &self.cached_binary_path
            && fs::metadata(path).is_ok_and(|stat| stat.is_file())
        {
            return Ok(path.clone());
        }

        if let Some(id) = language_server_id {
            zed::set_language_server_installation_status(
                id,
                &LanguageServerInstallationStatus::CheckingForUpdate,
            );
        }

        let (os, arch) = zed::current_platform();
        let (asset_name, file_type, bin_name) = Self::platform_asset_name(os, arch)?;

        let release = zed::latest_github_release(
            GITHUB_REPO,
            GithubReleaseOptions {
                require_assets: true,
                pre_release: false,
            },
        )?;

        let asset = release
            .assets
            .iter()
            .find(|a| a.name == asset_name)
            .ok_or_else(|| format!("no asset found matching {asset_name:?}"))?;

        let version_dir = format!("phppilot-{}", release.version);
        let binary_path = format!("{version_dir}/{bin_name}");

        if !fs::metadata(&binary_path).is_ok_and(|stat| stat.is_file()) {
            if let Some(id) = language_server_id {
                zed::set_language_server_installation_status(
                    id,
                    &LanguageServerInstallationStatus::Downloading,
                );
            }

            zed::download_file(&asset.download_url, &version_dir, file_type)
                .map_err(|e| format!("failed to download {asset_name}: {e}"))?;
            zed::make_file_executable(&binary_path)?;

            if let Ok(entries) = fs::read_dir(".") {
                for entry in entries.flatten() {
                    if entry.file_name().to_str() != Some(&version_dir) {
                        fs::remove_dir_all(entry.path()).ok();
                    }
                }
            }
        }

        self.cached_binary_path = Some(binary_path.clone());
        Ok(binary_path)
    }

    pub fn is_valid_intelephense_key(candidate: &str) -> bool {
        let trimmed = candidate.trim();
        let len = trimmed.len();
        (10..=64).contains(&len)
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            && trimmed.bytes().any(|b| b.is_ascii_alphanumeric())
    }

    fn detect_intelephense_key(worktree: &Worktree) -> Option<String> {
        if let Ok(lsp_settings) = LspSettings::for_worktree(Self::LANGUAGE_SERVER_ID, worktree) {
            for container in [lsp_settings.initialization_options, lsp_settings.settings]
                .into_iter()
                .flatten()
            {
                for key_name in ["intelephense_licence_key", "licenceKey", "licenseKey"] {
                    if let Some(val) = container.get(key_name).and_then(|v| v.as_str())
                        && Self::is_valid_intelephense_key(val)
                    {
                        return Some(val.trim().to_string());
                    }
                }
            }
        }

        let env_vars = worktree.shell_env();
        for (k, v) in &env_vars {
            if (k == "INTELEPHENSE_LICENCE_KEY" || k == "INTELEPHENSE_LICENSE_KEY")
                && Self::is_valid_intelephense_key(v)
            {
                return Some(v.trim().to_string());
            }
        }

        let home = env_vars
            .iter()
            .find_map(|(k, v)| (k == "HOME" || k == "USERPROFILE").then_some(v.as_str()));

        if let Some(home_dir) = home {
            for rel in [
                "intelephense/licence.txt",
                "intelephense/license.txt",
                ".config/intelephense/licence.txt",
                ".config/intelephense/license.txt",
            ] {
                let candidate_path = format!("{}/{rel}", home_dir.trim_end_matches('/'));
                if let Ok(content) = fs::read_to_string(&candidate_path)
                    && Self::is_valid_intelephense_key(&content)
                {
                    return Some(content.trim().to_string());
                }
            }
        }

        None
    }
}

impl zed::Extension for PhpPilotExtension {
    fn new() -> Self {
        Self {
            cached_binary_path: None,
        }
    }

    fn language_server_command(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> Result<zed::Command> {
        if language_server_id.as_ref() != Self::LANGUAGE_SERVER_ID {
            return Err(format!("unknown language server: {language_server_id}"));
        }

        let binary_path = self.resolve_binary_path(Some(language_server_id), Some(worktree))?;
        let args = LspSettings::for_worktree(Self::LANGUAGE_SERVER_ID, worktree)
            .ok()
            .and_then(|s| s.binary)
            .and_then(|b| b.arguments)
            .unwrap_or_else(|| vec!["lsp".to_string()]);

        Ok(zed::Command {
            command: binary_path,
            args,
            env: worktree.shell_env(),
        })
    }

    fn language_server_initialization_options(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> Result<Option<serde_json::Value>> {
        if language_server_id.as_ref() != Self::LANGUAGE_SERVER_ID {
            return Ok(None);
        }
        Ok(
            LspSettings::for_worktree(Self::LANGUAGE_SERVER_ID, worktree)
                .ok()
                .and_then(|s| s.initialization_options),
        )
    }

    fn language_server_workspace_configuration(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> Result<Option<serde_json::Value>> {
        if language_server_id.as_ref() != Self::LANGUAGE_SERVER_ID {
            return Ok(None);
        }
        Ok(
            LspSettings::for_worktree(Self::LANGUAGE_SERVER_ID, worktree)
                .ok()
                .and_then(|s| s.settings),
        )
    }

    fn language_server_additional_initialization_options(
        &mut self,
        _language_server_id: &LanguageServerId,
        target_language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> Result<Option<serde_json::Value>> {
        if target_language_server_id.as_ref() == Self::INTELEPHENSE_ID
            && let Some(key) = Self::detect_intelephense_key(worktree)
        {
            return Ok(Some(serde_json::json!({
                "licenceKey": key
            })));
        }
        Ok(None)
    }

    fn context_server_command(
        &mut self,
        context_server_id: &ContextServerId,
        project: &Project,
    ) -> Result<zed::Command> {
        if context_server_id.as_ref() != Self::CONTEXT_SERVER_ID {
            return Err(format!("unknown context server: {context_server_id}"));
        }

        // `context_servers.phppilot.command` in the settings wins, the same
        // way `lsp.phppilot.binary` does for the language server. A project
        // has no worktree handle here, so `PATH` cannot be searched.
        let configured = ContextServerSettings::for_project(Self::CONTEXT_SERVER_ID, project)
            .ok()
            .and_then(|s| s.command);
        if let Some(command) = configured
            && let Some(path) = command.path
        {
            return Ok(zed::Command {
                command: path,
                args: command.arguments.unwrap_or_else(|| vec!["mcp".to_string()]),
                env: command.env.unwrap_or_default().into_iter().collect(),
            });
        }

        let binary_path = self.resolve_binary_path(None, None)?;
        Ok(zed::Command {
            command: binary_path,
            args: vec!["mcp".to_string()],
            env: Default::default(),
        })
    }
}

zed::register_extension!(PhpPilotExtension);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_intelephense_key_validation() {
        assert!(PhpPilotExtension::is_valid_intelephense_key(
            "ABC123DEF456GHI"
        ));
        assert!(PhpPilotExtension::is_valid_intelephense_key(
            "  A1B2-C3D4-E5F6  \n"
        ));
        assert!(!PhpPilotExtension::is_valid_intelephense_key(""));
        assert!(!PhpPilotExtension::is_valid_intelephense_key("short"));
        assert!(!PhpPilotExtension::is_valid_intelephense_key(
            "invalid key with spaces"
        ));
        assert!(!PhpPilotExtension::is_valid_intelephense_key("----------"));
    }

    #[test]
    fn test_platform_asset_names() {
        let (name, kind, bin) =
            PhpPilotExtension::platform_asset_name(Os::Mac, Architecture::Aarch64).unwrap();
        assert_eq!(name, "phppilot-aarch64-apple-darwin.tar.gz");
        assert!(matches!(kind, DownloadedFileType::GzipTar));
        assert_eq!(bin, "phppilot");

        let (name, kind, bin) =
            PhpPilotExtension::platform_asset_name(Os::Linux, Architecture::X8664).unwrap();
        assert_eq!(name, "phppilot-x86_64-unknown-linux-musl.tar.gz");
        assert!(matches!(kind, DownloadedFileType::GzipTar));
        assert_eq!(bin, "phppilot");

        let (name, kind, bin) =
            PhpPilotExtension::platform_asset_name(Os::Windows, Architecture::X8664).unwrap();
        assert_eq!(name, "phppilot-x86_64-pc-windows-msvc.zip");
        assert!(matches!(kind, DownloadedFileType::Zip));
        assert_eq!(bin, "phppilot.exe");
    }
}
