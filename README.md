# XSpace

A terminal workspace for microstock contributors. Pick a tool on the home screen, or type `/`.
When the box is too small, press **F1** to read its text and keys. Press **F2** to read a full status message.
On many Mac keyboards, hold fn with either key. Use the arrows, Page Up, Page Down, Home or End to scroll and
Esc to return.

Prepare sRGB JPEG copies, or send batches of photos and videos to microstock agencies over FTPS and SFTP.
XSpace runs on macOS, Linux and Windows as a single program with nothing else to install.

Bahasa Indonesia: [lihat di bawah](#bahasa-indonesia).

## Install

On macOS and Linux:

```sh
curl -LsSf https://github.com/Opustock/XSpace/releases/latest/download/install.sh | sh
```

With Homebrew, on macOS and Linux:

```sh
brew install opustock/tap/xspace
```

On Windows, in PowerShell:

```powershell
irm https://github.com/Opustock/XSpace/releases/latest/download/install.ps1 | iex
```

Then open a new terminal and run `xspace`.

The install script checks the download against the release's `SHA256SUMS`, then puts `xspace` in `~/.local/bin` and
its license files in `~/.local/share/doc/xspace`. When `~/.local/bin` isn't on your PATH, it adds a line to your
shell's startup file, such as `~/.zshrc`; for a shell it doesn't know, such as fish, it tells you to add it yourself.
Run it as yourself, not with `sudo`. On Windows it installs into `%LOCALAPPDATA%\Programs\XSpace` and adds that
folder to your user PATH.

Homebrew loads formulae only from taps you trust, and installing by the full name, as above, trusts this one formula.

Other ways:
- Download the archive for your system from [Releases](https://github.com/Opustock/XSpace/releases) and put `xspace`
  (`xspace.exe` on Windows) in a folder on your PATH.
- A particular version, such as a pre-release, installs with that release's own script:
  `curl -LsSf https://github.com/Opustock/XSpace/releases/download/v<version>/install.sh | sh`.
- To check a download, run `sha256sum -c SHA256SUMS --ignore-missing` next to it (on Windows, compare
  `Get-FileHash <file>` with `SHA256SUMS`). `gh attestation verify <file> -R Opustock/XSpace` shows which workflow
  and commit built it.

### Systems

| System | |
|---|---|
| macOS 27 on Apple silicon | tested on the maintainer's Mac and in CI |
| Linux on x64 and arm64: current distributions, such as Ubuntu 26.04 LTS | tested in CI only |
| Windows 11 26H2 on x64, and on Arm through emulation | tested in CI only |

Older versions may work, but aren't supported. The Linux builds are static, so they don't depend on the distribution's
libraries. Intel Macs aren't supported.

### macOS

XSpace isn't signed with an Apple Developer ID yet, so macOS can't tell that an update is the same app. The first
time a new version reads a saved password, when you send or try logging in, macOS asks for your login keychain
password, which is usually your Mac's password. Choose **Always Allow**: it then asks once per account until the next
update. **Allow** asks again every time.

A copy downloaded with a browser is blocked until you allow it in System Settings › Privacy & Security. The install
script and Homebrew don't get blocked.

### Windows

XSpace for Windows isn't signed yet. Windows may warn before it runs a copy downloaded with a browser: choose **More
info**, then **Run anyway**. The install command doesn't get the warning.

## Update

Run the install command again, or `brew upgrade opustock/tap/xspace` with Homebrew. The shell says when a newer
version is out: it asks GitHub at most once a day, and `/settings` turns this off.

## Uninstall

1. Remove each account with `/accounts`, or `xspace accounts remove <agency>`, so its password leaves the credential
   store.
2. Remove the program:
   - installed with the script on macOS or Linux: `rm ~/.local/bin/xspace` and `rm -r ~/.local/share/doc/xspace`,
     then the line `# Added by the XSpace installer` and the line after it from your shell's startup file;
   - with Homebrew: `brew uninstall xspace`, then `brew untap opustock/tap`;
   - on Windows: delete `%LOCALAPPDATA%\Programs\XSpace`, and remove it from Path in your user's environment
     variables.
3. Delete the settings folder, with your settings, logs and upload records (see
   [Settings and records](#settings-and-records)).

## Preparing photos

Open **Photo** from the home screen, or run `/photo`, and type, paste or drag in one JPEG or a folder. Subfolders stay
out. Choose **Original dimensions** or **Up to 50 MP** and the output folder, then check the paths and counts.
**See the details** shows the dimensions and any problems per file. Press **P** for the full paths. Choose **Process**,
check the output path and confirm to create copies. Progress and results stay on the same screen. No account or upload is involved.

```sh
xspace photo batch --dry-run
xspace photo batch --max-mp 50 --output ready --dry-run
xspace photo batch --max-mp 50 --output ready --yes
```

- Both choices re-encode each ready photo at JPEG quality 97, 4:4:4. The default keeps the pixel count.
  `--max-mp 50` reduces only images over 50 million pixels, without cropping or enlarging. It limits pixels,
  not file size. Copies over 45 MB are marked, not compressed again.
- XSpace applies EXIF orientation and converts supported RGB profiles such as Display P3 to sRGB. If there's
  no color information it assumes sRGB and says so. **Copies contain the new sRGB profile, not the original
  metadata** (including GPS, titles, keywords, copyright tags and C2PA credentials). Originals are unchanged.
- Use single-image, 8-bit RGB or YCbCr `.jpg` or `.jpeg` files. Grayscale, CMYK, conflicting color information
  and unsupported profiles are rejected. Limits: 72 MP, 16,384 pixels per side, 128 MiB per file, 8 MiB of
  headers, 1 MiB for the ICC profile and 64 scans. A header check can't detect every damaged JPEG.
- By default the output folder is `Edited/` or `Edited-50MP/` inside the selected folder or next to a single
  file. `--output` selects another folder. Use a different folder from the source, without links in either path.
  Keep the originals and the output drive in place until the run finishes.
- Use a private destination. On macOS and Linux, the output folder (or the nearest existing parent when creating it)
  must be yours and not writable by group or others. On macOS, extended ACLs granting access can also prevent
  saving. Choose a private folder instead. If a volume can't publish without overwriting, XSpace stops.
- Names and extensions stay the same. **Existing files are skipped without checking their contents.** To stop,
  press Esc in the shell or Ctrl+C and wait for the current photo to finish. Run again to make missing copies.
  Choose a new folder to start over. To upload the copies later, select just the output folder in `/upload`.

`--dry-run` never creates photos or output folders, even with `--yes`. Wait for the question before typing
`yes` (`ya` in Indonesian). Without a terminal, writing requires `--yes`. It processes only the ready photos. Exit codes: 0 for a valid preview or success (including existing
copies), 1 for rejected or failed photos, cancellation or an interrupted run, and 2 for invalid input, no JPEGs
or missing confirmation without a terminal.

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
Service on Linux. On macOS, each new version asks before it first reads them (see [macOS](#macos)). Without a Secret
Service, the shell asks for each password once per session and keeps it in memory only.

### Sending

1. Run `/upload` and add folders or files: type a path or drag them in. The preview counts direct subfolders
   but does not scan their contents unless you choose to include them.
2. Choose the agencies for each folder. Each folder can go to different agencies.
3. The check shows what each agency will get and why the rest stays behind. Choose **Send** to review the final
   counts by agency. **Back** is selected first. If any counts are cut off, enlarge the terminal before choosing
   **Send now**.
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
  file may remain". Wait ten minutes, as a file can show up late, and look for it in the agency's portal. Then open the
  unfinished upload in `/upload` and pick "Check held files" to mark it as arrived or have it sent with the rest.
- After three files in a row fail at one agency, XSpace stops sending there. The other agencies carry on.
- Slow transfers are marked, not restarted.
- A finished upload is remembered for 30 days. Sending the same files again shows when they went, but doesn't stop
  you, so move sent files out of the folder.

### Dreamstime video metadata

By default every agency gets the original file. For videos going to Dreamstime, choose **Dreamstime metadata…**
on the Check screen in `/upload`, then **Embed metadata from CSV…**. Type, paste or drag in the CSV path and press Enter.
Choose **See each video's metadata** to check the matches one at a time. Return to the check, choose **Send**,
then **Send now**.

From the command line, use `--dreamstime-csv`. XSpace adds titles, descriptions and keywords to MP4s on their way
to Dreamstime. It doesn't edit the source, make a second copy on disk or upload the CSV. Photos and videos for
other agencies stay as they are.

```sh
xspace upload batch --to dreamstime,shutterstock --dreamstime-csv videos.csv --dry-run
```

Use a UTF-8 CSV with a header and four required columns. For example:

```csv
Filename,Title,Description,Keywords
coast.mp4,Rocky coast,Waves break on the shore,"waves, rocky coast, sea"
```

- Match the full name, including case and `.mp4`. Don't include a folder. Header names ignore case. Extra columns
  are ignored and unused rows are counted. Separate keywords with commas or semicolons.
- Choose a regular file, not a link. Its path must also be valid UTF-8 so XSpace can save it for later.
  The limits are 8 MiB, 10,000 data rows, 64 columns, 16 KiB per field and 256 keywords per row.
- This option supports a limited set of single-track AVC MP4s with the movie header before the media and no audio.
  It won't replace existing titles, descriptions, keywords or XMP. A missing match, duplicate name, unsupported
  video or invalid CSV stops the whole batch, even with `--yes`. Check with `--dry-run` before sending.
- Keep the same CSV until the videos for Dreamstime have gone through. If it moved, select the identical file
  when resuming in `/upload`. If you repeat a command after Dreamstime has received all the videos, XSpace
  skips them and doesn't read the CSV while the upload is unfinished, unless you use `--all`.
- Keep the original videos in place. Replacing a video or reconnecting a drive can change its file identity.
  If XSpace can't verify the original, it won't reuse the metadata. Check the file and what already arrived
  at the agency before starting over.
- XSpace remembers which videos have already reached Dreamstime even if a new upload takes over the other
  destinations. By default a video sent with a different CSV won't be resent as part of the new upload.
- XSpace 0.1.1 can't read upload records while an unfinished upload uses a CSV or carries delivery history from
  a CSV upload. Finish these uploads before switching back.

### Command line

```sh
xspace upload batch --to shutterstock,vecteezy --dry-run   # what each agency would get
xspace upload batch --to shutterstock,vecteezy             # asks once, then sends
xspace upload batch --to dreamstime --yes                  # sends without asking, for scripts
```

`--subfolders` takes the files in subfolders too. `--all` also takes files already sent in an unfinished upload.
Without a terminal, XSpace sends only with `--yes`. `--dry-run` never sends. Ctrl+C finishes the files in progress, then
stops. Pressing it again stops at once and removes partial files where it can.

Exit codes: 0 when everything was sent or the preview is valid, 1 when the upload was cancelled, failed or didn't
finish, and 2 for invalid input, including a failed CSV check.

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
- `uploads/`: the file names and their status at each agency, readable only by you. An unfinished CSV upload also
  records the CSV path, fingerprints of its contents and the video headers, source file identities and sizes, and
  the metadata writer version. It doesn't store the titles, descriptions or keywords.
- `known_hosts`: the keys of SFTP servers. The first connection records a server's key, and a key that changes is
  refused.

## Privacy

XSpace has no telemetry. Besides the agencies you send to, it connects to two places:
- GitHub, at most once a day in the shell, to see whether a newer version is out. It's a plain HTTPS request with
  nothing about you or your files; GitHub sees your IP address, as when you open the releases page. `/settings` turns
  it off.
- A certificate authority, when an agency's FTPS server leaves out part of its certificate chain: XSpace fetches the
  missing certificate from the address that the agency's certificate gives.

Logs and upload records stay on your computer.

## Build from source

XSpace is written in Rust (1.100 or later).

```sh
cargo build --release
./target/release/xspace
```

## Bahasa Indonesia

XSpace adalah ruang kerja di terminal untuk kontributor microstock: pilih tool di layar utama, atau ketik `/`. Gunakan
**Foto** atau `/photo` untuk menyiapkan salinan JPEG sRGB, atau **Upload** untuk mengirim foto dan video lewat FTPS
dan SFTP.

Pasang di macOS dan Linux:

```sh
curl -LsSf https://github.com/Opustock/XSpace/releases/latest/download/install.sh | sh
```

atau dengan Homebrew: `brew install opustock/tap/xspace`. Di Windows, jalankan di PowerShell:

```powershell
irm https://github.com/Opustock/XSpace/releases/latest/download/install.ps1 | iex
```

Lalu buka terminal baru dan jalankan `xspace`. Bahasanya mengikuti sistemmu, dan bisa diganti lewat `/settings`.
Dengan **Foto**, pilih satu JPEG atau folder tanpa subfolder, lalu ukuran dan folder hasil. Periksa jalur dan jumlah berkas,
tekan **P** untuk jalur lengkap, lalu konfirmasikan prosesnya. Salinan di `Edited/` atau `Edited-50MP/` hanya
membawa profil sRGB, bukan metadata
asli. Foto asli tetap dan hasil lama tidak ditimpa. Coba `xspace photo batch --dry-run` untuk melihat pratinjau
tanpa membuat salinan. Lihat [batas dan izin folder](#preparing-photos).

Untuk mengirim hasilnya, simpan akun agency lewat `/accounts`, lalu pilih folder hasil saja di `/upload`.

Di macOS, setiap versi baru meminta izin sebelum pertama kali membaca password yang tersimpan. Masukkan password
keychain "login" (biasanya password Mac), lalu pilih **Always Allow**. Untuk update, jalankan perintah pasang lagi,
atau `brew upgrade opustock/tap/xspace`. Rincian lainnya ada di bagian bahasa Inggris di atas.

## License

Copyright © 2026 Debi Kurnia. XSpace is free software under the [GNU GPL v3.0](LICENSE), with the
additional terms in [NOTICE.md](NOTICE.md). The XSpace name and logo are covered separately in
[TRADEMARKS.md](TRADEMARKS.md).

This software is based in part on the work of the Independent JPEG Group.
