# Benchmark: reading compressed snapshots without the temp folder

Compares ways to open a compressed snapshot. Windows only, not part of the main workspace.

- `today`: unpack the zstd stream to a temporary database (what `src/archive.rs` does without a cached copy)
- `cached`: the database is already unpacked
- `plainram`: uncompressed database, read into RAM completely
- `all`: independently compressed chunks, unpacked into RAM completely on all cores
- `demand`: the same file, but a read-only SQLite VFS unpacks only the chunks SQLite asks for
  (128 MB cache, reads 4 MB ahead on all cores during a table scan)

The chunk file is the [zstd seekable format](https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md):
with zstd it is a normal `.zst`. Stored as `snapshot.db.zst` in a `.trsnp`, version 0.1.0 unpacks it to the identical database.

## Running

```sh
cargo run --release -- prepare DIR SNAPSHOT.trsnp      # copies and unpacks into DIR (contains the file list!)
cargo run --release -- build DIR zstd9:64              # codec:chunk size in KB; one process per dictionary codec
cargo run --release -- suite DIR today:-:0:0,cached:-:0:0,demand:zstd9:64:128 ssd 3 light   # how:codec:KB:cache in MB
```

`ssd` drops the snapshot from the file cache of Windows first; `ram` has it in RAM before the clock starts.
`heavy` adds the statistics by extension. The suite stops if two variants return different query results.

## Results (2026-12-24)

9.0 million entries, 1688 MB database, 272 MB as `.trsnp`; Ryzen 9 7950X3D (16 threads), NVMe SSD. Median of 3 runs,
`heavy.tsv` one run. All numbers are in `results/`; times in ms, `MB view` and `MB names` are peak private memory
after the clicks and after loading the names.

- "First view" is opening plus all queries of the tile view at 1600x900, without drawing.
- `ram` + `cached`: `open` includes about 50 ms for releasing a buffer of the benchmark; ignore it.
- Not measured: drives other than this SSD, writing (rescan, delete), a scan straight into the new format.
