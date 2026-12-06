# Developing Lüdd

## Build

```
cargo +stable-x86_64-pc-windows-gnu build --release --workspace
```

Binaries land in `target/release/` (`luedd-app.exe`, `luedd-cli.exe`).

## Test

```
cargo +stable-x86_64-pc-windows-gnu test --workspace
```

## Structure

- `crates/luedd-net` - HTTP client
- `crates/luedd-media` - HLS/DASH parsing, muxing, quality probing
- `crates/luedd-core` - download queue, jobs, naming
- `crates/luedd-cli` - CLI
- `crates/luedd-ipc` - local server the browser extension talks to
- `luedd-app` - Tauri desktop app (`dist/` = frontend, `src-tauri/` = backend)
- `extension` / `extension-firefox` - browser extensions
