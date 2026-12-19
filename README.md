# XSpace

A terminal workspace for microstock contributors. Type `/` and pick a tool.

XSpace is in early development. The first release, 0.1, will send batches of photos and videos to
microstock agencies over FTPS and SFTP. Tools for preparing files come after it.

It runs on macOS, Linux and Windows, as a single program with nothing else to install.

## Build from source

XSpace is written in Rust (1.100 or later).

```sh
cargo build --release
./target/release/xspace
```

## License

Copyright © 2026 Debi Kurnia. XSpace is free software under the [GNU GPL v3.0](LICENSE), with the
additional terms in [NOTICE.md](NOTICE.md). The XSpace name and logo are covered separately in
[TRADEMARKS.md](TRADEMARKS.md).
