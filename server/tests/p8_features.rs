//! References, rename, code lens data, outline, and the string-literal
//! resolvers (env, Symfony services, Doctrine fields, Yii ActiveRecord, RBAC,
//! Yii3 params), plus the `tests` and `logs` MCP tools.

use phppilot::devtools::{read_log, test_command};
use phppilot::extra::{Resolution, resolve_at};
use phppilot::framework::detect::TestRunner;
use phppilot::index::ProjectIndex;
use phppilot::mcp::handle_mcp_request;
use phppilot::outline::document_outline;
use phppilot::usages::{
    SymbolKind, definition_sites, is_valid_route_name, references_to, symbol_at,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::{TempDir, tempdir};

fn write(root: &Path, rel: &str, body: &str) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    path
}

/// Resolves at the first character of `needle`'s `offset`-th byte in `rel`.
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
        ".env",
        "APP_ENV=dev\nexport DATABASE_URL=\"sqlite:///db\"\n# COMMENTED=1\n",
    );
    write(root, ".env.test", "DATABASE_URL=\"sqlite:///test\"\n");
    write(
        root,
        "config/services.yaml",
        "parameters:\n    app.locale: en\n    app.dsn: '%env(resolve:DATABASE_URL)%'\n    app.missing: '%env(NOT_DEFINED)%'\n\nservices:\n    _defaults:\n        autowire: true\n    App\\:\n        resource: '../src/'\n    app.mailer:\n        class: App\\Service\\Mailer\n        arguments: ['@app.clock', '@App\\Repository\\PostRepository']\n    app.clock:\n        class: App\\Service\\Clock\n",
    );
    write(
        root,
        "src/Service/Mailer.php",
        "<?php\nnamespace App\\Service;\nuse Symfony\\Component\\DependencyInjection\\Attribute\\Autowire;\nclass Mailer {\n    public function __construct(#[Autowire(service: 'app.clock')] private object $clock) {\n        $x = $_ENV['DATABASE_URL'];\n    }\n}\n",
    );
    write(
        root,
        "src/Service/Clock.php",
        "<?php\nnamespace App\\Service;\nclass Clock {}\n",
    );
    write(
        root,
        "src/Entity/Post.php",
        "<?php\nnamespace App\\Entity;\nuse Doctrine\\ORM\\Mapping as ORM;\n#[ORM\\Entity(repositoryClass: \\App\\Repository\\PostRepository::class)]\nclass Post\n{\n    #[ORM\\Id]\n    #[ORM\\Column(type: 'integer')]\n    private ?int $id = null;\n\n    #[ORM\\Column(type: 'string')]\n    private ?string $title = null;\n\n    #[ORM\\OneToMany(targetEntity: Comment::class, mappedBy: 'post')]\n    private $comments;\n}\n",
    );
    write(
        root,
        "src/Entity/Comment.php",
        "<?php\nnamespace App\\Entity;\nuse Doctrine\\ORM\\Mapping as ORM;\n#[ORM\\Entity]\nclass Comment\n{\n    #[ORM\\Id]\n    #[ORM\\Column(type: 'integer')]\n    private ?int $id = null;\n\n    #[ORM\\ManyToOne(targetEntity: Post::class, inversedBy: 'comments')]\n    private ?Post $post = null;\n}\n",
    );
    write(
        root,
        "src/Repository/PostRepository.php",
        "<?php\nnamespace App\\Repository;\nclass PostRepository\n{\n    public function latest()\n    {\n        return $this->createQueryBuilder('p')\n            ->where('p.title = :t')\n            ->getQuery();\n    }\n}\n",
    );
    write(
        root,
        "src/Controller/BlogController.php",
        "<?php\nnamespace App\\Controller;\nuse App\\Repository\\PostRepository;\nuse Symfony\\Component\\Routing\\Attribute\\Route;\nclass BlogController\n{\n    #[Route('/blog', name: 'blog_index', methods: ['GET'])]\n    public function index(PostRepository $posts, CommentRepository $comments)\n    {\n        $posts->findBy(['title' => 'x']);\n        $comments->findOneBy(['post' => 1]);\n        return $this->redirectToRoute('blog_index');\n    }\n}\n",
    );
    write(
        root,
        "templates/base.html.twig",
        "<a href=\"{{ path('blog_index') }}\">Blog</a>\n{% block body %}{% endblock %}\n{%- macro badge(x) -%}{% endmacro %}\n",
    );
    write(
        root,
        "src/EventSubscriber/Notify.php",
        "<?php\nnamespace App\\EventSubscriber;\nclass Notify implements EventSubscriberInterface\n{\n    public static function getSubscribedEvents(): array\n    {\n        return [\n            CommentCreatedEvent::class => 'onCreated',\n        ];\n    }\n}\n",
    );
    let index = ProjectIndex::new(root.to_path_buf());
    (dir, index)
}

#[test]
fn env_variables_resolve_in_yaml_and_php_without_reading_values() {
    let (_dir, mut index) = symfony_project();

    let found = resolve(&mut index, "config/services.yaml", "DATABASE_URL", 3).unwrap();
    assert_eq!(found.value, "DATABASE_URL");
    assert_eq!(found.prefix, "DAT");
    assert_eq!(labels(&found), vec!["APP_ENV", "DATABASE_URL"]);
    let files: Vec<String> = found
        .targets
        .iter()
        .map(|t| t.file.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, vec![".env", ".env.test"]);
    let hover = found.hover.unwrap();
    assert!(hover.contains(".env, .env.test"));
    assert!(
        !hover.contains("sqlite"),
        "values can be secrets and stay out"
    );

    let missing = resolve(&mut index, "config/services.yaml", "NOT_DEFINED", 2).unwrap();
    assert!(missing.is_unknown());

    let php = resolve(&mut index, "src/Service/Mailer.php", "DATABASE_URL", 1).unwrap();
    assert_eq!(php.targets.len(), 2);
}

#[test]
fn symfony_services_resolve_by_id_class_and_autowire_attribute() {
    let (_dir, mut index) = symfony_project();

    let by_id = resolve(&mut index, "config/services.yaml", "@app.clock", 2).unwrap();
    assert_eq!(by_id.value, "app.clock");
    assert_eq!(labels(&by_id), vec!["app.mailer", "app.clock"]);
    assert_eq!(by_id.targets[0].line, 13);
    assert!(by_id.hover.unwrap().contains("App\\Service\\Clock"));

    // An autowired class has no entry under `services:`; its file is the target.
    let autowired = resolve(
        &mut index,
        "config/services.yaml",
        "@App\\Repository\\PostRepository",
        5,
    )
    .unwrap();
    assert!(
        autowired.targets[0]
            .file
            .ends_with("src/Repository/PostRepository.php")
    );

    let class_value = resolve(
        &mut index,
        "config/services.yaml",
        "App\\Service\\Mailer",
        6,
    )
    .unwrap();
    assert!(
        class_value.targets[0]
            .file
            .ends_with("src/Service/Mailer.php")
    );

    let attribute = resolve(&mut index, "src/Service/Mailer.php", "'app.clock'", 2).unwrap();
    assert_eq!(attribute.what, "service");
    assert_eq!(attribute.targets[0].line, 13);
}

#[test]
fn doctrine_fields_resolve_in_find_by_query_builder_and_mapped_by() {
    let (_dir, mut index) = symfony_project();

    // `$posts` is declared as PostRepository, which the entity names.
    let key = resolve(
        &mut index,
        "src/Controller/BlogController.php",
        "'title' => 'x'",
        2,
    )
    .unwrap();
    assert_eq!(key.what, "entity field");
    assert_eq!(labels(&key), vec!["id", "title", "comments"]);
    assert!(key.targets[0].file.ends_with("src/Entity/Post.php"));

    // The value side of `=>` is not a field.
    assert!(resolve(&mut index, "src/Controller/BlogController.php", "=> 'x'", 5).is_none());

    // `CommentRepository` is matched to `Comment` by name: no `repositoryClass`.
    let by_convention = resolve(
        &mut index,
        "src/Controller/BlogController.php",
        "'post' => 1",
        2,
    )
    .unwrap();
    assert_eq!(labels(&by_convention), vec!["id", "post"]);

    let dql = resolve(
        &mut index,
        "src/Repository/PostRepository.php",
        "p.title",
        4,
    )
    .unwrap();
    assert_eq!(dql.value, "title");
    assert_eq!(dql.prefix, "ti");
    assert_eq!(
        dql.range.start_character, 23,
        "only the field part is replaced"
    );

    let mapped = resolve(&mut index, "src/Entity/Post.php", "mappedBy: 'post'", 12).unwrap();
    assert_eq!(labels(&mapped), vec!["id", "post"]);
    let inversed = resolve(
        &mut index,
        "src/Entity/Comment.php",
        "inversedBy: 'comments'",
        14,
    )
    .unwrap();
    assert!(inversed.targets[0].file.ends_with("src/Entity/Post.php"));
}

#[test]
fn route_references_rename_sites_and_outline() {
    let (_dir, mut index) = symfony_project();
    let controller = index.root.join("src/Controller/BlogController.php");
    let text = fs::read_to_string(&controller).unwrap();

    // From a usage and from the definition, the same symbol.
    let (kind, name, _) = symbol_at(&mut index, &controller, &text, 11, 42).unwrap();
    assert_eq!(
        (kind, name.as_str()),
        (SymbolKind::SymfonyRoute, "blog_index")
    );
    let (def_kind, def_name, def_range) = symbol_at(&mut index, &controller, &text, 6, 30).unwrap();
    assert_eq!(
        (def_kind, def_name.as_str()),
        (SymbolKind::SymfonyRoute, "blog_index")
    );
    assert_eq!(
        &text.lines().nth(6).unwrap()
            [def_range.start_character as usize..def_range.end_character as usize],
        "blog_index"
    );

    let usages = references_to(&mut index, kind, "blog_index", false);
    let mut files: Vec<String> = usages
        .iter()
        .map(|u| {
            u.file
                .strip_prefix(&index.root)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    files.sort();
    assert_eq!(
        files,
        vec![
            "src/Controller/BlogController.php",
            "templates/base.html.twig"
        ]
    );
    assert_eq!(references_to(&mut index, kind, "blog_index", true).len(), 3);

    // Every edit range of a rename covers exactly the old name.
    for site in references_to(&mut index, kind, "blog_index", true) {
        let body = fs::read_to_string(&site.file).unwrap();
        let line = body.lines().nth(site.range.start_line as usize).unwrap();
        assert_eq!(
            &line[site.range.start_character as usize..site.range.end_character as usize],
            "blog_index"
        );
    }
    assert_eq!(definition_sites(&mut index, kind, "blog_index").len(), 1);
    assert!(SymbolKind::SymfonyRoute.renameable());
    assert!(!SymbolKind::SymfonyTemplate.renameable());
    assert!(is_valid_route_name("blog.post_show"));
    assert!(!is_valid_route_name("blog index"));
    assert!(!is_valid_route_name("it's"));

    let outline: Vec<String> = document_outline(&mut index, &controller, &text)
        .into_iter()
        .map(|i| format!("{} ({})", i.name, i.detail))
        .collect();
    assert_eq!(outline, vec!["GET /blog (blog_index)"]);

    let twig = index.root.join("templates/base.html.twig");
    let twig_text = fs::read_to_string(&twig).unwrap();
    let blocks: Vec<String> = document_outline(&mut index, &twig, &twig_text)
        .into_iter()
        .map(|i| format!("{} {}", i.detail, i.name))
        .collect();
    assert_eq!(blocks, vec!["block body", "macro badge"]);
}

#[test]
fn yii2_columns_relations_rules_and_rbac() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "composer.json",
        r#"{"require": {"yiisoft/yii2": "~2.0"}}"#,
    );
    write(root, "yii", "#!/usr/bin/env php\n");
    write(
        root,
        "migrations/m1_create_post.php",
        "<?php\nclass m1_create_post extends \\yii\\db\\Migration\n{\n    public function safeUp()\n    {\n        $this->createTable('{{%post}}', [\n            'id' => $this->primaryKey(),\n            'title' => $this->string(),\n            'status' => $this->integer(),\n        ]);\n    }\n}\n",
    );
    write(
        root,
        "models/Post.php",
        "<?php\nnamespace app\\models;\nclass Post extends \\yii\\db\\ActiveRecord\n{\n    public static function tableName()\n    {\n        return '{{%post}}';\n    }\n    public function rules()\n    {\n        return [\n            [['title', 'status'], 'required'],\n            ['title', 'string'],\n        ];\n    }\n    public function getAuthor()\n    {\n        return $this->hasOne(User::class, ['id' => 'author_id']);\n    }\n}\n",
    );
    write(
        root,
        "controllers/PostController.php",
        "<?php\nnamespace app\\controllers;\nuse app\\models\\Post;\nclass PostController\n{\n    public function actionIndex()\n    {\n        if (!\\Yii::$app->user->can('updatePost')) {\n            return;\n        }\n        return Post::find()\n            ->with('author')\n            ->where(['status' => 1])\n            ->all();\n    }\n}\n",
    );
    write(
        root,
        "rbac/init.php",
        "<?php\n$auth->createPermission('updatePost');\n$auth->createRole('admin');\n",
    );
    let mut index = ProjectIndex::new(root.to_path_buf());

    let column = resolve(
        &mut index,
        "controllers/PostController.php",
        "'status' => 1",
        2,
    )
    .unwrap();
    assert_eq!(column.what, "column");
    assert_eq!(labels(&column), vec!["id", "title", "status"]);
    assert!(
        column.targets[0]
            .file
            .ends_with("migrations/m1_create_post.php")
    );
    assert!(resolve(&mut index, "controllers/PostController.php", "=> 1", 3).is_none());

    let relation = resolve(&mut index, "controllers/PostController.php", "'author'", 2).unwrap();
    assert_eq!(relation.what, "relation");
    assert_eq!(labels(&relation), vec!["author"]);

    let rbac = resolve(
        &mut index,
        "controllers/PostController.php",
        "'updatePost'",
        2,
    )
    .unwrap();
    assert_eq!(labels(&rbac), vec!["updatePost", "admin"]);
    assert!(rbac.targets[0].file.ends_with("rbac/init.php"));

    let attribute = resolve(&mut index, "models/Post.php", "'title', 'status'", 2).unwrap();
    assert_eq!(attribute.what, "attribute");
    // The validator name is not an attribute, in either rule shape.
    assert!(resolve(&mut index, "models/Post.php", "'required'", 2).is_none());
    assert!(resolve(&mut index, "models/Post.php", "'string'", 2).is_none());
}

#[test]
fn yii3_params_resolve_to_the_params_file() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "composer.json",
        r#"{"require": {"yiisoft/yii-runner": "^2.0"}}"#,
    );
    write(root, "yii", "#!/usr/bin/env php\n");
    write(
        root,
        "config/common/params.php",
        "<?php\nreturn [\n    'application' => [\n        'name' => 'App',\n    ],\n    'yiisoft/view' => [],\n];\n",
    );
    write(
        root,
        "config/common/di/application.php",
        "<?php\nreturn ['name' => $params['application']['name']];\n",
    );
    let mut index = ProjectIndex::new(root.to_path_buf());

    let found = resolve(
        &mut index,
        "config/common/di/application.php",
        "'application'",
        3,
    )
    .unwrap();
    assert_eq!(found.what, "config param");
    // `name` is nested: only top-level keys are params.
    assert_eq!(labels(&found), vec!["application", "yiisoft/view"]);
    assert_eq!(found.targets[0].line, 2);
}

#[test]
fn test_commands_per_runner() {
    let (bin, args) = test_command(TestRunner::PhpUnit, Some("tests/A.php"), Some("testIt"));
    assert_eq!(bin, "./vendor/bin/phpunit");
    assert_eq!(
        args,
        vec!["tests/A.php", "--filter", "testIt", "--colors=never"]
    );

    let (bin, args) = test_command(
        TestRunner::Codeception,
        Some("tests/LoginCest.php"),
        Some("tryIt"),
    );
    assert_eq!(bin, "./vendor/bin/codecept");
    assert_eq!(
        args,
        vec![
            "run",
            "tests/LoginCest.php:tryIt",
            "--no-colors",
            "--no-interaction"
        ]
    );

    let (bin, args) = test_command(TestRunner::Pest, None, None);
    assert_eq!(
        (bin, args),
        ("./vendor/bin/pest", vec!["--colors=never".to_string()])
    );
}

#[test]
fn logs_tool_reads_the_end_of_the_newest_log() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let body: String = (1..=100)
        .map(|i| {
            format!(
                "[2026-12-04] app.{}: line {i}\n",
                if i % 10 == 0 { "ERROR" } else { "INFO" }
            )
        })
        .collect();
    write(root, "var/log/dev.log", &body);

    let report = read_log(root, None, None, 3).unwrap();
    assert!(report.file.ends_with("var/log/dev.log"));
    assert_eq!(report.lines.len(), 3);
    assert!(report.lines[2].ends_with("line 100"));

    let errors = read_log(root, None, Some("error"), 50).unwrap();
    assert_eq!(errors.lines.len(), 10);
    assert!(errors.lines.iter().all(|l| l.contains("ERROR")));

    assert!(read_log(root, Some("prod.log"), None, 5).is_err());
    assert!(read_log(dir.path().join("nowhere").as_path(), None, None, 5).is_err());
}

#[test]
fn mcp_services_tool_and_tool_failures() {
    let (_dir, mut index) = symfony_project();
    let call = |index: &mut ProjectIndex, name: &str, args: Value| -> Value {
        handle_mcp_request(
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}),
            index,
        )
        .unwrap()
    };

    let resp = call(&mut index, "services", json!({}));
    let payload: Value =
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let items = payload["items"].as_array().unwrap();
    let ids: Vec<&str> = items.iter().filter_map(|i| i["id"].as_str()).collect();
    assert_eq!(ids, vec!["app.mailer", "app.clock"]);
    assert_eq!(items[0]["file"], "config/services.yaml");
    let subscriber = items.iter().find(|i| i["kind"] == "subscriber").unwrap();
    assert_eq!(subscriber["handles"], "CommentCreatedEvent");
    assert_eq!(subscriber["class"], "Notify");

    // A tool that ran and failed is a result the agent can read, not a protocol error.
    let logs = call(&mut index, "logs", json!({}));
    assert_eq!(logs["result"]["isError"], true);
    assert!(logs.get("error").is_none());
    let unknown = call(&mut index, "nope", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);
}
