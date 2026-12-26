# Contributing

Thank you for helping. You do not need to write code: a clear report from a real Mac or Windows computer is one of
the most useful things right now.

## Setting up

```bash
git clone https://github.com/atoharo/assistant-jv
cd assistant-jv
cargo build
```

On Linux (for development only; there is no Linux release) the tests need `xserver-xephyr`, `x11-utils` and
`pkg-config`.

## Before you open a pull request

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- Say what you changed and how you tested it. If macOS or Windows code was only compiled and not run, say so.
- Keep to the rules in [docs/JV-ARCHITECTURE.md](docs/JV-ARCHITECTURE.md). In short: Rust only, no tracking,
  nothing private in logs, plain words for people.
- If you change what data is used, where it goes or how long it is kept, change `legal/PRIVACY.md` in the same
  pull request. If the change matters to people, also raise `TERMS_VERSION`, so that they are asked again.
- New dependencies, models, fonts, pictures and sounds need a licence that fits: see
  [docs/LICENCES.md](docs/LICENCES.md). Do not add anything taken from a film, a game or another product.
- Never put real names, clients, screens, tokens or keys in code, tests, issues or pictures.

## Licence of your work, and signing off

What you contribute is under the MIT License of this project. You keep your copyright.

Every commit needs a sign-off. It says that you wrote the change, or have the right to give it, as the
[Developer Certificate of Origin 1.1](https://developercertificate.org/) describes:

```bash
git commit -s
```

This adds a line `Signed-off-by: Your Name <you@example.com>`. The name and address become public. You can use your
GitHub no-reply address.

If an AI tool helped you, you are still the one who signs off: read and test what it made.

## Behaviour

See [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
