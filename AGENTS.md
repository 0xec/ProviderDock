# Repository Agent Instructions

- Every change must leave zero warnings behind (Rust compiler/clippy, TypeScript, build and lint warnings included); do not finish with any warning outstanding.
- Follow software engineering best practices: organize code into clear layers and modules with single, well-defined responsibilities, keep coupling between modules low, and strictly prohibit circular dependencies.
- When writing configuration files, always use built-in or third-party serialization libraries (e.g., `serde`, `serde_json`, `toml`, `JSON.stringify`); never build them via string concatenation or hand-crafted format strings.
