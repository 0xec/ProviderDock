# Contributing to ProviderDock

Thank you for your interest in contributing to ProviderDock!

## Prerequisites

- [Bun](https://bun.sh/) (package manager and frontend runner)
- [Rust](https://www.rust-lang.org/tools/install) (stable toolchain)
- [Tauri v2 system prerequisites](https://v2.tauri.app/start/prerequisites/) for your OS (macOS, Windows, or Linux)

## Getting Started

1. Fork and clone the repository:
   ```bash
   git clone https://github.com/0xec/ProviderDock.git
   cd ProviderDock
   ```
2. Install frontend dependencies using Bun:
   ```bash
   bun install --frozen-lockfile
   ```
3. Start the desktop app in development mode:
   ```bash
   bun run tauri dev
   ```

## Code Quality & Checks

Every change must pass all checks with **zero warnings** before opening a pull request:

```bash
# Frontend type-check and production build
bun run build

# Rust compiler and clippy checks
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
```

Please keep modules focused, avoid circular dependencies, and use structured serialization libraries (`serde`, `serde_json`, `toml_edit`, `yaml-edit`) rather than hand-crafted string concatenation for config files.

## Commit & Pull Request Guidelines

- Follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:`, `refactor:`, `chore:`, etc.).
- Keep pull requests focused on a single logical change.
- Include screenshots or screen recordings for UI changes.
- Never commit API keys, `.env` files, or local database dumps.
