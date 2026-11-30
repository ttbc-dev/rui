# Dependency licenses

Licenses of direct dependencies, recorded per project plan §7 ("commit
Cargo.lock and record dependency licenses"). Versions are pinned by
`Cargo.lock`; this table is refreshed when dependencies change.

| Crate | Version | License | Notes |
| --- | --- | --- | --- |
| `relate` | 1.0.2 (git `295cf6a9441f797783e3fe88b6206b8ad4016219`) | Apache-2.0 | Embedded graph store. All `relate-*` workspace crates are Apache-2.0; the upstream repo carries `THIRDPARTY-NOTICES.md` for its own bundled notices. |
| `fd-lock` | 4.0.4 | MIT OR Apache-2.0 | Home writer lock. |
| `serde` | 1.0.229 | MIT OR Apache-2.0 | |
| `serde_json` | 1.0.154 | MIT OR Apache-2.0 | |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 | |
| `toml` | 1.2.1 | MIT OR Apache-2.0 | |
| `tempfile` (dev) | 3.27.0 | MIT OR Apache-2.0 | Test-only. |

The project itself is licensed under MIT OR Apache-2.0 (see `LICENSE-MIT`
and `LICENSE-APACHE`); `publish = false` stays — the license covers the
repository, not a crates.io release (project plan §11).
