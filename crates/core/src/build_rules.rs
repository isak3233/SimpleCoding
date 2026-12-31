//! Regler för snabba byggen som alla agenter får, i alla projekt. Utan dem bygger och
//! testar agenterna allt hela tiden, vilket i t.ex. Rust tar mycket lång tid.

/// Läggs efter turens övriga instruktioner.
pub const BUILD_RULES: &str = "# Building and testing (every project)
Builds are slow, so verify as cheaply as possible. Instructions from the user or the project about what to run take precedence.
- While working, only type-check what you changed (Rust: `cargo check -p <crate>`; other languages: the equivalent, such as `tsc --noEmit`).
- When done, run the tests once, only for the crates or packages you changed (`cargo test -p <crate>`).
- Build for release (`--release`) only to make a release or to measure performance.
- Changes to documents or comments only need no build.
- Never run `cargo clean` or delete build output or caches unless the user asks for it. If the disk is nearly full, tell the user instead.
- Never assume Rust output is in `./target`; ask `cargo metadata --format-version 1 --no-deps` (`target_directory`). Git worktrees may share it: \"Blocking waiting for file lock\" means another build is running, so wait, and another worktree may overwrite a binary, so use it right after building (or use `cargo run`).";

/// Mindre debuginfo ger snabbare Rust-byggen och mindre target-mappar.
pub const BUILD_ENV: (&str, &str) = ("CARGO_PROFILE_DEV_DEBUG", "0");
