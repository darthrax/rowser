# Contributing & development workflow

This repository is developed **test-first** and **fully automatically** by a chain of Relay legs on a
local model, but the same rules apply to any human contributor.

## Test-driven development (required)

1. **Red:** write a failing test that captures the desired behavior. Name it by behavior
   (`should_do_x_when_y`). Run it and confirm it fails for the right reason.
2. **Green:** write the minimal implementation to make it pass. No over-engineering.
3. **Refactor:** clean up with tests staying green; no behavior change.

Never write implementation before a failing test. Unit tests are fast, isolated, deterministic, and
free of network/FS/IO. Cover happy path, edge cases, and error paths.

## Atomic commits (required)

- One concern per commit. Each commit should build and pass `./scripts/verify.sh` on its own.
- Use Conventional Commits: `feat|fix|docs|test|refactor|chore|perf|ci|build`.
- Never bundle unrelated changes. Never commit build artifacts, generated media, or Relay packets.
- Commit messages state *why*, not just *what*.

## Feature branches (required)

- Work on a short-lived branch per slice: `feat/<slug>` or, for Relay legs, `leg/<n>-<slug>`.
- Branch off the latest `main`; keep it small enough to review in one sitting.
- Land by **fast-forward merge** into `main` once the local gate is green, then delete the branch. For
  human contributions, open a pull request and require the local gate green before merge (CI is
  optional/manual).
- No force-push to `main`; no rewriting published history.

## Quality gate (required, single source of truth)

`./scripts/verify.sh` is the **single authoritative gate** and must pass **locally** before every
commit and merge. It runs formatting, clippy with `-D warnings`, tests, build, and smoke checks, and
grows as the workspace grows. **Never weaken or bypass it to make a change pass.** If it fails, fix it
locally first, then merge. CI (`.github/workflows/ci.yml`) is **manual-only** (`workflow_dispatch`) so
it never spends GitHub Actions minutes automatically; trigger it by hand only for an independent
re-check (release, or after changing the gate).

## Rust quality bar

`cargo fmt --all`; `cargo clippy --workspace --all-targets -- -D warnings`; strong types; explicit
error handling with meaningful messages; no silent failures or bare catches; docstrings on public
items; avoid `unwrap()` in production paths; strong typing over `any`-style escape hatches.

## Branch / commit hygiene for the automated chain

- Each Relay leg: create its feature branch, do one TDD slice, commit atomically, run the gate,
  fast-forward merge to `main`, delete the branch, then hand off. **Push every commit as it
  happens** (human instruction 2026-12-29, revises the former no-push default;
  docs/decisions.md D14).
- Leave the working tree clean. Never delete `target/`. Never push secrets, tokens, or PII.
