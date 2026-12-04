# PHPPilot for Zed

PHP, **Yii2**, **Yii3**, **Symfony**, and **Laravel** framework intelligence, static MCP context server, Codeception & container task runner, Xdebug configuration generator, and zero-config project bootstrapper for [Zed](https://zed.dev/) — written entirely in Rust.

Designed for both local development and **Zed Remote Development** (`zed ssh://user@host/path/to/project`), where the UI runs on your Mac and `phppilot` runs directly next to the code on the remote server.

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

### 5. MCP Context Server for Zed Agent & Claude Code (`G5`)
8 static-first MCP tools over stdio (`phppilot mcp`). Output is compact JSON with paths relative to the project root. List tools return `{total, offset, returned, items}` and take `limit` (default 50, max 500) and `offset`; `schema` and `models` return a summary with counts on a large project until you pass `table` or `name`.
- `routes` — unified route table across Yii3, Yii2, Symfony, and Laravel (with opt-in `runtime: true` console mode). The static Laravel table reads the project's own route files, including `Route::resource` / `apiResource` / `match`; routes registered by vendor packages only appear with `runtime: true`.
- `schema` — database tables and columns parsed from Doctrine, Yii2, Yii3, and Laravel migrations, applied in file-name order (`dropColumn` and `renameColumn` are followed; indexes and foreign keys are not listed as columns). A table that has a mapped entity or model but no migration is built from the entity's columns.
- `models` — ActiveRecord, Doctrine ORM Entities, and Laravel Eloquent models with columns and relations.
- `module` — vertical slice for a feature/module (models, controllers, views, routes, migrations, tests).
- `config` — configuration keys and parameters with file and line locations.
- `commands` — console commands (`#[AsCommand]`, Laravel `$signature`, Yii commands).
- `quality` — executes and parses JSON output from `phpstan`, `psalm`, `phpcs`, `pint`, and `php-cs-fixer` in check-only mode. Takes `paths` and `tools`; each tool is killed after `PHPPILOT_TOOL_TIMEOUT_SECS` (default 300). See *Host or container* below for where the tools run.
- `branch_review` — `git diff` against a base branch plus `quality` on all modified PHP files.

### 6. Codeception, Container Tasks, and Xdebug Configuration (`G6`, `G7`, `G8`)
- **`.zed/tasks.json`**: generates Codeception (`codecept test $ZED_SYMBOL`, per-suite tasks from `tests/*.suite.yml`), Pest, PHPUnit, Pint, PHP-CS-Fixer, PHPStan, Psalm, framework console, and Composer tasks — automatically wrapped for **Laravel Sail** (`./vendor/bin/sail`), **DDEV** (`ddev exec`), **Lando** (`lando`), or **Docker Compose** (`docker compose exec <service>`). Sail is used only when a compose file defines its `laravel.test` service; the `laravel/sail` package alone, which every Laravel skeleton requires, is not enough.
- **Running a Cest test**: the run icon in the gutter comes from the `php` extension's `runnables.scm`, which matches classes named `*Test`, and another extension cannot add queries to the PHP language. For `*Cest` classes PHPPilot offers two code actions instead, with the cursor in a test method: *Run Codeception test `LoginCest::tryToLogin`* and *Run all Codeception tests in `LoginCest`*. The result arrives as a notification and the full output goes to the language server log.
- **`.zed/debug.json`**: generates Zed `Xdebug` scenarios with `pathMappings` for Sail (`"/var/www/html": "$ZED_WORKTREE_ROOT"`), Docker Compose (auto-detecting the container mount path from `volumes:`), DDEV, and Lando, while preserving any scenario edited by the user.

---

## Installation & Usage

### Build from Source
```bash
cargo build --release -p phppilot
cargo build --release -p zed_phppilot --target wasm32-wasip2
```

### Bootstrap a PHP Project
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

`quality`, `branch_review`, `routes` with `runtime: true` and the Codeception code actions run the project's own tools. They run on the host when it has `php`, and inside the project's container (Sail, DDEV, Lando, `docker compose exec -T <service>`) when it does not. Set `PHPPILOT_EXEC=host` or `PHPPILOT_EXEC=container` to decide yourself, for example in the `env` of `context_servers.phppilot`. Paths reported from inside the container are mapped back to project-relative paths.

The Linux release binaries are statically linked (musl), so they run on hosts with an older glibc.

### Use with Claude Code
```bash
claude mcp add phppilot -- /path/to/phppilot mcp --project /path/to/php-project
```

### Zed Extension Registry Entry (`zed-industries/extensions`)
```toml
[phppilot]
submodule = "extensions/phppilot"
path = "extension"
version = "0.1.1"
```

---

## License

MIT — Copyright (c) 2026 Zoran Bogoevski ([KalimeroMK](https://github.com/KalimeroMK)).
