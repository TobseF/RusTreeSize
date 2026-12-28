<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/title-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/title-light.svg">
    <img src="docs/images/title-light.svg" width="640" alt="RusTreeSize">
  </picture>
</h1>

<p align="center">
  <b>See what fills up your disk, and get the space back.</b><br>
  A fast disk usage viewer for Windows and Linux, with an interactive map, search and a command line tool.
</p>

<p align="center">
  <a href="#download">Download</a> ·
  <a href="#features">Features</a> ·
  <a href="#getting-started">Getting started</a> ·
  <a href="#using-the-app">Using the app</a> ·
  <a href="#command-line">Command line</a> ·
  <a href="#development">Development</a>
</p>

<p align="center">
  <img src="docs/images/tiles.png" width="100%" alt="Tiles view: every folder and file of a drive as a colored tile, sized by the space it uses">
</p>

RusTreeSize scans a drive or folder **once** and stores the result as a snapshot. After that,
there is no more waiting for the disk: zoom through folders, search millions of entries, find space hogs and
clean them up. You can open the snapshot again later, even if the drive is not connected.

## Download

| System               | Installer                                   | Portable (unzip and run) |
| -------------------- | ------------------------------------------- | ------------------------ |
| **Windows** (x86_64) | [⬇ Setup (.exe)][win-setup]                 | [⬇ ZIP][win-portable]    |
| **Linux** (x86_64)   | [⬇ Debian/Ubuntu package (.deb)][linux-deb] | [⬇ ZIP][linux-portable]  |

All versions: [Releases][releases]

<!-- For every release: change the version here (twice per link). -->

[releases]: https://github.com/TobseF/RusTreeSize/releases

[win-setup]: https://github.com/TobseF/RusTreeSize/releases/download/v0.1.0/rustreesize-0.1.0-windows-x86_64-setup.exe

[win-portable]: https://github.com/TobseF/RusTreeSize/releases/download/v0.1.0/rustreesize-0.1.0-windows-x86_64-portable.zip

[linux-deb]: https://github.com/TobseF/RusTreeSize/releases/download/v0.1.0/rustreesize_0.1.0_amd64.deb

[linux-portable]: https://github.com/TobseF/RusTreeSize/releases/download/v0.1.0/rustreesize-0.1.0-linux-x86_64-portable.zip

## Features

- ⚡ **Fast**: scans in parallel; 8.9 million entries on an NVMe drive took 51 seconds, plus 1–2 minutes to build the snapshot ([details](#scanning))
- 🗺 **Three views**: nested tiles, sunburst and a classic explorer with a sortable table
- 🔍 **Search**: wildcards, regular expressions, filters for type, folder and minimum size; under 0.1 s for 9 million entries
- 🗑 **Safe cleanup**: collect files and folders first, then move them to the recycle bin after a confirmation
- 📸 **Snapshots**: one file per scan, compressed to about 1/5 of its size
- 🔗 **Honest numbers**: shows the space really used on disk and counts hardlinks only once
- 🎨 **Seven themes**, dark and light, in English and German
- 💼 **Portable**: runs without installation and keeps its settings in its own folder
- ⌨ **Command line tool**: largest files, file types, possible duplicates, or your own SQL queries

### Find the big ones at a glance

<table>
  <tr>
    <td width="50%"><img src="docs/images/sunburst.png" alt="Sunburst view: folders as rings around the center"></td>
    <td width="50%"><img src="docs/images/explorer.png" alt="Explorer view: folder tree and a table with size, share and date"></td>
  </tr>
  <tr>
    <td align="center"><b>Sunburst</b>: folder levels as rings</td>
    <td align="center"><b>Explorer</b>: folder tree and sortable details</td>
  </tr>
</table>

### Search the whole drive

Type a name or a pattern such as `*.mp4`. The hits are sorted by size, and a double-click takes you to the file.

<p align="center"><img src="docs/images/search.png" width="100%" alt="Search results for *.mp4 with location, size and date"></p>

### Clean up without surprises

Collect what you no longer need from any view. The list shows how much space you get back, and nothing is
moved to the recycle bin before you confirm.

<p align="center"><img src="docs/images/delete-list.png" width="100%" alt="Delete list with four entries and the confirmation dialog"></p>

### Make it yours

<table>
  <tr>
    <td width="50%"><img src="docs/images/themes.png" alt="Theme selection with seven themes"></td>
    <td width="50%"><img src="docs/images/tiles-light.png" alt="Tiles view in the light theme Paper"></td>
  </tr>
  <tr>
    <td align="center">Seven themes to choose from</td>
    <td align="center">The light theme “Paper”</td>
  </tr>
</table>

## Getting started

1. [Download](#download) and start RusTreeSize.
2. Click **New snapshot** and choose a drive or a folder.
3. Click a tile to zoom in, press Backspace to go back up. Right-click for more actions.

<p align="center"><img src="docs/images/new-snapshot.png" width="600" alt="New snapshot dialog with drives, used and free space"></p>

**Windows:** the programs are not code-signed, so SmartScreen may warn on first start. For the most complete
result, run the scan as administrator; otherwise protected folders are skipped.

The Windows installer can add **RusTreeSize Scan** to the right-click menu of folders and drives (optional,
selected by default). On Windows 11 it is under "Show more options".

**Linux:** needs glibc 2.36 or newer (Debian 12, Ubuntu 24.04 or later). Install the package with
`sudo apt install ./rustreesize_<version>_amd64.deb`.

The portable variants contain a `rustreesize.ini`, so settings and snapshots stay inside their folder.
The installed variants use `%USERPROFILE%\.rustreesize\` (Windows) or `~/.rustreesize/` (Linux).

## Using the app

```powershell
.\rustreesize-gui.exe                     # opens the newest snapshot
.\rustreesize-gui.exe snapshots\C_....trsnp  # a specific snapshot
.\rustreesize-gui.exe --scan D:\Photos       # scans the folder into a new snapshot
```

- **Tiles** (nested treemap), **Sunburst**, **Explorer** (tree + sortable detail table)
- Click = zoom in, Backspace = one level up, mouse back/forward buttons (or Alt+←/→) = history, breadcrumbs at the top
- Right-click (everywhere): Zoom in · Open · Show in file manager · Copy path · Rescan · Hide · Collect for deletion
- "Rescan" scans the folder in the background and updates the snapshot at that place (including parent totals)
- "Hide" in the context menu takes a file or folder out of all views, the search and all totals. Nothing on the drive or in the
  snapshot is changed. A bar at the bottom lists what is hidden, to show it again. It is kept after a rescan, but not after
  opening another snapshot or closing the program.
- Delete list at the bottom: collected entries → "To recycle bin …" (with confirmation). Successfully deleted entries are removed from the snapshot.
  On Windows, Windows asks before permanently deleting files that are too large for the recycle bin.
  On Linux the freedesktop.org trash is used; whatever cannot be moved there stays in place.
- Side list on the right: hovering highlights the tile, clicking navigates
- Tile options above the tiles: names on/off, and colors by folder, by file type (extension) or by type group (videos, images,
  backups, AI models, temporary files …). The type or group that takes the most space gets the first color of the theme.
  Unknown types are gray. Files and folders that are too small for tiles of their own are summed up by type, so their area
  still shows the right colors in the right proportion; the tooltip lists the types.
- File types below the side list: total size and number of files of every type or type group in the current folder, with the
  color of its tiles. Drag the title line to resize the panel; pushed all the way down (or clicked) it docks at the bottom.
  A click on a type or type group searches for its files in the current folder.
- "Open in Explorer" at the bottom opens the current folder in the file manager
- Small entries are grouped as "N smaller" (dark tiles)
- Hidden folders/files (Windows attribute, on Linux names starting with a dot) and their content are hatched (can be turned off), italic in lists
- Top right: 📂 open snapshot file, 🗄 compress the loaded snapshot, ⚙ settings

### Snapshots in the GUI

- **➕ New snapshot**: dialog with all drives or mount points (usage, free space) or any folder (text field or "Browse …"), adjustable number of threads; shows the free space at the storage location. Runs in the background, then the new snapshot is loaded.
- **⟲ Refresh**: rescans the base path stored in the snapshot (`meta.basis`, `meta.root` in older snapshots) completely and replaces the file; your current position is kept.

### Search

- Search field at the top (Ctrl+F), Enter starts; the "🔍 Search" tab shows the hits as a file list like in the explorer view, with a "Location" column
- `*` and `?` as wildcards, otherwise "name contains"; filters: all/files/folders, only in the current folder, minimum size
- "Regex": the search text is a [regular expression](https://docs.rs/regex/latest/regex/#syntax), e.g. `^IMG_\d{4}\.jpe?g$`. Upper and lower case are always ignored.
- Double-click: open a folder or show the file highlighted in the explorer tab; right-click: context menu
- Duration for 9 million entries: 0.02–0.09 s with "Speed up search", otherwise about 1 s, and much longer if the snapshot has to be read from the drive first (max. 5000 hits, largest first)
- "Speed up search" (setting, on by default) keeps all names of the open snapshot in RAM, about 60 MB per million entries. They are loaded in the background with low priority, after the snapshot is on the screen, and every other query goes first. Until then the search reads the database.

## Settings (`rustreesize.ini`)

RusTreeSize looks **next to the executable** first (portable mode, takes precedence), otherwise in
`%USERPROFILE%\.rustreesize\rustreesize.ini` or `~/.rustreesize/rustreesize.ini` (created on the first start of the GUI).
In the GUI under ⚙: theme (Hazelnut, Midnight Neon, Autumn Forest, Dracula, Nordic, Sunset, Paper),
language (Automatic/Deutsch/English; automatic = system language), snapshot folder, scan threads,
save compressed, disk cache, hatch hidden folders/files, speed up search, clear cache, "Make portable".
The command line tool uses snapshot folder, threads, compression and disk cache from the same file as defaults.

## Command line

The command line tool speaks English. The examples use Windows syntax; on Linux, write `rustreesize` or
`./rustreesize` and Linux paths.

### Scanning

```powershell
.\rustreesize.exe scan C:\ -t 32          # snapshot to .\snapshots\C_<date>.trsnp, errors in .log
.\rustreesize.exe bench C:\Windows        # find the best number of threads
.\rustreesize.exe scan E:\ -m mft          # read the NTFS file table (administrator console)
```

In an **administrator console**, SeBackupPrivilege is enabled, so there are hardly any "access denied" errors.
Locked folders are recorded in the `.log` file and the scan continues.

Benchmark (Windows, Ryzen 7950X3D, NVMe, 2026-12-19): plateau of ~200k entries/s from ~12 threads,
full C: scan (8.9 million entries) in 51 s, building the database ~1–2 min, database 1.6 GB.

#### Scan methods (Windows)

`-m auto|folders|mft`, in the GUI under "Options" of the new snapshot and in the settings:

- `folders` lists folder by folder. Works everywhere.
- `mft` reads the file table (Master File Table) of an NTFS drive directly, like
  [rust-dirstat](https://github.com/joreeves/rust-dirstat). Needs administrator rights.
- `auto` (default) uses `mft` for complete NTFS drives if started as administrator, otherwise `folders`.
  Rescanning a folder in the GUI always uses `folders`.

| Drive (2026-12-23)                          | Entries     | `folders` | `mft`  |
| ------------------------------------------- | ----------- | --------- | ------ |
| 0.8 TB partition, hard disk                 | 55k         | 12.8 s    | 1.0 s  |
| 4.6 TB partition, hard disk                 | 175k        | 35 s      | 1.6 s  |
| 4.6 TB partition, hard disk                 | 1.1 million | 292 s     | 13 s   |
| 20 TB, hard disk                            | 2.1 million | 420 s     | 12 s   |
| 1 TB, NVMe                                  | 123k        | 0.4 s     | 0.2 s  |
| 4 TB, NVMe, file table in the Windows cache | 9.2 million | 27–48 s   | 5–16 s |

Only the scan without building the database, one run each except for the last row. `mft` reads the whole file
table (1 KB per file, 9 GB in the last row), so the drive's sequential speed is the limit if it is not cached:
the 4 TB drive only delivered 65 MB/s that day, and an uncached scan took 144 s.

Changes of the last few seconds can be missing with `mft`. Sizes can differ from `folders`: the folder listing
of NTFS can hold outdated sizes, for example of open log files or files with several hardlinks.

If the direct read fails with "not supported" (error 50), start RusTreeSize from Explorer or the start menu. This
was seen in programs started by a sandboxed app. `auto` lists the folders then and notes the reason in the `.log` file.

### Queries (without -d: newest snapshot)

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

### Compressed snapshots

```powershell
.\rustreesize.exe scan C:\ --compress        # writes a compressed C_<date>.trsnp (default according to rustreesize.ini)
.\rustreesize.exe compress snapshots\X.db     # X.db → X.trsnp (the original is removed, --keep keeps it)
.\rustreesize.exe decompress snapshots\X.trsnp   # unpacks in place
.\rustreesize.exe -d snapshots\X.trsnp ls C:\Users    # -d also reads older .db, .db.zst and .zip
```

Snapshots are named `.trsnp`, compressed or not (detected by content). The Windows installer and the
.deb associate `.trsnp` with the GUI.

A compressed snapshot is a ZIP archive:

| File              | Content                                                                                           |
| ----------------- | ------------------------------------------------------------------------------------------------- |
| `info.ini`        | `date` of the scan, `type` (`drive` or `folder`), scanned `path`, number of `files` and `folders` |
| `thumbnail.png`   | the tile view without labels (theme Hazelnut)                                                     |
| `snapshot.db.zst` | the SQLite database                                                                               |

The Windows installer also registers a thumbnail handler (`rustreesize_thumbs.dll`), so Explorer shows the
tile view instead of the file icon. The portable version does not register anything. Uncompressed snapshots
and ones written by earlier versions keep the icon until they are rescanned.

Format: **zstd level 9** in independent 64 KB chunks with a table of contents (the official
[seekable format](https://github.com/facebook/zstd/tree/dev/contrib/seekable_format), so other zstd programs can
unpack it). SQLite reads it **directly**: only the chunks that are needed are decompressed, and nothing is
unpacked to the drive. Measured on a snapshot with 9 million entries (1.7 GB, NVMe drive):

|                                 | Read directly (default) | With disk cache               |
| ------------------------------- | ----------------------- | ----------------------------- |
| First opening (`info`)          | 0.05 s                  | 1.7 s, afterwards 0.05 s      |
| RAM of the GUI after opening    | 30–45 MB more           |                               |
| Space in the temp folder        | none                    | 1.7 GB per snapshot           |
| Size of the snapshot            | 334 MB                  | 334 MB                        |

"Disk cache (saves RAM)" in the settings (`disk_cache=true`) unpacks a snapshot once into `rustreesize-cache` in
the temp folder (`%TEMP%` or `/tmp`) instead. The copy is reused as long as the snapshot does not change, and the 3
most recently used ones are kept. The setting applies from the next opening.

Without the disk cache the temp folder is only used in these cases:

- While a snapshot is created or changed (rescan, delete). The file is deleted afterwards.
- For compressed snapshots of earlier versions and `.zip` files containing a .db: they cannot be read directly and
  are unpacked like with the disk cache. "⟲ Refresh", rescan and delete write them in the new format.

[`bench/snapshot-read`](bench/snapshot-read/README.md) compares other algorithms, levels and chunk sizes.

## Known limitations

- Hardlinks are detected by file ID (NTFS) or inode and counted only once (`dup=1` = additional name).
  Hardlinks to files outside the scanned folder count fully there.
- Junctions and symlinks are not followed (counted as skipped links).
- On Linux a scan stays on the file system of the start folder (like `du -x`): other mounts and btrfs
  subvolumes are listed in the `.log` file and need their own scan.
- On Linux, file names that are not valid UTF-8 are stored altered and cannot be deleted from the GUI.
- Cloud placeholders (OneDrive, CrossDevice) have large "data" but small "size" values.

## Development

### Building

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

[`.github/workflows/build.yml`](.github/workflows/build.yml) builds all four files on every push to `main` and
for pull requests; they are attached to the run as artifacts. To publish a release:

1. Set the version in `Cargo.toml` **and** `gui/Cargo.toml`, run `cargo build` (updates `Cargo.lock`).
2. Change the version in the download links of this README.
3. Commit and push, and wait until the build is green.
4. Push a matching tag, for example `git tag v0.2.0 && git push origin v0.2.0`.

The workflow then creates the GitHub release with all four files. The build fails if the tag does not match the
version in `Cargo.toml`. Do not create the release for that tag by hand beforehand, or the last step fails.


