# Changelog

All notable changes to XSpace are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

- Upload previews count excluded subfolders without opening them to count their files.
- Preparing photos uses less memory when resizing large JPEGs to 50 MP.

## [0.4.0] - 2026-12-28

- The shell now runs full screen, with tools grouped by task on the home screen and a title showing where you are.
- `/upload` shows the source folder when you pick agencies and lists file counts and reasons for skipped files by agency.
- Before sending, `/upload` asks you to confirm the destinations with Back selected by default; Send now is available only when all counts fit.
- You can scroll through upload details, CSV rows and notices.
- `/photo` now takes three steps, hides zero counts and shows both folders and metadata warnings before confirmation.
- In `/photo`, press P to read full paths or Esc to discard a folder edit.
- Photo results no longer say copies are ready when processing stops or fails.
- Press a menu number to run the action, Esc to go back or close the command line, or Esc twice on the home screen to exit.
- The home menu follows language changes, and reopening the command line keeps its history.
- Descriptions and key hints use the terminal's text color; F1 shows clipped screens in a scrollable view and F2 shows the full status message.
- Doctor checks each folder once per visit without replacing an existing file.
- On macOS and Linux, interrupting the shell restores the terminal and lets active workers clean up.

## [0.3.1] - 2026-12-27

- `/photo` and `xspace photo` prepare sRGB JPEG copies with an optional 50 MP limit, leaving originals and existing files alone.
- `/photo` accepts a dropped JPEG or folder even when the terminal adds a space after its path.

## [0.2.0] - 2026-12-26

- `/upload` and `xspace upload --dreamstime-csv` can add metadata from a CSV to MP4s sent to Dreamstime without changing the originals.
- Retrying an unfinished upload skips videos already sent to Dreamstime, even across different CSVs, and doesn't need the CSV if no videos remain.
- When resuming a video with metadata, XSpace checks that the source file and the CSV contents still match.

## [0.1.1] - 2026-12-25

- Ctrl+C during `xspace upload` lets the files in progress finish, and a second Ctrl+C stops at once.
- On Windows, pressing Ctrl+C again no longer ends `xspace upload` before it has removed partial files.
- "Check held files" in an unfinished upload settles each held file on its own: it's at the agency, or it goes with the rest.
- For a file held for you to check, the log says why its transfer broke off and what was then found at the agency.

## [0.1.0] - 2026-12-24

- A terminal shell: type `/` for commands, with `/help`, `/about`, `/doctor` and `/settings`.
- English and Indonesian, following your system's language until you choose one.
- `xspace upload <folders> --to <agencies> --dry-run` shows which files Adobe Stock, Dreamstime, Shutterstock and
  Vecteezy would take, and why the others would stay behind.
- In the shell, `/upload` takes you from choosing folders and their agencies to a check of what each agency would
  get, and `/settings` opens as a panel.
- `/accounts` and `xspace accounts` keep each agency's username and server in the settings, and its password in
  the system's credential store.
- "Try logging in" in `/accounts`, and `xspace accounts test <agency>`, log in to the agency and read its folder
  without changing anything.
- Upload skips symbolic links even when you select the link itself.
- `/upload` remembers each folder's agencies and lets you review or discard unfinished uploads.
- `xspace upload` skips files sent in an unfinished upload unless you add `--all`.
- `/upload` sends files, shows progress by agency and lets you stop, resume or retry failed files.
- Each agency gets up to four files at a time, largest first; `connections` under `[upload]` changes the number,
  up to eight.
- A finished upload is remembered for 30 days, and sending the same files again shows when they went.
- `xspace upload` asks before sending and only previews without a terminal unless you pass `--yes`.
- When an agency won't delete a partial file, the upload carries on and holds that file for you to check.
- A transfer to Adobe Stock or Vecteezy that breaks off is held for you to check, not sent again, unless its partial
  file was found and removed.
- Upload stops sending to an agency after three files in a row fail there.
- Slow transfers are marked as slow but not restarted, unless `restart_slow = true` is set under `[upload]` in the
  settings file.
- A long list of folders in `/upload` scrolls, and the agencies' names stay in sight.
- `/upload` keeps responding while it reads a large folder, and Esc cancels adding one that takes too long.
- The shell says when a newer version is out and how to update, asking GitHub at most once a day; `/settings` turns
  this off.
- One command installs or updates XSpace on macOS, Linux and Windows after checking the download, and Homebrew
  installs it with `brew install opustock/tap/xspace`.
