# PHPPilot for Zed: implementation plan

Status: P1–P5 implemented in Rust (`KalimeroMK/zed-phppilot`) and exercised against real applications on the server (see 15). Not done: P0 (gap log), the manual check in a real Zed (local and remote), a published release, and the registry PR (P6). Written 2026-12-04.
Owner: KalimeroMK. Reference implementation: `/srv/code/PHPPilot` (github.com/KalimeroMK/PHPPilot).

---

## 0. How to use this document

This plan is written for an AI coding agent that has none of the conversation
behind it. Read the whole document before writing any code.

- **Section 3 is verified.** Every fact there was checked against source code or
  official docs on the date above, with the file and line it came from. Do not
  re-derive these facts and do not contradict them without new evidence.
- **Items marked `VERIFY` are not confirmed.** Check them before you rely on them,
  and record what you found in section 13.
- **Do not rebuild what already exists.** Section 4.1 lists what other projects
  already ship. Configuring them is in scope. Reimplementing them is not.
- **Each phase in section 9 has acceptance criteria.** A phase is done when every
  criterion holds, not when the code compiles.
- **Section 12 lists decisions only the owner makes.** If you reach one, stop and ask.

---

## 1. Goal

Make Zed a PhpStorm replacement for PHP work, in particular in Zed's remote mode,
where the project lives on a server and the Mac runs only the editor UI. This
is the same split the owner uses today with PhpStorm and JetBrains Gateway.

Two halves:

1. **Install and configure what Zed's ecosystem already has**, automatically and
   with consent, so a PHP project works the first time it is opened.
2. **Build only what is missing**: Yii2, Yii3 and Symfony framework intelligence
   for the editor and for the AI agent, Codeception support, commands that run
   inside the project's container, and debug configurations with correct path
   mappings.

---

## 2. Background

### 2.1 The reference implementation

PHPPilot is a Sublime Text package, written in Python, that already contains most
of the framework logic this plugin needs. It is the reference for behaviour, not
code to copy line by line: it reads PHP with regular expressions, which is good
enough for go-to-definition but not for references or rename.

Modules worth reading, with the functions that matter:

| File | What to take from it |
|---|---|
| `php_frameworks.py:28` `detect_php_framework` | Framework detection order: `artisan` → `bin/console` → `yii` / `yii.bat` (with `yiisoft/yii-runner` in composer.json meaning Yii3), then composer.json package names |
| `php_frameworks.py:123` `resolve_yii_alias` | Yii alias resolution (`@app`, `@web`, …) |
| `php_frameworks.py:141` `resolve_extended` | Cmd+Click targets for Symfony and Yii calls |
| `php_frameworks.py:331` `symfony_routes` | Symfony routes from `#[Route]` attributes and YAML |
| `framework_nav.py:39` `detect_framework`, `:229` `find_root` | Walking up to the framework root, so a modular app resolves against the real root |
| `framework_nav.py` (whole file, 1,153 lines) | Laravel navigation. Not needed here (see 4.1) but shows the call patterns |
| `php_debug.py:119` `build_configurations`, `:210` `merge_configurations` | Debug configurations per project shape, and merging that never overwrites an entry the user edited |
| `laravel_artisan.py` | `@model` from migrations, `@routes`, `@module` for the agent |
| `php_quality.py` | Running pint / phpstan / php-cs-fixer through `vendor/bin` and parsing their output |

Tests that describe the expected behaviour, and should become test cases here:
`tests/test_symfony_yii_support.py`, `tests/test_framework_nav.py`,
`tests/test_php_debug.py`, `tests/test_laravel_artisan.py`,
`tests/test_at_model_routes.py`.

### 2.2 Why not keep Sublime

Sublime is closed source and has no remote filesystem API, so it cannot be split
into a server half and a UI half the way JetBrains split their IDE for Gateway.
Zed already ships that split. See 3.1.

---

## 3. Verified facts

### 3.1 Zed

| Fact | Source |
|---|---|
| Remote development is built in. A daemon runs the project on the server; the local Zed is the UI. Language servers run on the remote host in a remote project | `zed-industries/zed`: `crates/remote_server` (Cargo description "Daemon used for remote editing"), `crates/remote_server/src/headless_project.rs` |
| The editor is GPL-3.0-or-later; the GPUI UI library is Apache-2.0 | `crates/editor/Cargo.toml`, `crates/gpui/Cargo.toml` |
| **An extension cannot depend on another extension.** The manifest has no dependency field | `crates/extension/src/extension_manifest.rs` |
| `auto_install_extensions` exists, but it is a **user** setting, not a project one. It lives in `SettingsContent.extension`; `ProjectSettingsContent` has no `extension` field | `crates/extension_host/src/extension_settings.rs:16`, `crates/settings_content/src/settings_content.rs:347`, `crates/settings_content/src/project.rs` |
| A project's `.zed/settings.json` can set `lsp`, language settings (including `language_servers` per language), `dap`, `context_servers` and `terminal` | `crates/settings_content/src/project.rs` (`ProjectSettingsContent`) |
| What an extension can implement: language server command, initialization options, workspace configuration, completion and symbol labels, context server (MCP) command and configuration, debug adapter binary and locators, slash commands, docs indexing | `crates/extension_api/src/extension_api.rs` |
| What an extension **cannot** do: custom panels, its own command palette entries, reacting to file events. Everything user-facing must go through LSP, MCP, tasks or the debugger | same file, by absence |
| Helpers available to extensions: `zed::latest_github_release`, `zed::download_file`, `zed::npm_install_package` | used by `zed-extensions/php`, `src/language_servers/phpactor.rs:37-63` |
| Zed sends `workspace/willRenameFiles` when a file is moved or renamed in the project panel | `crates/project/src/lsp_store.rs:12021`, `:12062` |
| Zed handles `window/showMessageRequest`, so a language server can ask the user a question with buttons | `crates/project/src/lsp_store.rs:1250` |
| An extension in the registry may live in a subdirectory of its repository (`path = "..."` in `extensions.toml`) | `zed-industries/extensions/extensions.toml`, entry `phpmago-lsp` (`path = "php-mago"`) |

### 3.2 Extensions that already exist

IDs are from `zed-industries/extensions/extensions.toml`. The index had 1,616
entries on the date above.

| Extension id | Version | Repository | What it gives |
|---|---|---|---|
| `php` | 0.5.4 | `zed-extensions/php` | Language servers **PhpTools, Intelephense, Phpactor, PHPantom**. An **Xdebug** debug adapter. `runnables.scm` + `tasks.json` that run PHPUnit and Pest for a method, a file, or everything. `debugger.scm` for inline variable values. Downloads `phpactor.phar` from GitHub releases if `phpactor` is not on PATH (`src/language_servers/phpactor.rs:23-63`); installs Intelephense through npm |
| `laravel` | 0.7.6 | `mike-bronner/zed-laravel` | **Laravel Community Edition.** Static, tree-sitter based LSP: go-to-definition for views, components, routes, config, translations, env, assets, middleware, bindings, Artisan commands; hover; find references (vendor included); rename (routes, classes, database columns with their migration); code lens; completion; diagnostics; quick actions; outline. Never runs the app |
| `laravel-official` | 0.1.0 | `laravel/zed-extension` (MIT) | Wraps the official Laravel LSP (`github.com/laravel/lsp`). Boots the app through `artisan tinker` |
| `blade` | 0.2.9 | `bajrangCoder/zed-laravel-blade` | Blade syntax |
| `twig` | 0.3.0 | `YussufSassi/zed-twig` | Twig syntax |
| `phpcs` | 0.4.5 | `mike-bronner/zed-phpcs-lsp` | PHP_CodeSniffer |
| `psalm` | 0.0.2 | `sebcode/psalm-zed` | Psalm |
| `phpmago-lsp` | 0.1.0 | `LirimSakura/zed-php-mago` | Mago |
| `composer-lsp` | 0.2.6 | `BastenIT/zed-composer-support` | Packagist links and version hints in composer.json |

> **Naming trap.** The Laravel Community Edition extension has id `laravel` and
> registers a language server named **`laravel-lsp`**. The official extension has
> id `laravel-official` and registers a language server named **`laravel`**.
> Extension ids go in `auto_install_extensions`; language server names go in
> `language_servers`. Mixing them up enables the wrong server.
> Sources: `extension.toml` in each repository.

Both Laravel extensions answer the same requests. Their own README says not to
run both at once, or every hover and completion appears twice.

**False friends** in the index, not PHP: `pest` is the Rust Pest parser grammar
(`pest-parser/zed-pest`), `stan` is the Stan modelling language
(`WardBrian/zed-stan-extension`).

### 3.3 Phpactor

`phpactor/phpactor`, MIT, 1,934 stars, last push 2026-11-22. One of the four
servers in the `php` extension.

| Capability | Source |
|---|---|
| Diagnostics from PHPStan, Psalm, Mago, PHP-CS-Fixer, PHP_CodeSniffer | `lib/Extension/LanguageServerPhpstan`, `LanguageServerPsalm`, `LanguageServerMago`, `LanguageServerPhpCsFixer`, `PhpCodeSniffer` |
| PHPStan settings keys: `language_server_phpstan.enabled`, `.bin`, `.level`, `.config`, `.mem_limit`, `.editor_mode`, `.severity`, `.tmp_file_disabled` | `lib/Extension/LanguageServerPhpstan/LanguageServerPhpstanExtension.php:25-32` |
| Code actions: ExtractConstant, ExtractExpression, ExtractMethod, GenerateConstructor, GenerateDecorator, GenerateMember, ImportName, OverrideMethod, PropertyAccessGenerator, CreateClass, CorrectUndefinedVariable, ReplaceQualifierWithImport, plus transformers (ClassNameFixer, RemoveUnusedImports, UpdateReturnType, AddOverrideAttribute, docblock updates) | `lib/Extension/LanguageServerCodeTransform/CodeAction/`, `*Transformer.php` |
| **Moving or renaming a class file updates its namespace and every reference**, through `workspace/willRenameFiles` | `lib/Extension/LanguageServerRename/Handler/FileRenameHandler.php:34`, `lib/Rename/Adapter/ClassMover/FileRenamer.php` |
| Symfony container: completion of service ids and parameters from the compiled container XML | `lib/Extension/Symfony/` (`XmlSymfonyContainerInspector`, `SymfonyContainerCompletor`) |

### 3.4 For the AI agent

| Project | What it is |
|---|---|
| `laravel/boost` (MIT, 3,701 stars, push 2026-12-01) | A Composer package that runs an MCP server inside a Laravel app. Tools: BrowserLogs, DatabaseConnections, DatabaseQuery, DatabaseSchema, GetAbsoluteUrl, LastError, ReadLogEntries, RecordRule, SearchDocs, Tinker. Needs the app to boot |
| `symfony/mcp-sdk` (45 stars) | An SDK for writing MCP servers in PHP. Not a Symfony introspection server |
| `ArtMin96/yii2-mcp-server`, `codeChap/mcp-server-yii2-ai-boost` (~12 stars each) | Small Yii2-only MCP servers |
| Yii3 | Nothing found |

---

## 4. Scope

### 4.1 Reuse: install and configure, never reimplement

| Need | Provided by |
|---|---|
| PHP language server: completion, definition, references, rename, symbols, type definition, implementations | `php` extension: **Intelephense** (Premium when a valid `licenceKey` is provided, automatically falling back to Intelephense Free when missing or invalid) + **Phpactor** (optional / alongside for refactorings and static analyser diagnostics) |
| Refactorings (extract method, generate constructor/accessors, …) | Phpactor (or Intelephense Premium code actions) |
| PHPStan / Psalm / Mago / PHP-CS-Fixer / PHPCS diagnostics in the editor | Phpactor, configured through `lsp.phpactor`. PHPStan also by PHPPilot since 17 |
| Namespace and references updated when a class file moves | Phpactor + Zed's `willRenameFiles`. Also by PHPPilot since 17 |
| Symfony service ids and parameters | Phpactor |
| Xdebug step debugging | `php` extension |
| Run PHPUnit / Pest for a method, file, or all | `php` extension |
| Laravel editor intelligence | `laravel` (Community Edition) **or** `laravel-official`, never both |
| Laravel intelligence for the agent | `laravel/boost` (Composer, opt-in) |
| Blade and Twig syntax | `blade`, `twig` |
| Remote development, agents, inline assist, terminal | built into Zed |

### 4.2 Build: the gaps

| Id | Gap | Why it is a gap |
|---|---|---|
| G1 | **Bootstrap**: detect the project, install the extensions from 4.1, write project settings | Zed extensions cannot depend on each other (3.1) |
| G2 | **Yii2 editor support** | Nothing exists for Zed |
| G3 | **Yii3 editor support** | Nothing exists for Zed |
| G4 | **Symfony editor support**, without services | Phpactor covers only the container |
| G5 | **MCP server for Symfony and Yii**: "Boost for Symfony and Yii" | Only an SDK and two small Yii2 servers exist |
| G6 | **Codeception** runnables and tasks | The `php` extension knows only PHPUnit and Pest |
| G7 | **Commands inside the project's container** (Sail, DDEV, Lando, `docker compose exec`) | The `php` tasks run `./vendor/bin/phpunit` directly |
| G8 | **`.zed/debug.json` generator** with path mappings for Sail and Docker | The adapter exists; the per-project configuration does not |

### 4.3 Non-goals

- A database tool. Point users to TablePlus or DBeaver.
- Laravel editor features. Covered by the two Laravel extensions.
- Generic PHP language server features. Covered by Phpactor.
- Any refactoring Phpactor already provides.
- A debug adapter. The `php` extension has one.
- Giving the agent the live debugger state. The extension API has no access to
  Zed's debugger (3.1). Research item only, see 11.

---

## 5. Architecture

### 5.1 Components

```
Zed (on the Mac)                        Server (or local machine)
┌─────────────────────────┐            ┌──────────────────────────────────────────┐
│ phppilot extension      │  launches  │ phppilot (native Rust binary)            │
│ (Rust → WASM, small)    │ ─────────► │   phppilot lsp     language server       │
│  - downloads the binary │            │   phppilot mcp     MCP server for agents │
│  - registers the LSP    │            │   phppilot setup   bootstrap (G1)        │
└─────────────────────────┘            │ alongside: phpactor, laravel-lsp, ...    │
                                       └──────────────────────────────────────────┘
```

In a remote project Zed starts language servers on the remote host (3.1), so the
`phppilot` binary runs next to the code. Static indexing and LSP/MCP features
need no local PHP installation; PHP (≥ 8.2) is only invoked when executing the
project's own CLI tools (`artisan`, `bin/console`, `yii`, `phpstan`, `pint`, …).

### 5.2 Repository layout (monorepo, Cargo workspace)

```
/srv/code/zed/phppilot/
  PLAN.md                    this file
  README.md
  Cargo.toml                 workspace root (members = ["extension", "server"])
  extension/                 the Zed extension (registry entry uses path = "extension")
    extension.toml
    Cargo.toml               cdylib compiled to wasm32-wasip2
    src/lib.rs
    languages/               only if we add queries, e.g. Codeception runnables
  server/                    native Rust binary: phppilot (lsp | mcp | setup)
    Cargo.toml
    src/
      main.rs                CLI dispatcher (lsp, mcp, setup)
      lib.rs
      lsp/                   on top of tower-lsp + lsp-types
      mcp/                   JSON-RPC 2.0 MCP server over stdio
      setup/                 G1 bootstrap + tree-sitter-json JSONC editor
      framework/
        detect.rs
        yii2/  yii3/  symfony/  laravel/
      parse/                 tree-sitter-php, tree-sitter-json, serde_yaml
      index/                 per-project cache keyed by file mtime
    tests/
      fixtures/              minimal Laravel, Symfony, Yii2, Yii3 projects
  .github/workflows/
```

### 5.3 Technology

Owner decision (12): **full Rust** for both the extension and the server.

- The extension is a small Rust `cdylib` targeting `wasm32-wasip2` on
  `zed_extension_api = "0.7.0"`: it downloads the platform binary from GitHub
  releases (or uses `phppilot` on `PATH`) and registers the LSP and context
  server commands.
- The server is a single static Rust binary (`phppilot`) built on
  `tree-sitter-php` (fast, fault-tolerant AST parsing on incomplete buffers, the
  same approach as `mike-bronner/zed-laravel`), `tree-sitter-json` (comment-preserving
  JSONC editing, matching Zed's own `crates/settings_json`), `serde_yaml`, and
  `tower-lsp`.
- Static features work even on hosts or containers where PHP is not on the
  default `PATH`; external project commands target PHP ≥ 8.2.

---

## 6. G1: bootstrap

The extension cannot install other extensions (3.1). Bootstrapping therefore has
three layers.

### 6.1 The extension

On `language_server_command` (and `context_server_command`), if `phppilot` is
not overridden via `lsp.phppilot.binary` or present on `PATH`, download the
matching platform archive (`phppilot-<target>.tar.gz` / `.zip`) from the GitHub
release matching the extension version (`zed::latest_github_release`,
`zed::download_file`, `zed::make_file_executable`), cache it under the
extension work directory, and return `<path>/phppilot lsp` (or `<path>/phppilot mcp`
for the context server).

### 6.2 The language server asks once

On `initialized`, if the project has not been set up (no marker, see 6.4),
send `window/showMessageRequest` (supported, 3.1):

> PHPPilot: this is a **Symfony** project. Set up Zed for it?
> [Set up] [Not now] [Never for this project]

`Set up` runs the same code as `phppilot setup` with `project_only` (see 19): only
the project's `.zed/` files are written. `Never` writes the marker with
`"declined": true`.

### 6.2.1 Intelephense Premium license prompt and Free fallback

- **Discovery order**: `phppilot setup` checks for an existing Intelephense
  license key in:
  1. CLI flag `--intelephense-key <KEY>`
  2. Environment variable `INTELEPHENSE_LICENCE_KEY` (or `INTELEPHENSE_LICENSE_KEY`)
  3. `~/intelephense/licence.txt` or `~/.config/intelephense/licence.txt`
  4. Existing Zed `settings.json` (`lsp.intelephense.initialization_options.licenceKey`)
  5. Sublime Text `Packages/User/LSP-intelephense.sublime-settings`
- **Interactive prompt**: When `phppilot setup` runs in an interactive terminal
  and no key is found, it prompts:
  `Enter Intelephense Premium licence key (or press Enter for Free version):`
- **Validation and Free fallback**:
  - A key is validated (trimmed ASCII alphanumeric key matching Intelephense's
    key format; if a file path is given, its contents are read and validated).
  - If the key is **valid**, `phppilot setup` saves it to `~/intelephense/licence.txt`
    and writes `"licenceKey"` into `lsp.intelephense.initialization_options`
    (which Zed passes in the LSP `initialize` request, where Intelephense expects
    it). The Zed extension also implements
    `language_server_additional_initialization_options` (`crates/extension_api/src/extension_api.rs:106`)
    for target `"intelephense"` to inject `{"licenceKey": "<key>"}` whenever a
    valid key is present.
  - If the key is **missing, empty, or invalid**, `phppilot` logs a clear notice,
    omits `licenceKey` from `initialization_options` (so Intelephense never
    shows a failed-activation error on startup), and configures **Intelephense
    Free** automatically.
- **Blade exclusion**: In both Premium and Free modes, `lsp.intelephense.settings.files.exclude`
  includes `"**/*.blade.php"` (porting `/srv/code/PHPPilot/README.md:862-887`) so
  Intelephense does not report false syntax errors on Blade templates.

### 6.3 What setup does

1. **Detect** the framework (port `detect_php_framework`, 2.1), the test runner
   (`vendor/bin/pest`, `vendor/bin/phpunit`, `vendor/bin/codecept`), the
   container (`laravel/sail` in composer.json, `.ddev/`, `.lando.yml`, a Compose
   file), and the quality tools (`phpstan.neon*`, `psalm.xml*`, `.php-cs-fixer*.php`,
   `pint.json`, `phpcs.xml*`, `mago.toml`).
2. **User settings** (`$XDG_CONFIG_HOME/zed/settings.json` or
   `~/.config/zed/settings.json` on Linux/FreeBSD, `~/.config/zed/settings.json`
   on macOS, `%APPDATA%\Zed\settings.json` on Windows — verified, see 13):
   add the needed ids to `auto_install_extensions`: always `php`; `blade` for
   Laravel; `twig` for Symfony; `laravel` **or** `laravel-official` for Laravel
   (default: `laravel`, the static one, matching how PHPPilot works). Rules:
   - The file is JSON with comments (JSONC). Edit it using `tree-sitter-json`
     byte-range replacement without destroying comments or formatting (the same
     method Zed uses in `crates/settings_json/src/settings_json.rs`, see 13).
   - Write a timestamped backup first. Show the diff in the message before writing.
   - Never set an id the user already set to `false`.
3. **Project settings** (`.zed/settings.json`, project scoped, 3.1):
   - `languages.PHP.language_servers`: `["intelephense", "phppilot", <laravel server>, "phpactor", "!phptools", "!phpantom", "..."]` (or with `"!phpactor"` if the user prefers Intelephense alone without Phpactor),
     where `<laravel server>` is `laravel-lsp` for Community Edition or `laravel`
     for the official one (naming trap, 3.2). Also configure `languages.Twig.language_servers`
     and `languages.YAML.language_servers` to include `"phppilot"` and `"..."`
     for Symfony projects (verified key path, see 13).
   - `lsp.intelephense`:
     - `initialization_options`: includes `"licenceKey": "<key>"` **only** when a valid Premium key is present; omitted for Free mode (6.2.1).
     - `settings`: `{"files": {"exclude": ["**/vendor/**/.git/**", "**/*.blade.php"]}}`.
   - `lsp.phpactor.initialization_options`: enable the analysers the project
     actually configures (verified keys, see 13):
     - `language_server_phpstan.enabled: true` when `phpstan.neon*` exists
     - `language_server_psalm.enabled: true` when `psalm.xml*` exists
     - `language_server_php_cs_fixer.enabled: true` when `.php-cs-fixer*.php` exists
     - `language_server_mago.enabled: true` when `mago.toml` exists
     - `php_code_sniffer.enabled: true` when `phpcs.xml*` or `.phpcs.xml*` exists
   - `context_servers.phppilot`: `{"command": "<path>/phppilot", "args": ["mcp"], "remote": true}` (G5; `"remote": true` runs the context server on the SSH host in remote projects, verified in `crates/settings_content/src/project.rs:435`).
4. **Composer, only with explicit consent.** For Laravel, offer
   `composer require laravel/boost --dev` and `php artisan boost:install`. Never
   run Composer or npm in a user's project without a click that says so.
5. **Tasks and debug** (G7, G8): write `.zed/tasks.json` and `.zed/debug.json`.

### 6.4 Idempotence and respect for the user

- Marker: `.zed/phppilot.json` with the version that wrote the settings and a
  list of the keys it owns.
- Every entry PHPPilot writes carries a marker (`"phppilot": true` where the
  format allows extra keys), the same pattern as
  `php_debug.merge_configurations` (2.1). Re-running refreshes PHPPilot's own
  entries and never touches one the user wrote or edited, even with the same name.
- Running setup twice in a row changes nothing the second time.

### 6.5 Acceptance

- Opening a fresh Laravel, Symfony, Yii2 and Yii3 fixture each shows exactly one
  setup prompt; accepting it results in the right extensions in
  `auto_install_extensions` and a working `.zed/settings.json`.
- Comments in the user's settings survive. A backup exists.
- The two Laravel servers are never enabled together.
- A second run reports no changes.

---

## 7. G2–G8: feature specifications

Each LSP feature below must work on both a local and a remote project.

### 7.1 G2: Yii2

| Pattern | Capability | Target |
|---|---|---|
| `Yii::getAlias('@app/…')`, any `'@alias/…'` string | definition, completion, hover | Resolved path, aliases from config `aliases` and the defaults (`@app`, `@web`, `@webroot`, `@runtime`, `@vendor`). Port `resolve_yii_alias` (2.1) |
| `$this->render('view')`, `renderPartial`, `renderAjax` in a controller | definition, completion, diagnostic if missing, quick action "create view" | `views/<controller-id>/view.php`, module-aware |
| `Url::to(['site/index'])`, `Url::toRoute`, `redirect([...])` | definition, completion | The controller action method |
| `Yii::t('category', 'message')` | definition, completion, diagnostic if missing | `messages/<lang>/category.php` |
| `Yii::$app->componentId` | definition, completion, hover | The component in `config/web.php` / `config/console.php` / common config |
| ActiveRecord `$model->column` | completion, hover | Columns from migrations, falling back to `@property` docblocks |

### 7.2 G3: Yii3

| Pattern | Capability | Target |
|---|---|---|
| `Route::get(...)->name('x')` in `config/routes.php` (and other route files) | indexed | Route table |
| `$urlGenerator->generate('x')` | definition, completion, diagnostic if missing | The route definition |
| `$this->viewRenderer->render('index')`, `withViewPath` | definition, completion | The view file |
| DI config in `config/common/di/*.php`, `config/web/di/*.php` | definition from an injected interface to its definition | The array entry |
| Translator `$translator->translate('id', category: ...)` | definition, completion | Message source |
| Yii3 Active Record (owner maintains a fork at `/srv/code/yii/active-record`) | completion, hover | Columns from migrations |

Detection: `yiisoft/yii-runner` in composer.json (2.1).

### 7.3 G4: Symfony, without services

| Pattern | Capability | Target |
|---|---|---|
| `#[Route('/path', name: 'x')]`, `config/routes/*.yaml`, XML and PHP route config | indexed | Route table. Port `symfony_routes` (2.1) |
| `path('x')`, `url('x')`, `redirectToRoute('x')`, `generateUrl('x')`, Twig `path()` / `url()` | definition, completion, diagnostic if missing | Controller action or route config |
| `$this->render('x.html.twig')`, Twig `{% include %}`, `{% extends %}`, `{% embed %}` | definition, completion, diagnostic if missing, quick action "create template" | `templates/…`, bundle namespaces `@Bundle/…` |
| `trans('id')`, Twig `|trans`, `{% trans %}` | definition, completion, diagnostic if missing | `translations/*.yaml|xlf|php` |
| `%param%` in YAML, `getParameter('x')` | definition, completion | `config/services.yaml` / `parameters` |
| Doctrine entity ↔ repository | definition both ways | `#[ORM\Entity(repositoryClass: …)]` |
| Console command names in `#[AsCommand(name: …)]` | completion in tasks, workspace symbols | The command class |

The language server attaches to PHP, Blade, Twig and YAML files via
`[language_servers.phppilot]` in `extension/extension.toml` using
`languages = ["PHP", "Blade", "Twig", "YAML"]` and
`language_ids = { PHP = "php", Blade = "blade", Twig = "twig", YAML = "yaml" }`
(verified, see 13).

### 7.4 G5: MCP server for the agent

Tools, all static by default, with an opt-in runtime mode that calls the
framework's console:

| Tool | Returns |
|---|---|
| `routes` | Route table: name, path, methods, handler |
| `schema` | Tables and columns from migrations (Doctrine migrations, Yii migrations, Laravel migrations) |
| `models` | Entities / ActiveRecord / Eloquent classes with columns and relations |
| `module` | One feature's vertical slice: models, controllers, views, routes, tests |
| `config` | A config value and where it is defined |
| `commands` | Console commands with their arguments |
| `quality` | Findings from the project's own phpstan / psalm / phpcs / pint, parsed (port `php_quality.py`) |
| `branch_review` | `git diff` against a base branch plus `quality` on the changed files |

Laravel: Boost covers the runtime side; PHPPilot also provides the static
Laravel fallback (`models`/`schema` from migrations, `routes`, `module` when the
app will not boot, ported from `laravel_artisan.py` and `framework_nav.py`,
confirmed in 12).

### 7.5 G6: Codeception

- `runnables.scm` for `*Cest.php` public methods and Unit test methods, with a
  tag such as `codeception-test`.
- Tasks: run one method (`vendor/bin/codecept run <suite> <file>:<method>`), one
  file, one suite.
- Verified: `zed-extensions/php` (`languages/php/runnables.scm:79-94`) already
  catches Pest `it()`, `test()` and `describe()` closures (`#set! tag pest-test`),
  so no Pest queries are needed (see 13).

### 7.6 G7: commands inside the container

Detected by setup (6.3). Writes `.zed/tasks.json` whose commands are wrapped:
`./vendor/bin/sail …`, `ddev exec …`, `lando …`, or
`docker compose exec <service> …`. Covers tests, pint, phpstan, artisan /
console / yii, and composer. The service name for Compose is read from the
Compose file; ask if there is more than one PHP service.

### 7.7 G8: `.zed/debug.json`

Port `php_debug.build_configurations` and `merge_configurations` (2.1) to the
Zed `DebugScenario` array schema and the `php` extension's `Xdebug` adapter
schema (verified in `zed-industries/zed:crates/task/src/debug_format.rs:249-272`
and `zed-extensions/php:debug_adapter_schemas/Xdebug.json`, see 13). Each entry
uses `"adapter": "Xdebug"`, `"label": "<name>"`, `"request": "launch"`, and
Zed variables (`$ZED_WORKTREE_ROOT`, `$ZED_FILE`). Entries: listen for Xdebug
on 9003, with `pathMappings` for Sail (`/var/www/html`: `"$ZED_WORKTREE_ROOT"`)
and for a Compose file (guessed document root, flagged to the user), debug
current file, debug the framework console, debug the current test. Never
overwrite an entry the user edited.

How the files in 7.5–7.7 get written: verified in
`zed-industries/zed:crates/project/src/lsp_store.rs:3778-3834` that Zed applies
`ResourceOp::Create` (`CreateFile`) operations from a `WorkspaceEdit` returned
by a code action (creating missing parent directories and populating content
from subsequent `TextDocumentEdit` operations). Therefore, view/template creation
and config file generation are offered both as LSP code actions and directly via
`phppilot setup`.

---

## 8. Remote mode

- The native `phppilot` binary runs on the server because Zed starts language
  servers there (3.1).
- Static LSP and MCP indexing works without PHP; when external project tools
  require `php`, setup checks for PHP ≥ 8.2 and reports clearly if missing.
- Paths in diagnostics and MCP results are server paths; that is correct in
  remote mode because Zed maps them itself. Do not translate paths in the server.
- Test the whole of section 6 and 7 at least once with
  `zed ssh://user@host/path/to/project`.

---

## 9. Phases

| Phase | Content | Acceptance |
|---|---|---|
| **P0** (no code, 1–2 days) | Owner uses Zed with `php` (Phpactor), `laravel`, `blade`, `twig` and Boost on real projects, local and remote. Keep a log of what is missing | A written gap log. Scope is adjusted to it before P1 |
| **P1** (~1 week) | Cargo workspace monorepo skeleton (`extension/` + `server/`). Extension that downloads and starts the `phppilot` binary. LSP on `tower-lsp` + `tree-sitter-php`. Release binary build & CI. **G1 bootstrap.** One feature end to end: Yii3 route names (completion + definition) | 6.5 holds. Yii3 route completion and definition work in Zed, local and remote. CI green |
| **P2** (1.5–2 weeks) | G2 and G3 complete, with diagnostics and quick actions | Every row in 7.1 and 7.2 works on the fixtures and on `/srv/code/yii/YiiStarter` |
| **P3** (~2 weeks) | G4 complete | Every row in 7.3 works on the Symfony fixture |
| **P4** (~1 week) | G5 MCP server | Each tool in 7.4 answers correctly on each fixture; usable from Zed's agent panel and from Claude Code (`claude mcp add phppilot -- phppilot mcp`) |
| **P5** (~1 week) | G6, G7, G8 | Codeception gutter runs a single method; a Sail fixture runs tests inside the container; a breakpoint in a Sail project stops at the right local line |
| **P6** (2–3 days) | Docs, demo, PR to `zed-industries/extensions` | Extension listed in the registry |

Rough total: 7–8 weeks for one person.

---

## 10. Testing

- **Fixtures**: minimal projects under `server/tests/fixtures/` for Laravel,
  Symfony, Yii2, Yii3, plus variants (Sail, DDEV, a modular Yii app).
- **Unit tests** for every resolver, written from the behaviour in PHPPilot's
  tests (2.1).
- **Protocol tests**: start `phppilot lsp`, send real JSON-RPC
  (`initialize`, `textDocument/definition`, `textDocument/completion`, …) and
  assert on the responses. Same for `phppilot mcp`.
- **Setup tests**: run setup against a temp home directory and a fixture;
  assert on the files written, the backup, preserved comments, and idempotence.
- **Static analysis**: `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check`.
- **CI**: Rust stable test suite for `server/`, cross-compiled release binaries
  (Linux/macOS x86_64 & aarch64, Windows x86_64), and the Rust extension built
  for `wasm32-wasip2` (verified in `zed-industries/zed:crates/extension/src/extension_builder.rs:29`).
- **Manual**: each phase is checked once in a real Zed, including remote mode.
  Zed is not installed on the server; the owner's Mac is the client.

---

## 11. Research items, not commitments

- Live debugger state for the agent. The extension API cannot read Zed's debugger.
  A possible route is a debug adapter wrapper that records state and exposes it
  through MCP. Only worth trying after P5.
- Whether `phppilot-ls` should also serve Sublime through its LSP package, so the
  Sublime package can reuse the same server.

---

## 12. Owner decisions (resolved 2026-12-04)

1. **Name and ids**: `phppilot` for both the extension and the language/context server.
2. **Server language**: **Rust** (full Rust: `extension/` compiled to `wasm32-wasip2` + `server/` compiled to native `phppilot` binary).
3. **Order**: **Yii first** (`G2` Yii2 and `G3` Yii3 first, then `G4` Symfony).
4. **Static Laravel fallback in the MCP server**: **In** (`@model` from migrations, `@routes`, `@module` when the app will not boot).
5. **Repository structure**: **Monorepo** (`Cargo.toml` workspace with `extension/` and `server/`).
6. **Default Laravel language server**: **Community Edition** (`laravel` extension id / `laravel-lsp` language server name).
7. **Minimum PHP version for external project tools**: **PHP ≥ 8.2** (the `phppilot` server itself is native Rust and needs no PHP runtime for static features).
8. **Intelephense Premium with automatic Free fallback**: Prompt for or auto-detect the Intelephense Premium `licenceKey` (`--intelephense-key`, `INTELEPHENSE_LICENCE_KEY`, `~/intelephense/licence.txt`, Sublime settings); if missing, empty, or invalid, omit `licenceKey` from `initialization_options` and automatically use the Intelephense Free version (6.2.1).

---

## 13. Conventions for the agent

- Code, comments, docs and commit messages in English.
- Git identity is set per clone, never globally:
  `git config user.name "KalimeroMK"` and `git config user.email "zbogoevski@gmail.com"`.
- Do not push, open pull requests, create GitHub repositories, or publish to the
  Zed registry without the owner's explicit go-ahead.
- Pushing commits that touch `.github/workflows/` over HTTPS is rejected; push
  over SSH.
- Never run Composer or npm in a user's project, and never edit a user's Zed
  settings, without consent, a backup and a diff (6.3, 6.4).
- Use the vocabulary of the code you read. If Zed calls something a
  "context server", the docs say context server.
- Count before stating a count; make prose and tables agree.
- Record every `VERIFY` you resolve below, with the source.

### Resolved VERIFY items

1. **MCP server stack (`5.2`)**: With the full-Rust decision (12.2), `phppilot mcp` is implemented in Rust inside `server/src/mcp/` speaking JSON-RPC 2.0 over stdio, configured in `.zed/settings.json` under `context_servers.phppilot` as `{"command": "<path>/phppilot", "args": ["mcp"], "remote": true}`. Source: `zed-industries/zed`, `crates/settings_content/src/project.rs:427-446` (`ContextServerSettingsContent::Stdio`, where `remote: true` runs the context server on the remote SSH host).
2. **Zed user `settings.json` paths on Linux and macOS (`6.3`)**: Both macOS and Linux use `~/.config/zed/settings.json` (on Linux/FreeBSD via `$XDG_CONFIG_HOME/zed/settings.json` or `$FLATPAK_XDG_CONFIG_HOME/zed/settings.json`, falling back to `~/.config/zed/settings.json`; on macOS directly `home_dir().join(".config").join("zed").join("settings.json")`; on Windows `%APPDATA%\Zed\settings.json`). Note: `~/Library/Application Support/Zed` on macOS is `data_dir()`, not `config_dir()`. Source: `zed-industries/zed`, `crates/paths/src/paths.rs:64-69`, `:115-134`, `:286-289`.
3. **Comment-preserving JSONC editing (`6.3`)**: Zed itself edits `settings.json` without losing comments or formatting by parsing with `tree-sitter-json` and replacing only the byte range of the modified key/value pair (`update_value_in_json_text`, `find_value_range_in_json_text`, `replace_value_in_json_text`). Our Rust `server` crate uses the same `tree-sitter-json` byte-range replacement approach. Source: `zed-industries/zed`, `crates/settings_json/src/settings_json.rs:13-96`.
4. **Per-language `language_servers` key path in `.zed/settings.json` (`6.3`)**: `ProjectSettingsContent` flattens `AllLanguageSettingsContent` (`#[serde(flatten)] pub all_languages: AllLanguageSettingsContent`), which has `pub languages: LanguageToSettingsMap`. The exact top-level path in `.zed/settings.json` is `languages.<LanguageName>.language_servers` (e.g., `languages.PHP.language_servers`, `languages.Twig.language_servers`, `languages.YAML.language_servers`), supporting `"!<server>"` negation and `"..."` splicing. Source: `zed-industries/zed`, `crates/settings_content/src/project.rs:46-48` and `crates/settings_content/src/language.rs:43-53`, `:1120-1145`.
5. **Phpactor extension configuration keys (`6.3`)**:
   - **Psalm**: `language_server_psalm.enabled`, `.bin`, `.config`, `.show_info`, `.use_cache`, `.error_level`, `.threads`, `.timeout`. Source: `phpactor/phpactor`, `lib/Extension/LanguageServerPsalm/LanguageServerPsalmExtension.php:23-30`.
   - **PHP-CS-Fixer**: `language_server_php_cs_fixer.enabled`, `.bin`, `.config`, `.show_diagnostics`, `.env`, `.version`. Source: `phpactor/phpactor`, `lib/Extension/LanguageServerPhpCsFixer/LanguageServerPhpCsFixerExtension.php:28-33`.
   - **Mago**: `language_server_mago.enabled`, `.bin`, `.config`, `.timeout`, `.analyze.enabled`, `.lint.enabled`. Source: `phpactor/phpactor`, `lib/Extension/LanguageServerMago/LanguageServerMagoExtension.php:22-27`.
   - **PHP_CodeSniffer**: `php_code_sniffer.enabled`, `.bin`, `.show_diagnostics`, `.env`, `.args`, `.cwd`. Source: `phpactor/phpactor`, `lib/Extension/PhpCodeSniffer/PhpCodeSnifferExtension.php:22-27`.
6. **Attaching one language server to multiple languages (`7.3`)**: In `extension/extension.toml`, declare `[language_servers.phppilot]` with `languages = ["PHP", "Blade", "Twig", "YAML"]` and `language_ids = { PHP = "php", Blade = "blade", Twig = "twig", YAML = "yaml" }`. The language name in `YussufSassi/zed-twig` is `"Twig"` (`languages/twig/config.toml:1`). `languages` is an attach list and does not require bundling grammars for those languages. Sources: `zed-extensions/php`, `extension.toml:9-27`; `mike-bronner/zed-laravel`, `extension.toml:14-48`; `YussufSassi/zed-twig`, `languages/twig/config.toml:1`.
7. **Pest runnable queries in `zed-extensions/php` (`7.5`)**: `zed-extensions/php` already matches `it`, `test`, and `describe` function calls and tags them with `(#set! tag pest-test)`. No Pest runnable queries need to be added by PHPPilot. Source: `zed-extensions/php`, `languages/php/runnables.scm:79-94`.
8. **Xdebug debug configuration schema (`7.7`)**: `.zed/debug.json` is a top-level JSON array of `DebugScenario` objects requiring `"adapter": "Xdebug"` (capital `X`, matching `[debug_adapters.Xdebug]` in `zed-extensions/php/extension.toml:29` and `XDebug::NAME` in `src/xdebug.rs:16`) and `"label": "<name>"`, with Xdebug launch fields flattened into the object: `"request": "launch"`, `"program"` (default `"${ZED_FILE}"`), `"port"` (default `9003`), `"hostname"`, `"cwd"`, `"args"`, `"env"`, `"stopOnEntry"`, `"pathMappings"`, `"xdebugSettings"`, `"ignore"`, `"skipFiles"`. Sources: `zed-industries/zed`, `crates/task/src/debug_format.rs:249-272`; `zed-extensions/php`, `debug_adapter_schemas/Xdebug.json:1-220` and `src/xdebug.rs:15-64`.
9. **`CreateFile` resource operations in `WorkspaceEdit` (`7.7`)**: Zed supports `lsp::DocumentChangeOperation::Op(lsp::ResourceOp::Create(op))` inside `WorkspaceEdit.document_changes` (`DocumentChanges::Operations`) when applying code actions: it creates missing parent directories, creates the file (`fs.create_file`), and applies subsequent `TextDocumentEdit` entries to the created buffer. Source: `zed-industries/zed`, `crates/project/src/lsp_store.rs:3778-3834`.
10. **WASM compilation target for Zed extensions (`10`)**: Zed compiles Rust extensions with target **`wasm32-wasip2`** (WASI Preview 2 component model) against `zed_extension_api = "0.7.0"`. Sources: `zed-industries/zed`, `crates/extension/src/extension_builder.rs:29` (`const RUST_TARGET: &str = "wasm32-wasip2";`); `zed-extensions/php`, `Cargo.toml:12`.

---

## 14. References

- Zed: https://github.com/zed-industries/zed — remote development docs: https://zed.dev/docs/remote-development
- Zed extension index: https://github.com/zed-industries/extensions (`extensions.toml`)
- PHP extension: https://github.com/zed-extensions/php
- Phpactor: https://github.com/phpactor/phpactor
- phpactor/language-server: https://github.com/phpactor/language-server
- Laravel Community Edition for Zed: https://github.com/mike-bronner/zed-laravel
- Laravel official for Zed: https://github.com/laravel/zed-extension
- Laravel Boost: https://github.com/laravel/boost
- symfony/mcp-sdk: https://github.com/symfony/mcp-sdk
- Reference implementation: https://github.com/KalimeroMK/PHPPilot (local: `/srv/code/PHPPilot`)

---

## 15. Live test on real applications (2026-12-04)

`phppilot setup`, `lsp` and `mcp` were driven over stdio against symfony/symfony-demo,
yiisoft/yii2-app-basic, `/srv/code/yii/YiiStarter` (Yii3) and `/srv/code/LaravelEcomm`.
No Zed was involved: the extension, the setup prompt, gutter icons and the debugger
are still unverified.

Defects found and fixed, each with a test in `server/tests/p7_regressions.rs`:

| Defect | Fix |
|---|---|
| Symfony: 15 of 31 routes were form fields (`$builder->add('username', …)` read as `RoutingConfigurator` routes) | `->add()` is parsed only in `config/` files that name `RoutingConfigurator` |
| Symfony: `render('blog/index.'.$_format.'.twig')` reported as a missing template | A string literal followed by `.` is not a reference |
| Yii3: 14 false `phppilot.missing_view` on `$this->renderer->render('Model', …)` | `render()` counts only on `$this` or a receiver that names a view; view diagnostics run only in Yii projects |
| Laravel: tasks wrapped in `./vendor/bin/sail` because `laravel/sail` is in composer.json | Sail needs a compose file with `laravel.test` or the Sail runtimes |
| Laravel routes: the route name used as the handler method for an invokable controller; `resource`, `apiResource`, `match` missing | Statement-based parsing up to `;`; resources expanded with `only` / `except` |
| Every keystroke dropped all project caches (about 190 ms per `didChange` at about 1,000 files) | Caches are invalidated on `didSave`, `workspace/didChangeWatchedFiles` and after 30 s; 2 ms per `didChange` on the same project |
| MCP answers of 100–245 KB on LaravelEcomm | Compact JSON, relative paths, `limit` / `offset`, summaries for `schema` and `models` |
| Setup on a remote host wrote a Zed user settings file nobody reads | User settings are skipped there and the lines to add locally are printed (6.3) |
| Intelephense and Phpactor both enabled, so hovers and completions doubled | Phpactor is off unless `--with-phpactor` (this changes 4.1 and 6.3; owner to confirm) |
| A second backup in the same second overwrote the first | The backup name gets a counter |
| External tools could hang the MCP server | `PHPPILOT_TOOL_TIMEOUT_SECS`, default 300 |
| The extension's context server ignored `context_servers.phppilot.command` | It is read first |
| Linux release linked against the build runner's glibc; `macos-13` runner | musl targets; Intel macOS cross-compiled on `macos-latest` |

Fixed after 0.1.0:

- `quality`, `branch_review`, runtime `routes` and Codeception runs go through the
  container wrapper from 7.6 when the host has no `php` (`PHPPILOT_EXEC` overrides).
- `schema` falls back to Doctrine entity columns when a table has no migration.
- `schema` applies migrations in file-name order, reads only `up()`, follows
  `dropColumn` / `renameColumn`, and no longer lists indexes and keys as columns.
- 7.5: `*Cest` classes still get no gutter icon, because an extension cannot add
  queries to another extension's language. The language server offers "Run Codeception
  test" code actions instead (`phppilot.runCodeception`), verified over the protocol
  against yiisoft/yii2-app-basic. `CODECEPTION_RUNNABLES_SCM` in `server/src/tasks.rs`
  is the query to offer `zed-extensions/php` if gutter icons are wanted.

Still open:

- The extension reads `~/intelephense/licence.txt` with `std::fs` from WASM, which the
  extension sandbox most likely does not allow. `phppilot setup` writes the key into
  `.zed/settings.json`, which does not depend on it.
- Nothing has been checked in a real Zed yet: the extension, the setup prompt, the
  code actions in the editor and the debugger.

---

## 16. Features added after 0.1.1 (2026-12-04)

Chosen after checking `zed-industries/extensions/extensions.toml` (1,616 entries): no
entry has Symfony, Yii, Doctrine, PHPStan, Rector, Pint or PHP-CS-Fixer in its id.
What other extensions already do stays out of scope: everything Laravel (`laravel`,
`laravel-official`, `blade`), Twig completion and inlay hints (`twig`, which ships the
Twiggy language server), coverage (`test-coverage-highlight-lsp`, `coverage-lsp`),
`phpcs` / `phpmd` / `psalm` / `phpmago-lsp`, `composer-lsp`, SQL and database access
(`sql`, `sqldex-lsp`, `mcp-server-mysql`), HTTP clients, snippets.

| Feature | Module | Verified live on |
|---|---|---|
| Find references, rename (routes), code lens | `server/src/usages.rs` | symfony-demo, YiiStarter |
| Outline: routes, Twig blocks and macros | `server/src/outline.rs` | symfony-demo, YiiStarter |
| Doctrine fields | `server/src/extra.rs` | symfony-demo |
| Symfony services, `#[Autowire]` | `server/src/extra.rs`, `framework/extra_index.rs` | symfony-demo, with a probe config file |
| Environment variables | same | symfony-demo |
| Yii ActiveRecord columns, relations, `rules()`; Yii2 RBAC; Yii3 params | same | yii2-app-basic with probe files, YiiStarter |
| MCP `services`, `tests`, `logs` | `server/src/mcp.rs`, `server/src/devtools.rs` | symfony-demo (`logs` only in tests: the apps had no log file) |

Tests: `server/tests/p8_features.rs`.

Not done, by the owner's choice: Rector and Pint / PHP-CS-Fixer diagnostics in the
editor.

## 17. Class moves and PHPStan diagnostics (2026-12-05)

The owner reversed two rows of 4.1. `phppilot setup` disables Phpactor by default, so
with Intelephense alone nothing updated a class when its file moved (Intelephense
renames a file after a symbol rename, never the other way round) and nothing showed
PHPStan in the editor.

| Feature | Module | Verified on |
|---|---|---|
| `workspace/willRenameFiles`: namespace, class name, imports and references of a moved class file or directory; the name of a moved Twig template | `server/src/moves.rs`, `rename_files_edits` in `server/src/lsp.rs` | a copy of LaravelEcomm: `Modules/Brand` moved to `Modules/Maker` and `Product.php` renamed to `Item.php`, every changed PHP file passes `php -l` |
| PHPStan findings for the opened or saved file as diagnostics | `schedule_phpstan` in `server/src/lsp.rs`, `run_phpstan_on_file` in `server/src/quality.rs` | LaravelEcomm over the LSP protocol |

Both are switched off through `lsp.phppilot.initialization_options` (`moveClasses`,
`phpstan`), and `phppilot setup --with-phpactor` does so.

Not done: Laravel editor features stay out (4.3). The `laravel` extension already
resolves Eloquent columns, relations and query chains.

To check in a real Zed: that Zed sends `workspace/willRenameFiles` to a language
server registered by an extension, and whether the buffers it edits are saved.

Tests: `server/tests/p9_moves_phpstan.rs`.

Not done, and worth doing from `phppilot setup` because they are configuration, not
code: Twiggy settings for Symfony projects, format on save with Pint or PHP-CS-Fixer,
and `test-coverage-highlight-lsp` in `auto_install_extensions`.

To check in a real Zed before relying on them: whether code lenses and document
symbols from a second language server are shown, and whether Twig template
go-to-definition now appears twice (Twiggy also provides it).

## 18. Formatter, Yii2 configuration arrays, Symfony roles and form fields (2026-12-05)

| Feature | Module | Verified on |
|---|---|---|
| `textDocument/formatting` through Laravel Pint or PHP-CS-Fixer, host or container; `phppilot setup` writes `languages.PHP.formatter` | `server/src/format.rs`, `formatting` in `server/src/lsp.rs` | a copy of LaravelEcomm with its real Pint, over the LSP protocol |
| Keys of Yii2 configuration arrays | `server/src/classes.rs`, `resolve_yii2_config` in `server/src/extra.rs` | tests only: no Yii2 application with `vendor/` was at hand |
| Symfony roles in `is_granted` / `#[IsGranted]`, form fields in `$builder->add()` | `resolve_symfony_role`, `resolve_symfony_form_field` in `server/src/extra.rs` | tests only |

The formatting capability is announced only when the project has a formatter, so a
project without one keeps whatever server formatted it before.

Not done from the list in 16: Twiggy settings and `test-coverage-highlight-lsp`. Their
settings were not looked up, and writing guessed keys into a user's settings is worse
than writing none.

Tests: `server/tests/p10_format_config.rs`.

## 19. Registry submission (2026-12-05)

Two publishing rules of `zed-industries/extensions` changed the extension in 0.4.0:

- New extensions that provide an MCP server are not accepted. The extension no longer
  declares `[context_servers.phppilot]`; `phppilot setup` writes the server to
  `context_servers.phppilot` in `.zed/settings.json`, as it already did.
- The licence has to be in the extension's own directory when the extension lives in
  a subdirectory: `extension/LICENSE` is a copy of the root `LICENSE`.
- Nothing outside the environment Zed gives the extension may be read or changed.
  The setup the language server offers in the editor now runs with `project_only`
  (0.4.1): it does not read the licence files or Sublime Text settings under the home
  directory, does not read or write the user's Zed settings, and names the extensions
  to add to `auto_install_extensions` instead. `phppilot setup` in a terminal is
  unchanged.
- An extension that only provides a language server carries that in its id: the
  extension id is `phppilot-lsp` (0.4.1). The language server keeps the name
  `phppilot`, so `lsp.phppilot` and `languages.*.language_servers` do not change.

Still open, and not something code can settle: the extension has to be tried by hand
in Zed at the submitted commit, and the pull request and every reply to the
maintainers have to be written by a person (`AI_POLICY.md` of the registry).
