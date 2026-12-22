# Contributing

Thanks for wanting to make Portius better.

## Getting set up

- Windows 10 or 11, Linux or macOS
- Rust (stable, via [rustup](https://rustup.rs))
- A C compiler. On Windows the Visual Studio Build Tools with "Desktop development with C++"
- Optional: Docker Desktop for the tests against real SSH servers

```powershell
cargo run -p portius
```

## Before you open a pull request

```powershell
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

For the tests against real servers: copy `test\ssh-server\.env.example` to `.env`, enter your own password, start the servers with `docker compose up -d` in `test\ssh-server` and set `TEST_SSH_PASSWORD`.

On Linux and macOS, add `--exclude portius-setup` to the last two commands: the setup only exists for Windows. GitHub runs these checks on all three systems.

## Publishing a release

1. Set the version in `Cargo.toml` and run `cargo check`, so `Cargo.lock` follows.
2. Give the version a part with a date in `CHANGELOG.md`. It becomes the text of the release.
3. Commit, then push a tag with the same version:

```sh
git tag v0.2.0
git push origin v0.2.0
```

GitHub then runs the checks, builds the files for Windows, Linux and macOS and publishes the release. To only try the build, start **Actions › Release › Run workflow**. The files are then attached to the run.

## Guidelines

- New features come with tests. The UI is tested without a window (see `crates/app/src/app/ui_tests.rs`).
- Comments explain why something is the way it is, not what the line does.
- Motion only through the values in `crates/app/src/anim.rs`, so everything feels equally calm.
- New dependencies only after a review: `cargo deny check` has to stay green.
- UI text is in English, short and free of jargon where possible.
