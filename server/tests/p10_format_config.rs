//! Formatting with the project's formatter, and the keys of Yii2
//! configuration arrays.

use phppilot::classes::{
    configurable_properties, find_class_file, namespace_and_imports, resolve_class_name,
};
use phppilot::extra::{Resolution, resolve_at};
use phppilot::format::{FORMAT_DIR, Formatter, detect_formatter, format_php, is_formattable};
use phppilot::index::ProjectIndex;
use phppilot::lsp::LspOptions;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::{TempDir, tempdir};

fn write(root: &Path, rel: &str, body: &str) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    path
}

fn resolve(index: &mut ProjectIndex, rel: &str, needle: &str, offset: usize) -> Option<Resolution> {
    let path = index.root.join(rel);
    let text = fs::read_to_string(&path).unwrap();
    let pos = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} not in {rel}"))
        + offset;
    let line = text[..pos].matches('\n').count() as u32;
    let column = (pos - text[..pos].rfind('\n').map_or(0, |n| n + 1)) as u32;
    resolve_at(index, &path, &text, line, column)
}

fn labels(found: &Resolution) -> Vec<&str> {
    found.candidates.iter().map(|c| c.label.as_str()).collect()
}

/// A Yii2 application with the slice of the framework the tests walk through.
fn yii2_project() -> (TempDir, ProjectIndex) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(root, "yii", "#!/usr/bin/env php\n");
    write(
        root,
        "composer.json",
        r#"{"require": {"yiisoft/yii2": "~2.0"}, "autoload": {"psr-4": {"app\\": ""}}}"#,
    );
    write(
        root,
        "vendor/composer/autoload_psr4.php",
        "<?php\n\n$vendorDir = dirname(__DIR__);\n$baseDir = dirname($vendorDir);\n\nreturn array(\n    'yii\\\\' => array($vendorDir . '/yiisoft/yii2'),\n    'app\\\\' => array($baseDir . '/'),\n);\n",
    );
    write(
        root,
        "vendor/yiisoft/yii2/base/BaseObject.php",
        "<?php\nnamespace yii\\base;\n\nclass BaseObject\n{\n    public static $registry;\n    private $hidden;\n}\n",
    );
    write(
        root,
        "vendor/yiisoft/yii2/base/Widget.php",
        "<?php\nnamespace yii\\base;\n\nclass Widget extends BaseObject\n{\n    /**\n     * @var string the widget ID.\n     */\n    public $id;\n\n    public function setView($view) {}\n\n    public function settle() {}\n\n    protected function setSecret($v) {}\n}\n",
    );
    write(
        root,
        "vendor/yiisoft/yii2/db/Connection.php",
        "<?php\nnamespace yii\\db;\n\nuse yii\\base\\BaseObject;\n\nclass Connection extends BaseObject\n{\n    /** @var string the Data Source Name */\n    public $dsn;\n    public ?string $username = null, $password = null;\n}\n",
    );
    write(
        root,
        "vendor/yiisoft/yii2/console/Request.php",
        "<?php\nnamespace yii\\console;\n\nclass Request\n{\n    public $params;\n}\n",
    );
    write(
        root,
        "vendor/yiisoft/yii2/web/Request.php",
        "<?php\nnamespace yii\\web;\n\nclass Request\n{\n    public $cookieValidationKey;\n}\n",
    );
    write(
        root,
        "widgets/Alert.php",
        "<?php\n\nnamespace app\\widgets;\n\nuse yii\\base\\Widget;\n\nclass Alert extends Widget\n{\n    /** Shown above the message. */\n    public string $title = '';\n    public $id = 'alert';\n    public bool $closable = true;\n}\n",
    );
    write(
        root,
        "config/web.php",
        "<?php\n\nuse app\\widgets\\Alert;\n\nreturn [\n    'id' => 'basic',\n    'components' => [\n        'db' => [\n            'dsn' => 'mysql:host=localhost',\n            'user' => 'root',\n        ],\n        'request' => [\n            'cookieValidationKey' => 'x',\n        ],\n        'alert' => [\n            'class' => Alert::class,\n            'title' => 'Hi',\n            'on init' => 'handler',\n        ],\n        'named' => [\n            'class' => 'app\\widgets\\Alert',\n            'closable' => false,\n        ],\n        'unknown' => [\n            'anything' => 1,\n        ],\n    ],\n    'params' => ['closable' => 'no'],\n];\n",
    );
    write(
        root,
        "config/console.php",
        "<?php\n\nreturn [\n    'components' => [\n        'request' => [\n            'params' => [],\n        ],\n    ],\n];\n",
    );
    write(
        root,
        "views/site/index.php",
        "<?php\n\nuse app\\widgets\\Alert;\n\necho Alert::widget([\n    'title' => 'Saved',\n    '']);\n$a = new Alert(['closable' => true]);\n$b = strtr('x', ['title' => 'y']);\n",
    );
    let index = ProjectIndex::new(root.to_path_buf());
    (dir, index)
}

#[test]
fn classes_resolve_through_the_project_and_composer_psr4_maps() {
    let (dir, _) = yii2_project();
    let root = dir.path();
    assert_eq!(
        find_class_file(root, "yii\\base\\Widget"),
        Some(root.join("vendor/yiisoft/yii2/base/Widget.php"))
    );
    assert_eq!(
        find_class_file(root, "\\app\\widgets\\Alert"),
        Some(root.join("widgets/Alert.php"))
    );
    assert_eq!(find_class_file(root, "yii\\base\\Missing"), None);

    let source = "<?php\nnamespace app\\x;\n\nuse yii\\base\\Widget;\nuse yii\\db\\Connection as Db, app\\models\\User;\n\nclass A {}\nuse Later;\n";
    let (namespace, imports) = namespace_and_imports(source);
    assert_eq!(namespace, "app\\x");
    assert_eq!(imports["Db"], "yii\\db\\Connection");
    assert_eq!(imports["User"], "app\\models\\User");
    assert!(!imports.contains_key("Later"));
    assert_eq!(resolve_class_name(source, "Widget"), "yii\\base\\Widget");
    assert_eq!(
        resolve_class_name(source, "Db\\Sub"),
        "yii\\db\\Connection\\Sub"
    );
    assert_eq!(resolve_class_name(source, "Local"), "app\\x\\Local");
    assert_eq!(resolve_class_name(source, "\\Other\\Thing"), "Other\\Thing");
}

#[test]
fn a_class_offers_its_public_properties_setters_and_inherited_ones() {
    let (dir, _) = yii2_project();
    let found = configurable_properties(dir.path(), "app\\widgets\\Alert");
    let names: Vec<&str> = found.iter().map(|e| e.name.as_str()).collect();
    // Own members first, then the parent's; `id` is listed once, as redeclared.
    assert_eq!(names, ["title", "id", "closable", "view"]);
    assert_eq!(found[0].detail, "string · Alert · Shown above the message.");
    assert_eq!(found[1].file, dir.path().join("widgets/Alert.php"));
    assert_eq!(found[1].line, 10);
    assert_eq!(found[3].detail, "Widget::setView()");

    let db = configurable_properties(dir.path(), "yii\\db\\Connection");
    let names: Vec<&str> = db.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["dsn", "username", "password"]);
    assert_eq!(db[0].detail, "string · Connection");
    assert_eq!(db[1].detail, "?string · Connection");
    assert!(configurable_properties(dir.path(), "no\\Such").is_empty());
}

#[test]
fn config_array_keys_resolve_to_the_properties_of_the_configured_class() {
    let (dir, mut index) = yii2_project();
    let root = dir.path();

    // `'class' => Alert::class`.
    let found = resolve(&mut index, "config/web.php", "'title' => 'Hi'", 2).unwrap();
    assert_eq!(found.what, "property");
    assert_eq!(found.value, "title");
    assert_eq!(labels(&found), ["title", "id", "closable", "view"]);
    assert_eq!(found.targets[0].file, root.join("widgets/Alert.php"));
    assert_eq!(found.targets[0].line, 9);
    assert!(found.hover.as_deref().unwrap().contains("string · Alert"));

    // `'class' => 'app\widgets\Alert'`.
    let found = resolve(&mut index, "config/web.php", "'closable' => false", 2).unwrap();
    assert_eq!(found.targets[0].line, 11);

    // A core component configured without a class.
    let found = resolve(&mut index, "config/web.php", "'dsn'", 2).unwrap();
    assert_eq!(labels(&found), ["dsn", "username", "password"]);
    let found = resolve(&mut index, "config/web.php", "'user' => 'root'", 2).unwrap();
    assert!(found.is_unknown());
    let found = resolve(&mut index, "config/web.php", "'cookieValidationKey'", 2).unwrap();
    assert_eq!(labels(&found), ["cookieValidationKey"]);
    // The same id is another class in a console application.
    let found = resolve(&mut index, "config/console.php", "'params'", 2).unwrap();
    assert_eq!(labels(&found), ["params"]);

    // `Alert::widget([...])`, with a key being typed, and `new Alert([...])`.
    let found = resolve(&mut index, "views/site/index.php", "''", 1).unwrap();
    assert_eq!(labels(&found), ["title", "id", "closable", "view"]);
    let found = resolve(&mut index, "views/site/index.php", "'closable' => true", 3).unwrap();
    assert_eq!(found.value, "closable");

    // Not a configuration: values, event handlers, unknown components, plain arrays.
    assert!(resolve(&mut index, "config/web.php", "'Hi'", 2).is_none());
    assert!(resolve(&mut index, "config/web.php", "'on init'", 2).is_none());
    assert!(resolve(&mut index, "config/web.php", "'anything'", 2).is_none());
    assert!(resolve(&mut index, "config/web.php", "'closable' => 'no'", 2).is_none());
    assert!(resolve(&mut index, "config/web.php", "'id' => 'basic'", 2).is_none());
    assert!(resolve(&mut index, "views/site/index.php", "'title' => 'y'", 2).is_none());
}

#[test]
fn only_php_source_is_formatted_and_only_with_an_installed_formatter() {
    assert!(is_formattable("src/A.php"));
    assert!(!is_formattable("resources/views/a.blade.php"));
    assert!(!is_formattable("templates/a.html.twig"));

    let dir = tempdir().unwrap();
    let root = dir.path();
    assert_eq!(detect_formatter(root), None);
    // Configured but not installed.
    write(root, ".php-cs-fixer.dist.php", "<?php\n");
    assert_eq!(detect_formatter(root), None);
    write(root, "vendor/bin/php-cs-fixer", "");
    assert_eq!(detect_formatter(root), Some(Formatter::PhpCsFixer));
    // Pint wins when both are there.
    write(root, "vendor/bin/pint", "");
    assert_eq!(detect_formatter(root), Some(Formatter::Pint));

    assert!(LspOptions::default().format);
    assert!(!LspOptions::from_initialization_options(Some(&json!({"format": false}))).format);
}

#[cfg(unix)]
#[test]
fn the_buffer_is_formatted_through_a_temporary_copy_under_its_own_name() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let root = dir.path();
    // Stands in for Pint: upper-cases the file it is given, fails on `BROKEN`,
    // and records the path it was called with.
    let fake = write(
        root,
        "vendor/bin/pint",
        "#!/bin/sh\nfor last; do :; done\necho \"$last\" >> called.txt\nif grep -q BROKEN \"$last\"; then echo 'Parse error' >&2; exit 1; fi\ntr a-z A-Z < \"$last\" > \"$last.tmp\" && mv \"$last.tmp\" \"$last\"\n",
    );
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    // The real file on disk is never touched: the buffer may be unsaved.
    let real = write(root, "src/Service/Mailer.php", "on disk\n");

    // SAFETY: no other test in this binary reads or writes this variable.
    unsafe { std::env::set_var("PHPPILOT_EXEC", "host") };
    let formatted = format_php(root, Formatter::Pint, "src/Service/Mailer.php", "<?php a\n");
    assert_eq!(formatted, Ok(Some("<?PHP A\n".to_string())));
    assert_eq!(fs::read_to_string(&real).unwrap(), "on disk\n");
    let called = fs::read_to_string(root.join("called.txt")).unwrap();
    assert!(called.starts_with(&format!("{FORMAT_DIR}/")), "{called}");
    assert!(called.trim_end().ends_with("/Mailer.php"), "{called}");
    // Nothing is left behind.
    assert!(!root.join(FORMAT_DIR).exists());

    assert_eq!(
        format_php(root, Formatter::Pint, "src/Service/Mailer.php", "<?PHP A\n"),
        Ok(None)
    );
    assert_eq!(
        format_php(root, Formatter::Pint, "src/Service/Mailer.php", "BROKEN\n"),
        Err("Parse error".to_string())
    );
    assert!(!root.join(FORMAT_DIR).exists());
}

fn symfony_project() -> (TempDir, ProjectIndex) {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "composer.json",
        r#"{"require": {"symfony/framework-bundle": "^7.0"}, "autoload": {"psr-4": {"App\\": "src/"}}}"#,
    );
    write(root, "bin/console", "#!/usr/bin/env php\n");
    write(
        root,
        "config/packages/security.yaml",
        "security:\n    role_hierarchy:\n        ROLE_ADMIN: [ROLE_EDITOR, ROLE_USER]\n        # ROLE_COMMENTED: ~\n    access_control:\n        - { path: ^/admin, roles: ROLE_ADMIN }\n        - { path: ^/api, roles: ROLE_API }\n    firewalls:\n        main:\n            NOT_A_ROLE_HERE: 1\n",
    );
    write(
        root,
        "config/packages/framework.yaml",
        "framework:\n    x: ROLE_ELSEWHERE\n",
    );
    write(
        root,
        "src/Entity/Post.php",
        "<?php\nnamespace App\\Entity;\nuse Doctrine\\ORM\\Mapping as ORM;\n#[ORM\\Entity]\nclass Post\n{\n    #[ORM\\Id]\n    #[ORM\\Column(type: 'integer')]\n    private ?int $id = null;\n\n    #[ORM\\Column(type: 'string')]\n    private ?string $title = null;\n}\n",
    );
    write(
        root,
        "src/Form/PostType.php",
        "<?php\nnamespace App\\Form;\nuse App\\Entity\\Post;\nuse Symfony\\Component\\Form\\AbstractType;\nclass PostType extends AbstractType\n{\n    public function buildForm($builder, array $options): void\n    {\n        $builder\n            ->add('title', TextType::class, ['label' => 'Title'])\n            ->add('');\n    }\n\n    public function configureOptions($resolver): void\n    {\n        $resolver->setDefaults(['data_class' => Post::class]);\n    }\n}\n",
    );
    write(
        root,
        "src/Controller/AdminController.php",
        "<?php\nnamespace App\\Controller;\nclass AdminController\n{\n    #[IsGranted('ROLE_EDITOR')]\n    public function index($list)\n    {\n        $this->denyAccessUnlessGranted('ROLE_MISSING');\n        $this->denyAccessUnlessGranted('POST_EDIT', $post);\n        $this->isGranted('ROLE_ADMIN', 'ROLE_USER');\n        $list->add('title');\n    }\n}\n",
    );
    write(
        root,
        "templates/admin.html.twig",
        "{% if is_granted('ROLE_API') %}x{% endif %}\n{{ path('ROLE_ADMIN') }}\n",
    );
    let index = ProjectIndex::new(root.to_path_buf());
    (dir, index)
}

#[test]
fn symfony_roles_resolve_in_php_attributes_calls_and_twig() {
    let (dir, mut index) = symfony_project();
    let security = dir.path().join("config/packages/security.yaml");

    let found = resolve(
        &mut index,
        "src/Controller/AdminController.php",
        "'ROLE_EDITOR'",
        3,
    )
    .unwrap();
    assert_eq!(found.what, "role");
    assert_eq!(
        labels(&found),
        ["ROLE_ADMIN", "ROLE_EDITOR", "ROLE_USER", "ROLE_API"]
    );
    assert_eq!(found.targets[0].file, security);
    assert_eq!((found.targets[0].line, found.targets[0].character), (2, 21));
    assert_eq!(found.candidates[0].detail, "role hierarchy");

    let found = resolve(
        &mut index,
        "src/Controller/AdminController.php",
        "'ROLE_MISSING'",
        3,
    )
    .unwrap();
    assert!(found.is_unknown());
    // A voter attribute, and a second argument, are not roles.
    assert!(
        resolve(
            &mut index,
            "src/Controller/AdminController.php",
            "'POST_EDIT'",
            3
        )
        .is_none()
    );
    assert!(
        resolve(
            &mut index,
            "src/Controller/AdminController.php",
            "'ROLE_USER'",
            3
        )
        .is_none()
    );

    let found = resolve(&mut index, "templates/admin.html.twig", "'ROLE_API'", 3).unwrap();
    assert_eq!(found.targets[0].line, 6);
    assert!(resolve(&mut index, "templates/admin.html.twig", "'ROLE_ADMIN'", 3).is_none());
}

#[test]
fn form_fields_resolve_to_the_fields_of_the_data_class() {
    let (dir, mut index) = symfony_project();

    let found = resolve(&mut index, "src/Form/PostType.php", "'title'", 2).unwrap();
    assert_eq!(found.what, "form field");
    assert_eq!(labels(&found), ["id", "title"]);
    assert_eq!(
        found.targets[0].file,
        dir.path().join("src/Entity/Post.php")
    );
    // A field being typed.
    let found = resolve(&mut index, "src/Form/PostType.php", "add('')", 5).unwrap();
    assert_eq!(labels(&found), ["id", "title"]);
    // An option key and a class that is not a form type.
    assert!(resolve(&mut index, "src/Form/PostType.php", "'label'", 2).is_none());
    assert!(
        resolve(
            &mut index,
            "src/Controller/AdminController.php",
            "add('title')",
            5
        )
        .is_none()
    );
}

#[test]
fn setup_points_the_php_formatter_at_phppilot_when_the_project_has_one() {
    use phppilot::parse::jsonc::parse_jsonc;
    use phppilot::setup::{SetupOptions, run_setup};

    let project = tempdir().unwrap();
    let home = tempdir().unwrap();
    write(
        project.path(),
        "composer.json",
        r#"{"require": {"laravel/framework": "^12"}}"#,
    );
    write(project.path(), "artisan", "");
    let options = SetupOptions {
        project_root: project.path().to_path_buf(),
        user_settings_path: home.path().join("settings.json"),
        home_dir: home.path().to_path_buf(),
        cli_intelephense_key: None,
        phppilot_binary: "phppilot".to_string(),
        prefer_official_laravel: false,
        with_phpactor: false,
        write_user_settings: true,
        project_only: false,
    };
    let settings = |project: &Path| {
        parse_jsonc(&fs::read_to_string(project.join(".zed/settings.json")).unwrap()).unwrap()
    };

    run_setup(&options, None).unwrap();
    assert!(
        settings(project.path())
            .pointer("/languages/PHP/formatter")
            .is_none()
    );

    write(project.path(), "vendor/bin/pint", "");
    run_setup(&options, None).unwrap();
    assert_eq!(
        settings(project.path()).pointer("/languages/PHP/formatter"),
        Some(&json!({"language_server": {"name": "phppilot"}}))
    );
}

#[test]
fn a_setup_started_from_the_editor_stays_inside_the_project() {
    use phppilot::parse::jsonc::parse_jsonc;
    use phppilot::setup::{SetupOptions, run_setup};

    let project = tempdir().unwrap();
    let home = tempdir().unwrap();
    write(
        project.path(),
        "composer.json",
        r#"{"require": {"symfony/framework-bundle": "^7"}}"#,
    );
    write(project.path(), "bin/console", "");
    // A licence key and user settings that a terminal `phppilot setup` would use.
    write(home.path(), "intelephense/licence.txt", "PREM1234567890KEY");
    let user_settings = write(
        home.path(),
        ".config/zed/settings.json",
        "{\n  // mine\n}\n",
    );

    let mut options = SetupOptions {
        project_root: project.path().to_path_buf(),
        user_settings_path: user_settings.clone(),
        home_dir: home.path().to_path_buf(),
        cli_intelephense_key: None,
        phppilot_binary: "phppilot".to_string(),
        prefer_official_laravel: false,
        with_phpactor: false,
        write_user_settings: true,
        project_only: true,
    };
    let outcome = run_setup(&options, None).unwrap();
    assert!(!outcome.intelephense.is_premium());
    assert!(outcome.user_settings_skipped);
    assert!(!outcome.user_settings_changed);
    assert_eq!(outcome.wanted_extensions, ["php", "twig"]);
    assert_eq!(
        fs::read_to_string(&user_settings).unwrap(),
        "{\n  // mine\n}\n"
    );
    let project_settings = project.path().join(".zed/settings.json");
    let written = parse_jsonc(&fs::read_to_string(&project_settings).unwrap()).unwrap();
    assert!(
        written
            .pointer("/lsp/intelephense/initialization_options")
            .is_none()
    );
    assert!(written.pointer("/languages/PHP/language_servers").is_some());

    // The same options from a terminal read the key and edit the user settings.
    options.project_only = false;
    let outcome = run_setup(&options, None).unwrap();
    assert!(outcome.intelephense.is_premium());
    assert!(outcome.user_settings_changed);
    assert!(
        fs::read_to_string(&user_settings)
            .unwrap()
            .contains("\"php\": true")
    );
}
