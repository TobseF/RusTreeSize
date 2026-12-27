//! See README.md. Every measurement runs in its own process (`run`), started by `suite`.

mod store;
mod vfs;
mod work;

use rayon::prelude::*;
use rusqlite::{Connection, OpenFlags};
use std::fs::File;
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Instant;
use store::{Codec, Source, Store};

const RECT: [f64; 4] = [0.0, 0.0, 1600.0, 900.0];

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

/// Opening a file unbuffered makes Windows drop its cached pages, so the next read comes from the drive
fn purge(p: &Path) {
    drop(std::fs::OpenOptions::new().read(true).custom_flags(0x2000_0000).open(p).unwrap());
}

/// The zstd stream inside a `.trsnp`
fn snapshot_stream(p: &Path, ram: Option<&[u8]>) -> Box<dyn Read> {
    let mut z = zip::ZipArchive::new(BufReader::new(File::open(p).unwrap())).unwrap();
    let e = z.by_name("snapshot.db.zst").unwrap();
    let (at, len) = (e.data_start(), e.compressed_size());
    if let Some(r) = ram {
        return Box::new(io::Cursor::new(r[at as usize..(at + len) as usize].to_vec()));
    }
    let mut f = File::open(p).unwrap();
    io::Seek::seek(&mut f, io::SeekFrom::Start(at)).unwrap();
    Box::new(BufReader::with_capacity(4 << 20, f.take(len)))
}

/// What archive.rs does today
fn unpack(p: &Path, ram: Option<&[u8]>, out: &Path) {
    let mut w = BufWriter::with_capacity(4 << 20, File::create(out).unwrap());
    zstd::stream::copy_decode(snapshot_stream(p, ram), &mut w).unwrap();
    w.flush().unwrap();
}

fn file(dir: &Path, codec: &str, kb: usize) -> PathBuf {
    dir.join(format!("{codec}-{kb}k.blk"))
}

/// Compresses the database and measures the pure codec speed in RAM
fn build(dir: &Path, codec: &str, kb: usize) {
    let db = std::fs::read(dir.join("plain.db")).unwrap();
    let c = Codec::parse(codec);
    let out = file(dir, codec, kb);
    let t = Instant::now();
    let size = store::write(&db, c, kb << 10, &out).unwrap();
    let pack = ms(t);
    let s = Store::open(&out, Source::Ram(std::fs::read(&out).unwrap()), c, 0);
    // one thread, a spread of chunks (about 200 MB)
    let step = (db.len() / (200 << 20)).max(1);
    let mut buf = vec![0; s.chunk];
    let mut one = (0.0, 0usize);
    for round in 0..2 {
        let t = Instant::now();
        let mut n = 0;
        for i in (0..s.chunks() - 1).step_by(step) {
            s.decode_range(i, i + 1, &mut buf, false);
            n += buf.len();
        }
        if round == 1 {
            one = (ms(t), n);
        }
    }
    let mut all = Vec::new();
    for i in 0..5 {
        let t = Instant::now();
        let d = s.decode_all();
        all.push(ms(t));
        if i == 0 {
            assert!(d == db, "content differs");
        }
    }
    all.sort_by(f64::total_cmp);
    println!(
        "codec\t{codec}\t{kb}\t{:.1}\t{:.2}\t{pack:.0}\t{:.2}\t{:.1}\t{:.0}",
        size as f64 / 1e6,
        db.len() as f64 / size as f64,
        one.1 as f64 / one.0 / 1e6,
        one.0 * 1e3 / (one.1 / s.chunk) as f64,
        all[2]
    );
}

fn memory() -> (f64, f64) {
    use windows_sys::Win32::System::{ProcessStatus::*, Threading::GetCurrentProcess};
    unsafe {
        let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, std::mem::size_of_val(&m) as u32);
        (m.PeakPagefileUsage as f64 / 1e6, m.PeakWorkingSetSize as f64 / 1e6)
    }
}

/// `how`: today | cached | plainram | all | demand   `from`: ssd | ram   `cap`: MB of chunk cache
fn run(dir: &Path, how: &str, codec: &str, kb: usize, from: &str, cap: usize, heavy: bool) {
    let archive = match how {
        "today" => dir.join("source.trsnp"),
        "cached" | "plainram" => dir.join("plain.db"),
        _ => file(dir, codec, kb),
    };
    let ids: Vec<i64> = std::fs::read_to_string(dir.join("ids.txt")).unwrap().lines().map(|l| l.parse().unwrap()).collect();
    let (folders, hit_ids) = ids.split_at(200);
    let ram = from == "ram";
    // ram: the archive is in RAM before the clock starts; `cached` uses the file cache of Windows
    let bytes = if ram { std::fs::read(&archive).unwrap() } else { Vec::new() };
    if !ram {
        purge(&archive);
    }
    let base_mem = memory().0;
    vfs::register();
    rayon::broadcast(|_| ()); // start the threads

    let tmp = dir.join("unpacked.db");
    let t = Instant::now();
    let src = |b: Vec<u8>| if ram { Source::Ram(b) } else { Source::File(File::open(&archive).unwrap()) };
    let mut plain = None;
    let c = Codec::parse(if codec == "-" { "lz4" } else { codec });
    match how {
        "today" => {
            unpack(&archive, ram.then_some(&bytes[..]), &tmp);
            plain = Some(tmp.clone());
        }
        "cached" => {
            drop(bytes);
            plain = Some(archive.clone());
        }
        "plainram" => _ = vfs::DB.set(vfs::Backend::Ram(if ram { bytes } else { std::fs::read(&archive).unwrap() })),
        "all" => _ = vfs::DB.set(vfs::Backend::Ram(Store::open(&archive, src(bytes), c, 0).decode_all())),
        "demand" => _ = vfs::DB.set(vfs::Backend::Blocks(Store::open(&archive, src(bytes), c, cap << 20))),
        _ => panic!("{how}"),
    }
    let connect = || {
        let ro = OpenFlags::SQLITE_OPEN_READ_ONLY;
        let c = match &plain {
            Some(p) => Connection::open_with_flags(p, ro),
            None => Connection::open_with_flags_and_vfs("snapshot", ro, vfs::NAME),
        }
        .unwrap();
        // chunks on demand have their own cache, SQLite needs only a small one
        let kb = if how == "demand" { 16_000 } else { 200_000 };
        c.execute_batch(&format!("PRAGMA mmap_size=4294967296; PRAGMA cache_size=-{kb}; PRAGMA temp_store=MEMORY;")).unwrap();
        c
    };
    let mut h = DefaultHasher::new();
    let db = connect();
    let meta: Vec<String> = db.prepare("SELECT value FROM meta").unwrap().query_map([], |r| r.get(0)).unwrap().map(|x| x.unwrap()).collect();
    assert!(!meta.is_empty());
    let open = ms(t);
    work::tiles(&db, 0, RECT, 0, &mut h);
    let first = ms(t);
    let mut clicks: Vec<f64> = folders
        .iter()
        .map(|&id| {
            let t = Instant::now();
            work::tiles(&db, id, RECT, 0, &mut h);
            ms(t)
        })
        .collect();
    clicks.sort_by(f64::total_cmp);
    let click_mem = memory().0 - base_mem;
    let time = |f: &mut dyn FnMut(&Connection)| {
        let c = connect();
        let t = Instant::now();
        f(&c);
        ms(t)
    };
    let hits = time(&mut |c| work::hits(c, hit_ids, &mut h));
    let names = time(&mut |c| work::names(c, &mut h));
    let mem = memory();
    let top = time(&mut |c| work::top(c, &mut h));
    let (mut ext, mut ext_scan) = (f64::NAN, f64::NAN);
    let light = h.finish();
    if heavy {
        ext_scan = time(&mut |c| work::ext(c, true, &mut h));
        ext = time(&mut |c| work::ext(c, false, &mut h));
    }
    drop(db);
    if how == "today" {
        std::fs::remove_file(&tmp).unwrap();
    }
    println!(
        "{open:.1}\t{first:.1}\t{:.2}\t{:.2}\t{hits:.1}\t{names:.0}\t{top:.1}\t{ext_scan:.0}\t{ext:.0}\t{click_mem:.0}\t{:.0}\t{light:016x}",
        clicks[100],
        clicks[190],
        mem.0 - base_mem
    );
}

/// `list`: how:codec:kb:cap separated by commas
fn suite(dir: &Path, list: &str, from: &str, reps: usize, heavy: &str) {
    let jobs: Vec<Vec<&str>> = list.split(',').map(|j| j.split(':').collect()).collect();
    let mut res: Vec<Vec<Vec<f64>>> = vec![Vec::new(); jobs.len()];
    let mut hash: Option<String> = None;
    // round by round, so that a disturbance does not hit all runs of one variant
    for _ in 0..reps {
        for (j, r) in jobs.iter().zip(&mut res) {
            let o = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["run", dir.to_str().unwrap(), j[0], j[1], j[2], from, j[3], heavy])
                .output()
                .unwrap();
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            assert!(o.status.success(), "{j:?}: {}", String::from_utf8_lossy(&o.stderr));
            let (nums, hs) = s.rsplit_once('\t').unwrap();
            assert_eq!(hash.get_or_insert(hs.into()), hs, "{j:?}: different query results");
            r.push(nums.split('\t').map(|x| x.parse().unwrap()).collect());
        }
    }
    for (j, r) in jobs.iter().zip(&res) {
        let col = |k: usize| {
            let mut v: Vec<f64> = r.iter().map(|x| x[k]).collect();
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        let spread = |k: usize| r.iter().map(|x| x[k]).fold((f64::MAX, 0f64), |a, x| (a.0.min(x), a.1.max(x)));
        let (lo, hi) = spread(1);
        let v: Vec<String> = (0..r[0].len()).map(|k| format!("{:.1}", col(k))).collect();
        println!("{from}\t{}\t{}\t[{lo:.0}-{hi:.0}]", j.join("\t"), v.join("\t"));
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(&a[2]);
    match a[1].as_str() {
        // prepare DIR SNAPSHOT.trsnp
        "prepare" => {
            std::fs::create_dir_all(&dir).unwrap();
            let src = dir.join("source.trsnp");
            std::fs::copy(&a[3], &src).unwrap();
            let plain = dir.join("plain.db");
            unpack(&src, None, &plain);
            let c = Connection::open_with_flags(&plain, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            // fixed pseudo random choice: folders with some content, and any entries as search hits
            let pick = |sql: &str| -> Vec<i64> { c.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().map(|x| x.unwrap()).collect() };
            let mut ids = pick("SELECT id FROM entries WHERE is_dir=1 AND files>100 AND id>0 ORDER BY (id*2654435761)%4294967296 LIMIT 200");
            let mut hits = pick("SELECT id FROM entries ORDER BY (id*2654435761)%4294967296 LIMIT 2000");
            hits.sort();
            ids.extend(hits);
            std::fs::write(dir.join("ids.txt"), ids.iter().map(|i| format!("{i}\n")).collect::<String>()).unwrap();
            let n: i64 = c.query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0)).unwrap();
            println!("{n} entries, {} bytes", std::fs::metadata(&plain).unwrap().len());
            let mut h = DefaultHasher::new();
            println!("folders read for the first view: {}", work::tiles(&c, 0, RECT, 0, &mut h));
        }
        // build DIR codec:kb,...
        "build" => {
            println!("\tcodec\tKB\tMB\tratio\tpack ms\t1T GB/s\tus/chunk\tall ms");
            for j in a[3].split(',') {
                let (c, kb) = j.split_once(':').unwrap();
                build(&dir, c, kb.parse().unwrap());
            }
        }
        "run" => run(&dir, &a[3], &a[4], a[5].parse().unwrap(), &a[6], a[7].parse().unwrap(), a[8] == "heavy"),
        // suite DIR LIST ssd|ram REPS heavy|light
        "suite" => {
            println!("from\thow\tcodec\tKB\tcap\topen\tfirst\tclick50\tclick95\thits\tnames\ttop\text scan\text idx\tMB view\tMB names\tfirst min-max");
            suite(&dir, &a[3], &a[4], a[5].parse().unwrap(), &a[6]);
        }
        // purgetest DIR: does a purge really force reads from the drive?
        "purgetest" => {
            let p = dir.join("plain.db");
            for label in ["purged", "warm", "purged", "warm"] {
                if label == "purged" {
                    purge(&p);
                }
                let f = Source::File(File::open(&p).unwrap());
                let len = std::fs::metadata(&p).unwrap().len();
                let t = Instant::now();
                (0..len / (1 << 20)).into_par_iter().for_each(|i| f.with(i << 20, 1 << 20, |b| assert!(b.len() == 1 << 20)));
                let par = ms(t);
                let t = Instant::now();
                for i in 0..500u64 {
                    // fixed pattern in the upper half; after a purge only the first loop is cold
                    f.with((i * 7919 % (len >> 14)) << 14, 16 << 10, |b| assert!(b.len() == 16 << 10));
                }
                println!("{label}: whole file {:.1} GB/s, then 16 KB random {:.1} us", len as f64 / par / 1e6, ms(t) * 2.0);
            }
        }
        x => panic!("unknown command {x}"),
    }
}
