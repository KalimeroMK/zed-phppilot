use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PhpFramework {
    Laravel,
    Symfony,
    Yii3,
    Yii2,
}

impl PhpFramework {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Laravel => "laravel",
            Self::Symfony => "symfony",
            Self::Yii3 => "yii3",
            Self::Yii2 => "yii2",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Laravel => "Laravel",
            Self::Symfony => "Symfony",
            Self::Yii3 => "Yii3",
            Self::Yii2 => "Yii2",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestRunner {
    Pest,
    PhpUnit,
    Codeception,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerKind {
    Sail,
    Ddev,
    Lando,
    DockerCompose,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityTools {
    pub phpstan: bool,
    pub psalm: bool,
    pub php_cs_fixer: bool,
    pub pint: bool,
    pub phpcs: bool,
    pub mago: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectProfile {
    pub framework: Option<PhpFramework>,
    pub test_runner: Option<TestRunner>,
    pub container: Option<ContainerKind>,
    pub quality_tools: QualityTools,
}

pub fn detect_php_framework(root: &Path) -> Option<PhpFramework> {
    if root.join("artisan").is_file() {
        return Some(PhpFramework::Laravel);
    }
    if root.join("bin").join("console").is_file() {
        return Some(PhpFramework::Symfony);
    }
    if root.join("yii").is_file() || root.join("yii.bat").is_file() {
        let composer_path = root.join("composer.json");
        if let Ok(body) = fs::read_to_string(&composer_path)
            && body.contains("yiisoft/yii-runner")
        {
            return Some(PhpFramework::Yii3);
        }
        return Some(PhpFramework::Yii2);
    }

    let composer_path = root.join("composer.json");
    if let Ok(body) = fs::read_to_string(&composer_path) {
        if body.contains("laravel/framework") {
            return Some(PhpFramework::Laravel);
        }
        if body.contains("symfony/framework-bundle") || body.contains("symfony/http-kernel") {
            return Some(PhpFramework::Symfony);
        }
        if body.contains("yiisoft/yii-runner") {
            return Some(PhpFramework::Yii3);
        }
        if body.contains("yiisoft/yii2") {
            return Some(PhpFramework::Yii2);
        }
    }

    None
}

pub fn find_root(file_path: &Path, folders: &[PathBuf]) -> Option<PathBuf> {
    let start_dir = if file_path.is_dir() {
        Some(file_path)
    } else {
        file_path.parent()
    };

    let mut current = start_dir;
    while let Some(dir) = current {
        if detect_php_framework(dir).is_some() {
            return Some(dir.to_path_buf());
        }
        current = dir.parent();
    }

    for folder in folders {
        if detect_php_framework(folder).is_some() {
            return Some(folder.clone());
        }
    }

    None
}

pub fn detect_test_runner(root: &Path) -> Option<TestRunner> {
    if root.join("vendor/bin/pest").is_file() {
        return Some(TestRunner::Pest);
    }
    if root.join("vendor/bin/codecept").is_file()
        || root.join("codeception.yml").is_file()
        || root.join("codeception.dist.yml").is_file()
    {
        return Some(TestRunner::Codeception);
    }
    if root.join("vendor/bin/phpunit").is_file()
        || root.join("phpunit.xml").is_file()
        || root.join("phpunit.xml.dist").is_file()
    {
        return Some(TestRunner::PhpUnit);
    }
    None
}

pub const COMPOSE_FILE_NAMES: [&str; 4] = [
    "docker-compose.yml",
    "docker-compose.yaml",
    "compose.yml",
    "compose.yaml",
];

pub fn detect_container(root: &Path) -> Option<ContainerKind> {
    // `laravel/sail` is in the require-dev of every Laravel skeleton, so the
    // package alone proves nothing. Sail is in use when a compose file defines
    // its service (`laravel.test`) or builds from the Sail runtimes.
    if let Ok(body) = fs::read_to_string(root.join("composer.json"))
        && body.contains("laravel/sail")
        && COMPOSE_FILE_NAMES.iter().any(|name| {
            fs::read_to_string(root.join(name))
                .is_ok_and(|c| c.contains("laravel.test") || c.contains("vendor/laravel/sail"))
        })
    {
        return Some(ContainerKind::Sail);
    }
    if root.join(".ddev").is_dir() {
        return Some(ContainerKind::Ddev);
    }
    if root.join(".lando.yml").is_file() {
        return Some(ContainerKind::Lando);
    }
    for name in COMPOSE_FILE_NAMES {
        if root.join(name).is_file() {
            return Some(ContainerKind::DockerCompose);
        }
    }
    None
}

pub fn detect_quality_tools(root: &Path) -> QualityTools {
    let has_any = |names: &[&str]| names.iter().any(|n| root.join(n).is_file());
    QualityTools {
        phpstan: has_any(&["phpstan.neon", "phpstan.neon.dist", "phpstan.dist.neon"]),
        psalm: has_any(&["psalm.xml", "psalm.xml.dist"]),
        php_cs_fixer: has_any(&[".php-cs-fixer.php", ".php-cs-fixer.dist.php"]),
        pint: has_any(&["pint.json", "vendor/bin/pint"]),
        phpcs: has_any(&[
            "phpcs.xml",
            "phpcs.xml.dist",
            ".phpcs.xml",
            ".phpcs.xml.dist",
        ]),
        mago: has_any(&["mago.toml"]),
    }
}

pub fn detect_project_profile(root: &Path) -> ProjectProfile {
    ProjectProfile {
        framework: detect_php_framework(root),
        test_runner: detect_test_runner(root),
        container: detect_container(root),
        quality_tools: detect_quality_tools(root),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_detect_framework_order() {
        let dir = tempdir().unwrap();
        assert_eq!(detect_php_framework(dir.path()), None);

        fs::write(
            dir.path().join("composer.json"),
            r#"{"require": {"yiisoft/yii2": "~2.0.0"}}"#,
        )
        .unwrap();
        assert_eq!(detect_php_framework(dir.path()), Some(PhpFramework::Yii2));

        fs::write(dir.path().join("yii"), "#!/usr/bin/env php").unwrap();
        assert_eq!(detect_php_framework(dir.path()), Some(PhpFramework::Yii2));

        fs::write(
            dir.path().join("composer.json"),
            r#"{"require": {"yiisoft/yii-runner": "^2.0"}}"#,
        )
        .unwrap();
        assert_eq!(detect_php_framework(dir.path()), Some(PhpFramework::Yii3));

        fs::create_dir_all(dir.path().join("bin")).unwrap();
        fs::write(dir.path().join("bin/console"), "#!/usr/bin/env php").unwrap();
        assert_eq!(
            detect_php_framework(dir.path()),
            Some(PhpFramework::Symfony)
        );

        fs::write(dir.path().join("artisan"), "#!/usr/bin/env php").unwrap();
        assert_eq!(
            detect_php_framework(dir.path()),
            Some(PhpFramework::Laravel)
        );
    }

    #[test]
    fn test_find_root_walks_up_from_nested_module() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("artisan"), "").unwrap();
        let nested = dir.path().join("app/Modules/Catalog/Controllers");
        fs::create_dir_all(&nested).unwrap();
        let file = nested.join("ItemController.php");
        fs::write(&file, "<?php").unwrap();

        assert_eq!(find_root(&file, &[]), Some(dir.path().to_path_buf()));
    }
}
