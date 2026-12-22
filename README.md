# RusTreeSize

Parallel disk snapshot tool (Rust) → a single SQLite file → fast queries from the command line, plus a
graphical viewer. Runs on Windows and Linux (x86_64).

> The command line tool speaks English. The GUI is available in English and German.

## Installation

Download the files from the project's **Releases** page:

| File | Contents |
|---|---|
| `rustreesize-<version>-windows-x86_64-setup.exe` | Windows installer (Program Files, Start menu entry, uninstaller) |
| `rustreesize-<version>-windows-x86_64-portable.zip` | Windows portable: unzip and run |
| `rustreesize_<version>_amd64.deb` | Debian/Ubuntu package: `sudo apt install ./rustreesize_<version>_amd64.deb` |
| `rustreesize-<version>-linux-x86_64-portable.zip` | Linux portable: unzip and run |

The portable variants contain a `rustreesize.ini`, so settings and snapshots stay inside their folder.
The installed variants use `%USERPROFILE%\.rustreesize\` (Windows) or `~/.rustreesize/` (Linux).

The Linux builds need glibc 2.36 or newer (Debian 12, Ubuntu 24.04 or later). The Windows binaries are
not code-signed, so SmartScreen may warn on first start.

The examples below use Windows syntax. On Linux, write `rustreesize` or `./rustreesize` and Linux paths.

## Scanning
```powershell
.\rustreesize.exe scan C:\ -t 32          # snapshot to .\snapshots\C_<date>.trsnp, errors in .log
.\rustreesize.exe bench C:\Windows        # find the best number of threads
```
In an **administrator console**, SeBackupPrivilege is enabled, so there are hardly any "access denied" errors.
Locked folders are recorded in the `.log` file and the scan continues.

Benchmark (Windows, Ryzen 7950X3D, NVMe, 2026-12-19): plateau of ~200k entries/s from ~12 threads,
full C: scan (8.9 million entries) in 51 s, building the database ~1–2 min, database 1.6 GB.

## Compressed snapshots
```powershell
.\rustreesize.exe scan C:\ --compress        # writes a compressed C_<date>.trsnp (default according to rustreesize.ini)
.\rustreesize.exe compress snapshots\X.db     # X.db → X.trsnp (the original becomes the cache, --keep keeps it)
.\rustreesize.exe decompress snapshots\X.trsnp   # unpacks in place
.\rustreesize.exe -d snapshots\X.trsnp ls C:\Users    # -d also reads older .db, .db.zst and .zip
```
Snapshots are named `.trsnp`, compressed or not (detected by content). The Windows installer and the
.deb associate `.trsnp` with the GUI.

Format: **zstd level 9**. Measured on the 1.6 GB snapshot: zstd 258 MB in 2.7 s (unpacking 1.6 s),
ZIP/Deflate 342–349 MB in 35 s (unpacking 3.6 s). SQLite needs random access, so an archive is unpacked
once into `rustreesize-cache` in the temp folder (`%TEMP%` or `/tmp`). The cached copy is reused as long as
the archive does not change (the 3 most recently used ones are kept). Changes made in the GUI (rescan,
delete) rewrite the archive afterwards. Existing `.zip` files (containing a .db) can be read.

## Settings (`rustreesize.ini`)
RusTreeSize looks **next to the executable** first (portable mode, takes precedence), otherwise in
`%USERPROFILE%\.rustreesize\rustreesize.ini` or `~/.rustreesize/rustreesize.ini` (created on the first start of the GUI).
In the GUI under ⚙: theme (Hazelnut, Midnight Neon, Autumn Forest, Dracula, Nordic, Sunset, Paper),
language (Automatic/Deutsch/English; automatic = system language), snapshot folder, scan threads,
save compressed, hatch hidden folders/files, clear cache, "Make portable".
The command line tool uses snapshot folder, threads and compression from the same file as defaults.

## Queries (without -d: newest snapshot)
```powershell
.\rustreesize.exe ls C:\Users\user          # one level, sorted by size
.\rustreesize.exe ls 6789 -s alt             # continue by ID, oldest first
.\rustreesize.exe top -n 50 --under C:\dev   # largest files
.\rustreesize.exe top --dirs --older-days 365
.\rustreesize.exe ext --under C:\Users\user # by file extension
.\rustreesize.exe find node_modules --dirs
.\rustreesize.exe dupes --min-gb 2           # possible duplicates (same size)
.\rustreesize.exe sql "SELECT ..."           # tables: entries, meta
```
Columns: **Size** = space used on disk, **Data** = logical file size.
Folder values are recursive. `newest` = most recent change in the subtree.

## GUI
```powershell
.\rustreesize-gui.exe                     # opens the newest snapshot
.\rustreesize-gui.exe snapshots\C_....trsnp  # a specific snapshot
```
- **Tiles** (nested treemap), **Sunburst**, **Explorer** (tree + sortable detail table)
- Click = zoom in, Backspace = one level up, mouse back/forward buttons (or Alt+←/→) = history, breadcrumbs at the top
- Right-click (everywhere): Zoom in · Open · Show in file manager · Copy path · Rescan · Collect for deletion
- "Rescan" scans the folder in the background and updates the snapshot at that place (including parent totals)
- Delete list at the bottom: collected entries → "To recycle bin …" (with confirmation). Successfully deleted entries are removed from the snapshot.
  On Windows, Windows asks before permanently deleting files that are too large for the recycle bin.
  On Linux the freedesktop.org trash is used; whatever cannot be moved there stays in place.
- Side list on the right: hovering highlights the tile, clicking navigates
- "Open in Explorer" at the bottom opens the current folder in the file manager
- Small entries are grouped as "N smaller" (dark tiles)
- Hidden folders/files (Windows attribute, on Linux names starting with a dot) and their content are hatched (can be turned off), italic in lists
- Top right: 📂 open snapshot file, 🗜 compress the loaded snapshot, ⚙ settings

### Snapshots in the GUI
- **＋ New snapshot**: dialog with all drives or mount points (usage, free space) or any folder (text field or "Browse …"), adjustable number of threads; shows the free space at the storage location. Runs in the background, then the new snapshot is loaded.
- **⟲ Refresh**: rescans the base path stored in the snapshot (`meta.basis`, `meta.root` in older snapshots) completely and replaces the file; your current position is kept.

### Search
- Search field at the top (Ctrl+F), Enter starts; the "🔍 Search" tab shows the hits as a file list like in the explorer view, with a "Location" column
- `*` and `?` as wildcards, otherwise "name contains"; filters: all/files/folders, only in the current folder, minimum size
- Double-click: open a folder or show the file highlighted in the explorer tab; right-click: context menu
- Duration: ~4 s over 9 million entries, usually < 0.1 s when limited to one folder (max. 5000 hits, largest first)

## Building
```sh
cargo build --release --workspace   # output in target/release
```

Release packages are built on Linux (Windows is cross-compiled with MinGW and packaged with NSIS):
```sh
docker build -t rustreesize-build packaging
docker run --rm -v "$PWD:/src" -w /src -e CARGO_TARGET_DIR=/tmp/target rustreesize-build \
  sh -c "sh packaging/build-linux.sh && sh packaging/build-windows.sh"   # files in dist/
```

### CI and releases
`.gitlab-ci.yml` builds all four files on every push; it needs only a Linux runner with the Docker executor.
To publish a release:

1. Set the version in `Cargo.toml` **and** `gui/Cargo.toml`, run `cargo build` (updates `Cargo.lock`), commit.
2. Push a matching tag, for example `git tag v0.2.0 && git push origin v0.2.0`.

The pipeline uploads the files to the project's package registry and creates the GitLab release with links
to them. Do not create the release for that tag by hand beforehand, or the release job fails.

## Known limitations
- Hardlinks are detected by file ID (NTFS) or inode and counted only once (`dup=1` = additional name).
  Hardlinks to files outside the scanned folder count fully there.
- Junctions and symlinks are not followed (counted as skipped links).
- On Linux a scan stays on the file system of the start folder (like `du -x`): other mounts and btrfs
  subvolumes are listed in the `.log` file and need their own scan.
- On Linux, file names that are not valid UTF-8 are stored altered and cannot be deleted from the GUI.
- Cloud placeholders (OneDrive, CrossDevice) have large "data" but small "size" values.
