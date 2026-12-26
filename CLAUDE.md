# Assistant JV

A free, open-source voice assistant for macOS and Windows, in Rust, built on Veilrig (MIT).
**Read `docs/JV-ARCHITECTURE.md` first: its rules apply to every change.**

## Commands

```bash
cargo run -p jv-app                                      # the app
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings    # CI treats warnings as errors
cargo test --workspace                                   # Linux: needs xserver-xephyr and x11-utils
cargo deny --manifest-path crates/jv-app/Cargo.toml check # licences and known security problems
scripts/third-party.sh                                   # rewrite legal/THIRD_PARTY.md
```

## Where things are

- `crates/jv-*`: the app. `crates/veilrig-*`: screen, mouse, keyboard, agent loop, hearing.
- `legal/`: terms, privacy, disclaimer, credits. The app and both installers show or include them.
- `packaging/`: icon script, Mac bundle and disk image, Windows installer. `.github/workflows/`: CI and release.
- `docs/LICENCES.md`: which licences are allowed, and why espeak-ng must stay out.

## Keep in mind

- Data use changed? Change `legal/PRIVACY.md` too, and `TERMS_VERSION` in `crates/jv-app/src/contract.rs` if it
  matters to people. The version line in the three legal files must match it.
- Stable Rust, edition 2024. OS code sits behind `cfg` in the platform, voice and UI code.
- macOS and Windows code cannot run on Linux: say "compiles" or "unit-tested", not "works".
- Anything that stops the agent (Stop, Escape twice, the person grabbing the mouse) must also stop moves and waits
  that are under way.
- sherpa-onnx stays at 2.0.0 or newer (older versions contain GPL code).
- Commits are signed off (`git commit -s`), in Conventional Commits style. Push or tag only when asked.
