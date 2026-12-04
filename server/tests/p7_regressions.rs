//! Regressions found by running phppilot against real applications
//! (symfony/demo, yiisoft/yii2-app-basic, a modular Yii3 app, a modular Laravel app).

use phppilot::framework::detect::{ContainerKind, detect_container};
use phppilot::framework::laravel::index_laravel_routes;
use phppilot::framework::symfony::{
    SymfonyCallAtCursor, find_all_symfony_references_in_document, index_symfony_routes,
};
use phppilot::framework::yii2::find_all_yii2_render_calls;
use phppilot::index::ProjectIndex;
use phppilot::mcp::{paginate, relativize_paths};
use serde_json::json;
use std::fs;
use std::path::Path;
use tempfile::tempdir;

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn symfony_form_builder_add_calls_are_not_routes() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "src/Form/UserType.php",
        "<?php\nuse Symfony\\Component\\Routing\\Attribute\\Route;\nclass UserType {\n    function buildForm($builder) {\n        $builder->add('username', TextType::class, ['label' => 'label.username']);\n    }\n}\n",
    );
    write(
        root,
        "config/routes.php",
        "<?php\nuse Symfony\\Component\\Routing\\Loader\\Configurator\\RoutingConfigurator;\nreturn function (RoutingConfigurator $routes) {\n    $routes->add('php_home', '/php-home');\n};\n",
    );

    let names: Vec<String> = index_symfony_routes(root)
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(names, vec!["php_home".to_string()]);
}

#[test]
fn symfony_concatenated_template_name_is_not_a_reference() {
    let source = "<?php\nclass C {\n    function a($_format) {\n        return $this->render('blog/index.'.$_format.'.twig', []);\n    }\n    function b() {\n        return $this->render('blog/show.html.twig');\n    }\n}\n";
    let templates: Vec<String> =
        find_all_symfony_references_in_document(source, Path::new("src/C.php"))
            .into_iter()
            .filter_map(|c| match c {
                SymfonyCallAtCursor::Template { name, .. } => Some(name),
                _ => None,
            })
            .collect();
    assert_eq!(templates, vec!["blog/show.html.twig".to_string()]);
}

#[test]
fn yii_render_on_an_unrelated_receiver_is_not_a_view_render() {
    let source = "<?php\nclass G {\n    function a() {\n        $x = $this->renderer->render('Model', $p);\n        $y = $twig->render('mail.twig');\n        $z = $this->viewRenderer->render('index');\n        return $this->render('about');\n    }\n}\n";
    let views: Vec<String> = find_all_yii2_render_calls(source)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(views, vec!["index".to_string(), "about".to_string()]);
}

#[test]
fn sail_needs_its_compose_service_not_just_the_composer_package() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "composer.json",
        r#"{"require-dev": {"laravel/sail": "^1.41"}}"#,
    );
    assert_eq!(detect_container(root), None);

    write(
        root,
        "docker-compose.yml",
        "services:\n  app:\n    image: php\n",
    );
    assert_eq!(detect_container(root), Some(ContainerKind::DockerCompose));

    write(
        root,
        "docker-compose.yml",
        "services:\n  laravel.test:\n    build:\n      context: ./vendor/laravel/sail/runtimes/8.4\n",
    );
    assert_eq!(detect_container(root), Some(ContainerKind::Sail));
}

#[test]
fn laravel_route_handlers_names_and_resources() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "routes/web.php",
        "<?php\nRoute::get('/feed', FeedController::class)->name('feeds.main');\nRoute::post('/orders', [OrderController::class, 'store'])\n    ->middleware('auth')\n    ->name('orders.store');\nRoute::get('/plain', function () { return 'x'; });\nRoute::get('/legacy', 'LegacyController@show');\nRoute::match(['get', 'post'], '/both', [BothController::class, 'handle'])->name('both');\nRoute::apiResource('photos', PhotoController::class)->only(['index', 'show']);\nRoute::get('/next', [NextController::class, 'index'])->name('next');\n",
    );

    let routes = index_laravel_routes(root);
    let find = |path: &str, method: &str| {
        routes
            .iter()
            .find(|r| r.path == path && r.methods.iter().any(|m| m == method))
            .unwrap_or_else(|| panic!("route {method} {path} missing"))
    };

    // An invokable controller: the route name must not leak into the handler.
    let feed = find("/feed", "GET");
    assert_eq!(feed.controller_action, "FeedController::__invoke");
    assert_eq!(feed.name, "feeds.main");

    // `->name()` chained two lines below still belongs to this route.
    let store = find("/orders", "POST");
    assert_eq!(store.controller_action, "OrderController::store");
    assert_eq!(store.name, "orders.store");

    // A closure route has no name of its own and must not borrow the next one's.
    let plain = find("/plain", "GET");
    assert_eq!(plain.controller_action, "Closure");
    assert_eq!(plain.name, "");

    assert_eq!(
        find("/legacy", "GET").controller_action,
        "LegacyController::show"
    );

    let both = find("/both", "POST");
    assert_eq!(both.methods, vec!["GET".to_string(), "POST".to_string()]);
    assert_eq!(both.controller_action, "BothController::handle");

    let photo_names: Vec<&str> = routes
        .iter()
        .filter(|r| r.name.starts_with("photos."))
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(photo_names, vec!["photos.index", "photos.show"]);
    assert_eq!(
        find("/photos/{photo}", "GET").controller_action,
        "PhotoController::show"
    );
}

#[test]
fn editing_a_buffer_does_not_drop_the_project_caches() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "composer.json",
        r#"{"require": {"symfony/framework-bundle": "^7.0"}}"#,
    );
    write(root, "bin/console", "#!/usr/bin/env php\n");
    write(root, "config/routes.yaml", "home:\n    path: /\n");

    let mut index = ProjectIndex::new(root.to_path_buf());
    assert_eq!(index.symfony_routes().len(), 1);

    // A route added on disk is not seen while the cache is warm...
    write(
        root,
        "config/routes.yaml",
        "home:\n    path: /\nabout:\n    path: /about\n",
    );
    index.update_open_buffer(root.join("src/A.php"), "<?php // typing".to_string());
    assert_eq!(
        index.symfony_routes().len(),
        1,
        "a keystroke must not re-index"
    );

    // ...until a save or a watched-file event invalidates it.
    index.invalidate_project_caches();
    assert_eq!(index.symfony_routes().len(), 2);
}

#[test]
fn mcp_pages_results_and_relativizes_paths() {
    let items = json!((0..120).map(|i| json!({ "n": i })).collect::<Vec<_>>());

    let first = paginate(items.clone(), &json!({}));
    assert_eq!(first["total"], 120);
    assert_eq!(first["returned"], 50);
    assert_eq!(first["next_offset"], 50);

    let last = paginate(items, &json!({ "offset": 100, "limit": 500 }));
    assert_eq!(last["returned"], 20);
    assert!(last.get("next_offset").is_none());

    let mut value =
        json!({ "items": [{ "file": "/srv/app/src/A.php" }, { "file": "/etc/hosts" }] });
    relativize_paths(&mut value, Path::new("/srv/app"));
    assert_eq!(value["items"][0]["file"], "src/A.php");
    assert_eq!(value["items"][1]["file"], "/etc/hosts");
}

#[test]
fn migration_indexes_drops_and_renames_are_not_columns() {
    use phppilot::framework::laravel::index_all_migration_tables;
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "database/migrations/2026_01_01_000001_create_carts_table.php",
        "<?php\nSchema::create('carts', function (Blueprint $table) {\n    $table->id();\n    $table->foreignId('user_id')->nullable();\n    $table->string('session');\n    $table->string('legacy');\n    $table->morphs('owner');\n    $table->index('user_id');\n    $table->unique(['session', 'user_id']);\n    $table->foreign('user_id')->references('id')->on('users');\n    $table->comment('Shopping carts');\n});\n",
    );
    write(
        root,
        "database/migrations/2026_01_02_000001_alter_carts_table.php",
        "<?php\nSchema::table('carts', function (Blueprint $table) {\n    $table->dropColumn('legacy');\n    $table->renameColumn('session', 'session_id');\n    $table->index('session_id');\n});\n",
    );

    let tables = index_all_migration_tables(root);
    let mut names: Vec<&str> = tables["carts"].iter().map(|c| c.name.as_str()).collect();
    names.sort();
    assert_eq!(
        names,
        vec!["id", "owner_id", "owner_type", "session_id", "user_id"]
    );
    let user_id = tables["carts"]
        .iter()
        .find(|c| c.name == "user_id")
        .unwrap();
    assert_eq!(
        user_id.col_type, "foreignId",
        "the index must not replace the column"
    );
}

#[test]
fn schema_falls_back_to_doctrine_entities_without_migrations() {
    use phppilot::mcp::handle_mcp_request;
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "composer.json",
        r#"{"require": {"symfony/framework-bundle": "^7.0"}}"#,
    );
    write(root, "bin/console", "#!/usr/bin/env php\n");
    write(
        root,
        "src/Entity/Post.php",
        "<?php\nnamespace App\\Entity;\nuse Doctrine\\ORM\\Mapping as ORM;\n#[ORM\\Entity]\n#[ORM\\Table(name: 'symfony_demo_post')]\nclass Post\n{\n    #[ORM\\Id]\n    #[ORM\\Column(type: 'integer')]\n    private ?int $id = null;\n\n    #[ORM\\Column(type: 'string')]\n    private ?string $title = null;\n}\n",
    );

    let mut index = ProjectIndex::new(root.to_path_buf());
    let resp = handle_mcp_request(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "schema", "arguments": {}}}),
        &mut index,
    )
    .unwrap();
    let payload: serde_json::Value =
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let columns: Vec<&str> = payload["tables"]["symfony_demo_post"]
        .as_array()
        .expect("table built from the entity")
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert_eq!(columns, vec!["id", "title"]);
}

#[test]
fn project_tools_run_in_the_container_only_when_the_host_cannot() {
    use phppilot::exec::{ExecTarget, resolve_exec_target, wrapped_argv};
    let compose = Some(ContainerKind::DockerCompose);

    assert_eq!(resolve_exec_target(None, None, false), ExecTarget::Host);
    assert_eq!(resolve_exec_target(None, compose, true), ExecTarget::Host);
    assert_eq!(
        resolve_exec_target(None, compose, false),
        ExecTarget::Container(ContainerKind::DockerCompose)
    );
    assert_eq!(
        resolve_exec_target(Some("container"), compose, true),
        ExecTarget::Container(ContainerKind::DockerCompose)
    );
    assert_eq!(
        resolve_exec_target(Some("host"), compose, false),
        ExecTarget::Host
    );
    assert_eq!(
        resolve_exec_target(Some("container"), None, true),
        ExecTarget::Host
    );

    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "docker-compose.yml",
        "services:\n  php:\n    image: php:8.4\n    volumes:\n      - ./:/app\n",
    );
    let (program, args) = wrapped_argv(
        root,
        ExecTarget::Container(ContainerKind::DockerCompose),
        "./vendor/bin/phpstan",
        &["analyse", "src"],
    );
    assert_eq!(program, "docker");
    assert_eq!(
        args,
        vec![
            "compose",
            "exec",
            "-T",
            "php",
            "./vendor/bin/phpstan",
            "analyse",
            "src"
        ]
    );

    let (program, args) = wrapped_argv(root, ExecTarget::Host, "php", &["artisan", "route:list"]);
    assert_eq!(program, "php");
    assert_eq!(args, vec!["artisan", "route:list"]);
}

#[test]
fn cest_target_is_the_test_method_around_the_cursor() {
    use phppilot::lsp::summarize_codecept_output;
    use phppilot::tasks::{CestTarget, cest_target_at_line};
    let source = "<?php\nfinal class LoginCest\n{\n    public function _before(Tester $I): void\n    {\n    }\n\n    public function tryToLogin(Tester $I): void\n    {\n        $I->amOnPage('/login');\n    }\n}\n";

    assert_eq!(
        cest_target_at_line(source, 9),
        Some(CestTarget {
            class_name: "LoginCest".into(),
            method: Some("tryToLogin".into())
        })
    );
    // Inside a `_before` hook only the whole class can be run.
    assert_eq!(
        cest_target_at_line(source, 4),
        Some(CestTarget {
            class_name: "LoginCest".into(),
            method: None
        })
    );
    assert_eq!(cest_target_at_line("<?php\nclass UserTest {}\n", 1), None);

    let failed = "Codeception PHP Testing Framework\n\nThere was 1 failure:\n1) LoginCest: Try to login\n Test  tests/LoginCest.php:tryToLogin\n\nFAILURES!\nTests: 1, Assertions: 1, Failures: 1.\n";
    assert_eq!(
        summarize_codecept_output(failed),
        "1) LoginCest: Try to login\nFAILURES!\nTests: 1, Assertions: 1, Failures: 1."
    );
    assert_eq!(
        summarize_codecept_output("x\nOK (2 tests, 5 assertions)\n"),
        "OK (2 tests, 5 assertions)"
    );

    // Codeception stopped before running: show its error, not the usage text.
    let not_built = "\nIn SuiteManager.php line 64:\n\n  FunctionalTester class doesn't exist in suite folder.\n  Run the 'build' command to generate it\n\nrun [-o|--override OVERRIDE] [<suite> [<test>]]\n";
    assert_eq!(
        summarize_codecept_output(not_built),
        "In SuiteManager.php line 64:\nFunctionalTester class doesn't exist in suite folder.\nRun the 'build' command to generate it"
    );
}

#[test]
fn a_signature_property_outside_a_command_class_is_not_a_command() {
    use phppilot::framework::laravel::index_all_console_commands;
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(root, "artisan", "#!/usr/bin/env php\n");
    write(
        root,
        "app/Console/Commands/BulkTestRun.php",
        "<?php\nnamespace App\\Console\\Commands;\nuse Illuminate\\Console\\Command;\nclass BulkTestRun extends Command\n{\n    protected $signature = 'bulk:run {--force}';\n}\n",
    );
    write(
        root,
        "app/Helpers/SignHelper.php",
        "<?php\nclass SignHelper\n{\n    public $signature = '';\n}\n",
    );
    write(
        root,
        "app/Mail/CallerSchedule.php",
        "<?php\nclass CallerSchedule extends Mailable\n{\n    public $signature = '<div style=\"width: 100%;\">Regards</div>';\n}\n",
    );
    // A command class whose `$signature` is not a command name is skipped too.
    write(
        root,
        "app/Console/Commands/Broken.php",
        "<?php\nclass Broken extends BaseCommand\n{\n    protected $signature = '';\n}\n",
    );

    let names: Vec<String> = index_all_console_commands(root)
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, vec!["bulk:run".to_string()]);
}
