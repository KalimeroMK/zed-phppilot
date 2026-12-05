# PHPPilot for Zed

Framework intelligence for **Yii2**, **Yii3** and **Symfony** in [Zed](https://zed.dev/): navigation, completion, find references, rename and diagnostics for routes, views, translations, services, Doctrine and ActiveRecord. The `phppilot` binary is also an MCP server for the agent (with a static fallback for **Laravel**), and it brings a project bootstrapper, container-aware tasks and Xdebug configurations. Written in Rust.

Designed for both local development and **Zed Remote Development** (`zed ssh://user@host/path/to/project`), where the UI runs on your Mac and `phppilot` runs directly next to the code on the remote server.

**Status.** Version 0.4.1. The server is tested over the LSP and MCP protocols against real applications (symfony/demo, yiisoft/yii2-app-basic, a modular Yii3 app and a modular Laravel app). The extension is not in the Zed registry yet; install it as a dev extension (see below). As a dev extension it was checked in Zed 1.31.0 on macOS (Apple Silicon): the language server starts and the release binary downloads.

---

## What it leaves to other extensions

PHPPilot does not repeat what the registry already has. `phppilot setup` adds `php`, and `blade` with a Laravel extension or `twig` depending on the framework, to `auto_install_extensions`; the rest are worth installing yourself when the project uses the tool:

| Need | Extension |
|---|---|
| PHP language server, Xdebug adapter, PHPUnit / Pest gutter icons | `php` (Intelephense) |
| Laravel, Blade, Livewire | `laravel` or `laravel-official`, `blade` |
| Twig syntax, completion, inlay hints | `twig` (Twiggy language server) |
| PHPCS, PHPMD, Psalm, Mago diagnostics | `phpcs`, `phpmd`, `psalm`, `phpmago-lsp` |
| `composer.json` | `composer-lsp` |
| Coverage in the gutter | `test-coverage-highlight-lsp` |

---

## Features

### 1. Zero-Config Project Bootstrap (`G1` + Intelephense Premium / Free Fallback)
- Automatically detects **Laravel**, **Symfony**, **Yii3**, and **Yii2** (including nested modular directories), test runners (**Pest**, **Codeception**, **PHPUnit**), containers (**Laravel Sail**, **DDEV**, **Lando**, **Docker Compose**), and quality tools (**PHPStan**, **Psalm**, **PHP-CS-Fixer**, **Pint**, **PHP_CodeSniffer**, **Mago**).
- **Intelephense Premium with automatic Free fallback**:
  - Auto-detects your Intelephense Premium licence key from `--intelephense-key`, `INTELEPHENSE_LICENCE_KEY`, `~/intelephense/licence.txt`, `~/.config/intelephense/licence.txt`, Zed `settings.json`, or Sublime Text's `LSP-intelephense.sublime-settings` (or prompts interactively in the terminal).
  - If a valid key is found, configures `lsp.intelephense.initialization_options.licenceKey` (and injects it from the Zed extension via `language_server_additional_initialization_options`).
  - If the key is missing, empty, or invalid, omits `licenceKey` and automatically falls back to **Intelephense Free** without activation errors.
  - Excludes `**/*.blade.php` from Intelephense so Blade directives never trigger false syntax errors.
- **Comment-Preserving JSONC Editor (`tree-sitter-json`)**:
  - Updates `~/.config/zed/settings.json` (`auto_install_extensions`) and `.zed/settings.json` using byte-range edits that preserve every user comment and formatting.
  - Creates a timestamped backup before touching user settings, never overrides an extension explicitly set to `false`, never enables both `laravel-lsp` and `laravel` simultaneously, and tracks owned keys in `.zed/phppilot.json` so re-running setup is 100% idempotent and respects user edits.

### 2. Yii2 Editor Intelligence (`G2`)
- **Aliases (`Yii::getAlias('@app/...')`, `'@alias/...'`)**: recursive alias expansion from `config/*.php` and Yii defaults (`@app`, `@web`, `@webroot`, `@runtime`, `@vendor`, `@common`, `@frontend`, `@backend`, `@console`) — Go to Definition, Completion, and Hover.
- **Controller Views (`$this->render('view')`, `renderPartial`, `renderAjax`)**: module-aware view resolution (`views/<controller-id>/view.php`, `'//layout/...'`, `'/site/...'`), Go to Definition, Completion, missing-view diagnostics (`phppilot.missing_view`), and **"Create view"** quick-fix code action (`ResourceOp::Create`).
- **Routes (`Url::to(['site/index'])`, `Url::toRoute`, `redirect`)**: Go to Definition jumping directly to `action<Name>()` in `<Name>Controller.php` and route Completion.
- **Translations (`Yii::t('category', 'message')`)**: Go to Definition, category & key Completion, and missing-translation diagnostics (`phppilot.missing_translation`) across `messages/<lang>/<category>.php`.
- **Application Components (`Yii::$app->componentId`)**: Go to Definition jumping to `'components'` in `config/web.php` / `config/console.php`, Completion, and Hover showing the configured class.
- **ActiveRecord (`$model->column`, `$model->relation`)**: columns parsed from Yii2 migrations (`$this->createTable`) and `@property` docblocks plus `get<Relation>()` (`hasOne`/`hasMany`) — Completion and Hover.

### 3. Yii3 Editor Intelligence (`G3`)
- **Routes (`Route::get(...)->name('x')`, `Group::create('/prefix')->routes(...)`)**: indexes `config/**/routes*.php` and modular `src/Modules/*/Config/routes.php`; provides Completion, Go to Definition, and missing-route diagnostics (`phppilot.missing_route`) inside `$urlGenerator->generate('x')`.
- **ViewRenderer (`$this->viewRenderer->render(...)`, `withViewPath`, `__DIR__ . '/template'`)**: Go to Definition, Completion, missing-view diagnostics, and **"Create view"** quick-fix code action.
- **DI Container (`config/common/di/*.php`, `config/web/di/*.php`, `src/Modules/*/Config/di.php`)**: jumps from an injected interface type hint (`ProductRepositoryInterface`) directly to its DI binding definition and shows the bound class on Hover.
- **Translator (`$translator->translate('id', category: ...)`)**: Go to Definition and Completion from `resources/messages/<lang>/<category>.php`.
- **Yii3 Active Record**: parses `MigrationBuilder` (`$b->createTable(..., $cb::...)`), typed properties, and `relationQuery(string $name)` `match` arms for Completion and Hover.

### 4. Symfony Editor Intelligence (`G4`)
- **Routes (`#[Route('/path', name: 'x')]`, `config/routes.yaml`, `config/routes/*.yaml|xml|php`)**: class-prefix-aware `#[Route]` indexing, Go to Definition, Completion, and missing-route diagnostics across PHP (`redirectToRoute`, `generateUrl`) and Twig (`path('x')`, `url('x')`).
- **Twig Templates (`$this->render('x.html.twig')`, `{% extends %}`, `{% include %}`, `{% embed %}`, `include()`)**: resolves `templates/…` and bundle namespaces `@Bundle/…`, with Go to Definition, Completion, missing-template diagnostics (`phppilot.missing_template`), and **"Create template"** quick-fix code action.
- **Translations (`trans('id')`, Twig `'id'|trans`)**: parses nested YAML (`translations/*.yaml`), XLIFF (`.xlf`), and PHP translation catalogs with Go to Definition, Completion, and missing-translation diagnostics.
- **Container Parameters (`%param%` in YAML, `getParameter('x')` in PHP)**: indexes `parameters:` from `config/services.yaml` and `config/packages/*.yaml` with Go to Definition and Completion in both PHP and YAML files.
- **Doctrine Entity ↔ Repository (`#[ORM\Entity(repositoryClass: ...)]`)**: bidirectional Go to Definition between Entity and Repository classes.
- **Console Commands (`#[AsCommand(name: 'app:sync')]`)**: indexed for LSP `workspace/symbol` navigation.

### 5. Find References, Rename, Code Lens and Outline
- **Find references** for Symfony routes, templates, translation keys and container parameters, Yii3 routes and `Yii::t()` messages, across PHP, Twig and YAML. It works from a usage and from the route's own definition.
- **Rename** for Symfony and Yii3 route names: the definition and every usage change in one edit. Templates and translation keys are not renamed (a template is renamed by moving its file; a key lives in one catalogue per locale).
- **Code lens** above each route definition with its reference count.
- **Outline** (document symbols): the routes a controller or route file defines, and Twig `block` and `macro` names.

### 6. Moving Files and PHPStan in the Editor
- **Moving or renaming a PHP class file** (or a directory of them) in Zed's project panel updates the `namespace` and the class name in the file, and every `use`, fully qualified name, `Foo::class` and class-name string that refers to it, in PHP, YAML, XML, NEON, Twig and JSON files. A file that used the class without an import because it shared its namespace gets a `use`, and the moved file gets one for each neighbour it left behind. The class comes from the PSR-4 map in `composer.json`; a file outside the map, or one whose `namespace` does not match its directory, is left alone. Namespace-relative names such as `Sub\Foo` are not rewritten.
- **Moving a Twig template** in a Symfony project updates its name in `render()`, `{% extends %}`, `{% include %}` and the other places the references above cover.
- **Format with the project's formatter.** When the project has Laravel Pint or PHP-CS-Fixer in `vendor/bin`, PHPPilot formats a PHP buffer with it (Blade files are left alone), on the host or in the container, and `phppilot setup` sets `languages.PHP.formatter` to PHPPilot so Zed's format on save uses it. Neither tool reads standard input, so the buffer is copied to `.phppilot-format/` in the project for the run and removed again; add that directory to `.gitignore` if a crash ever leaves one behind.
- **PHPStan findings as diagnostics** for the file you open or save, when the project has `phpstan.neon` and `vendor/bin/phpstan`. The run uses the project's configuration and result cache and goes through the container when the host has no `php` (see *Host or container*). One run at a time; a run overtaken by a later save is dropped.

They are set in `lsp.phppilot.initialization_options`:

```json
"lsp": {
  "phppilot": {
    "initialization_options": {
      "phpstan": "onSave",
      "moveClasses": true,
      "format": true
    }
  }
}
```

`phpstan` is `true` (on open and on save, the default), `"onSave"` or `false`. `moveClasses: false` leaves class moves to another language server; Twig template names are still updated. `format: false` leaves formatting to another server. `phppilot setup --with-phpactor` writes `moveClasses: false`, and `phpstan: false` when the project has PHPStan, because Phpactor does both itself.

### 7. Names Defined Elsewhere in the Project
Completion, go to definition and hover for string literals that name something the project defines:
- **Environment variables** in `%env(NAME)%` / `%env(resolve:NAME)%` (YAML and PHP attributes), `$_ENV['NAME']`, `$_SERVER['NAME']` and `getenv('NAME')`, from `.env`, `.env.local`, `.env.dist`, `.env.example`, `.env.dev`, `.env.test`, `.env.prod`, `.env.docker`. Only names are indexed, never values. A `%env()%` name that no dotenv file defines gets a hint (`phppilot.undefined_env`). Laravel's `env()` is left to the Laravel extensions.
- **Symfony services**: `'@service.id'` and class names in the YAML config (service keys, `class:` values, autowired classes through the PSR-4 map), and `#[Autowire(service: '…')]` / `#[Autowire(param: '…')]` in PHP.
- **Doctrine fields**: array keys in `findBy([...])`, `findOneBy([...])` and `count([...])`, `alias.field` in QueryBuilder strings inside a repository, and `mappedBy:` / `inversedBy:`. The entity comes from the repository class, the variable's declared `…Repository` type, or `getRepository(X::class)`.
- **Yii ActiveRecord** (Yii2 and Yii3): columns in `where`, `andWhere`, `orderBy`, `select`, `findOne`, … on `Model::find()` / `Model::query()` chains, relations in `with` / `joinWith`, and attribute names in the model's `rules()`.
- **Yii2 configuration arrays**: the keys of an array that configures an object are the public properties of its class, the properties its `setX()` methods define, and those it inherits. The class comes from the array's `'class'` element, from `Foo::widget([...])`, `Foo::begin([...])` or `new Foo([...])`, or from the core component id under `'components'` (`db`, `request`, `user`, `urlManager`, …). Framework classes are found through `vendor/composer/autoload_psr4.php`.
- **Symfony security roles** in `is_granted('ROLE_…')` (PHP and Twig), `isGranted()`, `denyAccessUnlessGranted()` and `#[IsGranted('ROLE_…')]`, from `config/**/security*.yaml`. A voter attribute such as `'POST_EDIT'` is left alone.
- **Symfony form fields**: the first argument of `$builder->add('…')` in a form type, from the fields of its `data_class`.
- **Yii2 RBAC**: `can('…')` and `'roles' => [...]`, from `createPermission()` / `createRole()` calls and `rbac/items.php`.
- **Yii3 params**: `$params['…']`, from the top-level keys of `config/**/params*.php`.

### 8. MCP Context Server for Zed Agent & Claude Code (`G5`)
11 MCP tools over stdio (`phppilot mcp`). Output is compact JSON with paths relative to the project root. List tools return `{total, offset, returned, items}` and take `limit` (default 50, max 500) and `offset`; `schema` and `models` return a summary with counts on a large project until you pass `table` or `name`.
- `routes` — unified route table across Yii3, Yii2, Symfony, and Laravel (with opt-in `runtime: true` console mode). The static Laravel table reads the project's own route files, including `Route::resource` / `apiResource` / `match`; routes registered by vendor packages only appear with `runtime: true`.
- `schema` — database tables and columns parsed from Doctrine, Yii2, Yii3, and Laravel migrations, applied in file-name order (`dropColumn` and `renameColumn` are followed; indexes and foreign keys are not listed as columns). A table that has a mapped entity or model but no migration is built from the entity's columns.
- `models` — ActiveRecord, Doctrine ORM Entities, and Laravel Eloquent models with columns and relations.
- `module` — vertical slice for a feature/module (models, controllers, views, routes, migrations, tests).
- `config` — configuration keys and parameters with file and line locations.
- `commands` — console commands (`#[AsCommand]`, Laravel `$signature`, Yii commands).
- `quality` — executes and parses JSON output from `phpstan`, `psalm`, `phpcs`, `pint`, and `php-cs-fixer` in check-only mode. Takes `paths` and `tools`; each tool is killed after `PHPPILOT_TOOL_TIMEOUT_SECS` (default 300). See *Host or container* below for where the tools run.
- `branch_review` — `git diff` against a base branch plus `quality` on all modified PHP files.
- `services` — Symfony services from the YAML config, and event listeners, event subscribers and Messenger handlers declared in `src/`.
- `tests` — runs Pest, PHPUnit or Codeception for one file, one test (`path`, `filter`) or the whole suite, and returns pass/fail, the result lines and the end of the output.
- `logs` — the last lines of the newest application log (`var/log`, `storage/logs`, `runtime/logs`), optionally only lines containing a text such as `ERROR`.

### 9. Codeception, Container Tasks, and Xdebug Configuration (`G6`, `G7`, `G8`)
- **`.zed/tasks.json`**: generates Codeception (`codecept test $ZED_SYMBOL`, per-suite tasks from `tests/*.suite.yml`), Pest, PHPUnit, Pint, PHP-CS-Fixer, PHPStan, Psalm, framework console, and Composer tasks — automatically wrapped for **Laravel Sail** (`./vendor/bin/sail`), **DDEV** (`ddev exec`), **Lando** (`lando`), or **Docker Compose** (`docker compose exec <service>`). Sail is used only when a compose file defines its `laravel.test` service; the `laravel/sail` package alone, which every Laravel skeleton requires, is not enough.
- **Running a Cest test**: the run icon in the gutter comes from the `php` extension's `runnables.scm`, which matches classes named `*Test`, and another extension cannot add queries to the PHP language. For `*Cest` classes PHPPilot offers two code actions instead, with the cursor in a test method: *Run Codeception test `LoginCest::tryToLogin`* and *Run all Codeception tests in `LoginCest`*. The result arrives as a notification and the full output goes to the language server log.
- **`.zed/debug.json`**: generates Zed `Xdebug` scenarios with `pathMappings` for Sail (`"/var/www/html": "$ZED_WORKTREE_ROOT"`), Docker Compose (auto-detecting the container mount path from `volumes:`), DDEV, and Lando, while preserving any scenario edited by the user.

---

## Installation & Usage

### Install the extension

Until the extension is in the registry, install it from a clone:

1. `git clone https://github.com/KalimeroMK/zed-phppilot.git`
2. In Zed run `zed: install dev extension` and pick the `extension/` directory.

On first use the extension downloads the `phppilot` binary for the platform from the [latest release](https://github.com/KalimeroMK/zed-phppilot/releases/latest) (Linux x86_64 and aarch64, macOS Apple Silicon and Intel, Windows x86_64). In a remote project the binary is downloaded on the server. A `phppilot` on `PATH`, or `lsp.phppilot.binary.path` in the settings, is used instead when present.

### Build from Source
```bash
cargo build --release -p phppilot
cargo build --release -p zed_phppilot --target wasm32-wasip2
```

### Bootstrap a PHP Project

Zed offers the setup once when it opens a PHP project that has none. Started that way it stays inside the project: it writes `.zed/settings.json`, `.zed/tasks.json` and `.zed/debug.json`, reads nothing from your home directory (no licence key lookup) and leaves your own Zed settings alone, listing the extensions to add to `auto_install_extensions` instead. Run it from a terminal for the rest:

```bash
# Interactive setup (prompts for Intelephense Premium key or falls back to Free)
phppilot setup --project /path/to/php-project

# Non-interactive setup with explicit key (or omit --intelephense-key for Free mode)
phppilot setup --project /path/to/php-project --intelephense-key YOUR_KEY --non-interactive
```

Setup enables Intelephense and PHPPilot and disables Phpactor, because Zed merges the answers of every enabled language server and two general PHP servers show each hover and completion twice. Pass `--with-phpactor` to enable it as well (for its PHPStan / Psalm diagnostics and refactorings).

#### Remote projects

In a remote project `phppilot` runs on the server, but Zed reads `auto_install_extensions` from the settings of the machine that runs its UI. On a host with no Zed settings file that was reached over SSH (or that has `~/.zed_server`), setup leaves the user settings alone and prints the lines to add locally instead. `--skip-user-settings` forces the same behaviour. The Intelephense licence file belongs on the server: `~/intelephense/licence.txt`.

#### Host or container

`quality`, `branch_review`, `routes` with `runtime: true`, the Codeception code actions and the PHPStan diagnostics run the project's own tools. They run on the host when it has `php`, and inside the project's container (Sail, DDEV, Lando, `docker compose exec -T <service>`) when it does not. Set `PHPPILOT_EXEC=host` or `PHPPILOT_EXEC=container` to decide yourself, for example in the `env` of `context_servers.phppilot`. Paths reported from inside the container are mapped back to project-relative paths.

The Linux release binaries are statically linked (musl), so they run on hosts with an older glibc.

### Use the MCP server in Zed

The extension registers the language server only: Zed's registry no longer takes extensions that provide an MCP server. `phppilot setup` adds the server to the project instead, as `context_servers.phppilot` in `.zed/settings.json`:

```json
"context_servers": {
  "phppilot": { "command": "phppilot", "args": ["mcp"] }
}
```

The command is the path of the binary that ran the setup. If that was the copy the extension downloaded, the path changes when the extension updates the binary; run the setup again, or put `phppilot` on `PATH`.

### Use with Claude Code
```bash
claude mcp add phppilot -- /path/to/phppilot mcp --project /path/to/php-project
```

### Zed Extension Registry Entry (`zed-industries/extensions`)
```toml
[phppilot-lsp]
submodule = "extensions/phppilot-lsp"
path = "extension"
version = "0.4.1"
```

---

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The tests under `server/tests/` drive `phppilot lsp` and `phppilot mcp` over stdio against the fixture projects in `server/tests/fixtures/`. `p7_regressions.rs` holds one test per defect found on a real application, and `p8_features.rs` covers references, rename, outline and the string-literal resolvers. `PLAN.md` records the design, the verified facts about Zed's extension API, and what is still open.

---

## License

MIT — Copyright (c) 2026 Zoran Bogoevski ([KalimeroMK](https://github.com/KalimeroMK)).
