# Contributing

Bug reports and pull requests are welcome. downVID is a small project, so please open an issue before
starting anything large.

## Ground rules

- **No per-site extractors.** Reading video sites is yt-dlp's job. If a site stops working, update yt-dlp
  first (Settings → Components) and report the problem to the yt-dlp project if it persists. The generic
  in-page video search (`src-tauri/src/capture.js`) must stay generic: no selectors or rules for one site.
- **No DRM circumvention**, and no code, assets or text taken from other downloader applications.
- **No personal data in the repository**: no real names, email addresses, local paths, cookies or signed URLs.
  Test fixtures must be sanitized (`scripts/capture-fixtures.ps1` does it) and examples use `.example` domains.
- Everything is written in English: code, comments, documentation and commit messages. The only exceptions
  are the Italian translation (`src/i18n/it.ts`) and the tests that assert it.

## Getting started

See [Build from source](README.md#build-from-source) for the prerequisites, then:

```powershell
pnpm install
pwsh scripts/fetch-sidecars.ps1
pnpm tauri dev
```

[docs/architecture.md](docs/architecture.md) explains how the code is organized.

## Conventions

- Rust: edition 2024, clippy pedantic with `-D warnings`, `thiserror` errors in the crates, no `unwrap()`
  outside tests. `dv-core` does no I/O.
- Tauri commands live in `src-tauri/src/api/` as thin functions that delegate to the crates, and are
  registered in `specta_builder()` in `src-tauri/src/lib.rs`.
- `src/bindings.ts` is generated: run `pnpm gen:bindings`, never edit it by hand.
- TypeScript is strict, without `any`. The interface calls the back end only through the hooks in
  `src/features/*/api.ts`.
- User-visible text goes through i18n: add every string to both `src/i18n/en.ts` and `src/i18n/it.ts`.
- Colors come only from the `--c-*` tokens in `src/index.css` (`bg-surface`, `text-fg`, `border-line`, …).
- Accessible names are used by the end-to-end tests: update `tests/e2e/` when you change them.
- Parser tests read the fixtures in `tests/fixtures/`; they never use the network.

## Before you open a pull request

```powershell
pwsh scripts/check.ps1
```

It runs `cargo fmt --check`, clippy, the Rust tests, Biome, the TypeScript type check, the front-end tests,
and verifies that the generated bindings are up to date. All of it must pass.

For changes that affect downloading or the interface, also run the end-to-end tests against the real
application: `pwsh scripts/e2e.ps1 -Build`.
