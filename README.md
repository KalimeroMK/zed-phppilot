# PHPPilot for Zed

PHP, **Yii2**, **Yii3**, **Symfony**, and **Laravel** framework intelligence, static MCP context server, and zero-config project bootstrapper for [Zed](https://zed.dev/) — written in Rust.

## Architecture

This repository is a Rust Cargo workspace with two crates:

- **`extension/`** (`zed_phppilot`, `wasm32-wasip2`): Zed extension that registers the `phppilot` language server (`PHP`, `Blade`, `Twig`, `YAML`), the `phppilot` MCP context server, and automatic Intelephense Premium `licenceKey` injection (with automatic fallback to Intelephense Free when missing or invalid).
- **`server/`** (`phppilot`, native binary):
  - `phppilot lsp` — Language Server built on `tower-lsp` and `tree-sitter-php` (Yii3 & Yii2 routes/views/aliases/translations, Symfony routes/Twig/parameters, and one-click project bootstrap via `window/showMessageRequest`).
  - `phppilot mcp` — Model Context Protocol (MCP) server over stdio for Zed's agent panel and Claude Code.
  - `phppilot setup` — Idempotent project & user settings bootstrapper using `tree-sitter-json` comment-preserving JSONC edits, timestamped backups, `.zed/phppilot.json` ownership tracking, and Intelephense Premium/Free configuration.

## Quick Start

```bash
cargo build --release -p phppilot
./target/release/phppilot setup --project /path/to/php-project
```
