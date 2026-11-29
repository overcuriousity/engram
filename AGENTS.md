# AGENTS.md

engram: a self-hosted knowledge base searched by meaning, for one person or a small group, over the web UI, a REST API, MCP, a CLI, a browser extension and an Android app.

## Rules

This app follows the overcuriousity dev manifest **v2026.11.3**:
https://github.com/overcuriousity/overcuriousity-dev-manifest/tree/v2026.11.3/manifest

- Language: rust (server), kotlin (Android client). Kind: web. Profile: **everyday**.
- Qdrant (STK-04) and the FFI `unsafe` in `src/infer/whisper.rs` and `register()` in `src/vector/sqlite.rs` (STK-12) are allowed by the manifest.
- Read the manifest files in number order before changing UI, security or ops.
- Before declaring work done, run `manifest/99-review-checklist.md` and `oc-check .`.

## Layout

- `src/web/` routes, templates (`templates/`), the security layer (`security/`), live updates, prefs, Trash.
- `src/core/` capture, search, ask, curation; `src/jobs/` the queue's stages; `src/infer/` model endpoints.
- `src/store/` the per-tenant SQLite store and the control database, each with its own migrator.
- `src/vector/` Qdrant, SQLite (contained) and in-memory vector stores behind one trait.
- `src/auth/` sessions, tokens, OIDC; `src/mcp/` the MCP server; `src/cli/` the client half of the binary.
- `assets/` CSS layers (`00`–`65` from the kit, `70`–`78` engram's), JS modules, fonts, icons, vendored htmx.
- `extension/` browser extension; `android/` the app; `deploy/` systemd unit and nginx; `scripts/` release and install.

## Commands

- `cargo test` and `cargo test --features contained --lib`
- `cargo clippy --all-targets -- -D warnings` and `cargo clippy --all-targets --features contained -- -D warnings`
- `cargo deny check -W unmaintained` (CI's gate; plain `cargo deny check` is red on the two chrono notices, which CI only reports)
- after changing a query or a schema: `cargo run -- --dev-schema target/sqlx-prepare.db`, then `DATABASE_URL=sqlite://target/sqlx-prepare.db cargo sqlx prepare -- --all-targets --features contained`; commit `.sqlx/`
- after the root `Cargo.lock` changes and before an Android build with the core: `sh scripts/sync-android-lock.sh`
- `oc-check .` on a source checkout (a build writes `assets/app.css`, which holds the tokens; delete it first)
- `node --test assets/js/*.test.mjs extension/tests/*.test.mjs`
- `cargo test --lib -- --ignored --skip vector::qdrant::tests::live` and `cargo test --test browser_ask -- --ignored` and `cargo test --test browser_decide -- --ignored` with `ENGRAM_CHROME` set (layout at 390–2560 px)
- `cargo test --test integration_qdrant -- --ignored` and `cargo test --lib -- --ignored vector::qdrant::tests::live` with a Qdrant at `ENGRAM_TEST_QDRANT`
- release: Actions → release → Run workflow on master, once `ci` is green on that commit.
- `sh scripts/test-install.sh` after `cargo build`; `shellcheck install.sh build-lowmem.sh extension/pack.sh scripts/*.sh`

## Deviations

| Rule | Deviation | Why | Status |
|---|---|---|---|
| STK table | `Store::migrate` / `Control::migrate` instead of sqlx migrations. | They read a base's columns before touching it; live bases depend on it. | accepted |
| STK table | Runtime queries where the SQL is assembled (IN lists, shared predicates, schema reads, migrators, the contained vector store); each carries a `// runtime:` reason, enforced by `every_runtime_query_says_why`. | Compile-time checking cannot see assembled SQL. | accepted |
| STK table | No utoipa OpenAPI, no parity test. | Owner decision. | accepted |
| STK table | No passkeys. | Owner decision. | accepted |
| STK table | aarch64 is built for `aarch64-unknown-linux-gnu`, not musl. | Bundled SQLite and the C dependencies were not tried under cargo-zigbuild. | planned |
| PRI-04 | The vector background (`[ui.background]`) stays; it passes the CSP and contrast rules and is static under `prefers-reduced-motion`. | Owner decision. | accepted |
| INT-02 | A source with no name is deleted from a plain dialog that shows its opening. | Its only label is the first words of its text, which is not a thing to type. Owner decision. | accepted |
| LAY-07 | No third region from 150rem in the workspace: what is due stays under the box at every width. | Owner decision. | accepted |
| COD-06 | `public_url`, `trusted_proxies`, `allow_plain_http` under `[server]`; existing sections stay. | Restructuring breaks live configs; to be streamlined (ROADMAP). | planned |
| SEC-09 | A bearer request without a cookie skips the origin check. | The extension posts from its own origin; not verified in a browser here. | planned |
| OPS-01 | Versions are `YYYY.MMDD.N`. | `2026.12.0` would sort below `2026.1129.x` and break Android updates; switches with `2027.1.0` and a new `versionCode` formula. | planned |
| STK table | Deleting a user signs every browser out. | tower-sessions records are opaque to SQL, so sessions cannot be dropped per subject. | accepted |
