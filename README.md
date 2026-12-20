# XSpace

A terminal workspace for microstock contributors. Type `/` and pick a tool.

XSpace is in early development, before its first release (0.1). Its first tool sends batches of photos and videos to
microstock agencies over FTPS and SFTP. Tools for preparing files come later.

It runs on macOS, Linux and Windows, as a single program with nothing else to install.

## Uploading

| Agency | Over | |
|---|---|---|
| Shutterstock | FTPS | |
| Dreamstime | FTPS | videos go to its `/video` folder |
| Vecteezy | SFTP | |
| Adobe Stock | SFTP | not yet tried with a real account |

### Accounts

Run `/accounts` in the shell, pick an agency and enter its username and password. "Try logging in" logs in and reads
the agency's folder without changing anything. From the command line: `xspace accounts add <agency>`, `test` and
`remove`.

Passwords stay in the system's credential store: the Keychain on macOS, Credential Manager on Windows and the Secret
Service on Linux. On macOS, a newly built XSpace asks once per account before it can read them. Without a Secret
Service, the shell asks for each password once per session and keeps it in memory only.

### Sending

1. Run `/upload` and add folders or files: type a path or drag them in. Files in subfolders stay behind unless you
   tick the folder's subfolders.
2. Choose the agencies for each folder. Each folder can go to different agencies.
3. The check shows what each agency will get and why the rest stays behind, by each agency's own rules. Send from
   there.
4. Progress is shown per agency. Esc or Ctrl+C asks how to stop. "Finish the files in progress, then stop" leaves
   nothing half sent. "Stop now" cuts the transfers and tries to remove the partial files.

To go on later, run `/upload` again and pick the unfinished upload. "Send the rest" sends only what hasn't gone yet.
"Send everything again" also sends the files the agency already has.

How XSpace keeps a batch safe:
- Each agency gets up to four files at a time, largest first.
- A file goes whole or not at all. A broken transfer is tried up to three times, each time from the start, once what
  reached the server has been removed.
- A file whose name is already at the agency is never overwritten.
- When XSpace can't be sure, it holds the file instead of sending it again, marked "Delivery uncertain" or "A partial
  file may remain". Check with the agency before you send it again.
- After three files in a row fail at one agency, XSpace stops sending there. The other agencies carry on.
- Slow transfers are marked, not restarted.
- A finished upload is remembered for 30 days. Sending the same files again shows when they went, but doesn't stop
  you, so move sent files out of the folder.

### Command line

```sh
xspace upload batch --to shutterstock,vecteezy --dry-run   # what each agency would get
xspace upload batch --to shutterstock,vecteezy             # asks once, then sends
xspace upload batch --to dreamstime --yes                  # sends without asking, for scripts
```

`--subfolders` takes the files in subfolders too. `--all` also takes files already sent in an unfinished upload.
Without a terminal, XSpace sends only with `--yes`. `--dry-run` never sends. Ctrl+C stops at once and removes partial
files where it can.

Exit codes: 0 when everything was sent or the preview is valid, 1 when the upload was cancelled, failed or didn't
finish, and 2 for a wrong folder, agency or account.

### Settings and records

| System | Folder |
|---|---|
| macOS | `~/Library/Application Support/xspace` |
| Linux | `~/.config/xspace` |
| Windows | `%APPDATA%\xspace` |

`XSPACE_CONFIG_DIR` sets another folder. It holds:
- `config.toml`. Use `/settings` and `/accounts`, or edit it. Under `[upload]`, `connections` is the number of files
  sent at a time per agency (4, at most 8), and `restart_slow = true` restarts transfers that slow to a trickle.
- `logs/`: one file per month, kept for a year, with counts, sizes, times and reason codes only. File names, paths,
  usernames and passwords never go into them.
- `uploads/`: the file names and their status at each agency, readable only by you.
- `known_hosts`: the keys of SFTP servers. The first connection records a server's key, and a key that changes is
  refused.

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
