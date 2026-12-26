# Contributing

Thanks for your interest in XSpace. Bug reports and ideas are welcome as issues. Pull requests are open to
collaborators only, so please open an issue instead.

## Reporting a bug

Say what you did, what you expected and what happened, with your OS and XSpace version
(`xspace --version`). Leave out passwords, account names and file names you'd rather keep private.
Security problems go through [SECURITY.md](SECURITY.md), not issues.

## Working on XSpace

```sh
./scripts/setup.sh      # once per clone: installs the git hooks
make check              # cargo check
make lint               # rustfmt and clippy, as CI runs them
make test               # tests for the whole workspace, or: scripts/cargo.sh test -p xspace-core
make run                # build and start xspace
```

- The workspace has four crates: `xspace` (the program and its shell), `xspace-core` (config, paths, logs,
  messages and the credential store), `xspace-photo` (JPEG processing) and `xspace-upload` (the agencies' rules,
  the FTPS and SFTP clients and the upload scheduler).
- Code is formatted with `cargo fmt` and checked with `cargo clippy`. CI runs both, and the tests, on
  every push.
- Every message the user sees lives in `crates/xspace-core/locales/en.toml` and `id.toml`. A test fails
  when a key or placeholder is missing from either.
- Every source file starts with the copyright line, the SPDX identifier and the pointer to
  [NOTICE.md](NOTICE.md).
- Releases are built by `.github/workflows/release.yml`, whose steps are in `scripts/release.sh`. The install scripts
  are in `install/`; `scripts/release.sh try-install <folder>` tries `install.sh` against a release's files, each
  install under a temporary home folder.

## Keeping secrets out

The hooks that `scripts/setup.sh` installs run `scripts/scan.sh` on every commit, commit message, merge
and push. The scan uses gitleaks' rules for keys and tokens, refuses home-folder paths, email addresses
other than the project's public ones and files that must never be committed, and checks a list of
private patterns kept outside the repository in `.git/info/private-patterns`. CI runs the same scan on
every push and pull request.

If the scan flags something, remove it. When it's a false positive that is clearly neither personal nor
secret, change the rule in `scripts/scan.sh` in its own commit, saying why.
