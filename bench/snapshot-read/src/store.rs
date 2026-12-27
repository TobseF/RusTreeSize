//! Block-compressed file: independently compressed chunks followed by a seek table.
//! The layout is the official "zstd seekable format": with zstd (without dictionary) the file
//! is a valid .zst that every zstd program can unpack.

use rayon::prelude::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Write};
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Codec {
    Lz4,
    Lz4Hc,
    Deflate(i32),
    Zstd(i32),
    /// zstd with a dictionary trained on the file, stored next to it
    ZstdDict(i32),
}

impl Codec {
    pub fn parse(s: &str) -> Self {
        let num = |p: &str| s[p.len()..].parse().unwrap();
        match s {
            "lz4" => Codec::Lz4,
            "lz4hc" => Codec::Lz4Hc,
            _ if s.starts_with("deflate") => Codec::Deflate(num("deflate")),
            _ if s.starts_with("zstdd") => Codec::ZstdDict(num("zstdd")),
            _ => Codec::Zstd(num("zstd")),
        }
    }
}

/// Reused for many chunks: creating a compressor costs more than compressing a small chunk
enum Encoder {
    Lz4(Option<lz4::block::CompressionMode>),
    Deflate(libdeflater::Compressor),
    Zstd(zstd::bulk::Compressor<'static>),
}

impl Encoder {
    fn new(c: Codec, dict: &[u8]) -> Self {
        match c {
            Codec::Lz4 => Encoder::Lz4(None),
            Codec::Lz4Hc => Encoder::Lz4(Some(lz4::block::CompressionMode::HIGHCOMPRESSION(9))),
            Codec::Deflate(l) => Encoder::Deflate(libdeflater::Compressor::new(libdeflater::CompressionLvl::new(l).unwrap())),
            Codec::Zstd(l) | Codec::ZstdDict(l) => Encoder::Zstd(zstd::bulk::Compressor::with_dictionary(l, dict).unwrap()),
        }
    }

    fn encode(&mut self, src: &[u8], dst: &mut [u8]) -> usize {
        match self {
            Encoder::Lz4(mode) => lz4::block::compress_to_buffer(src, *mode, false, dst).unwrap(),
            Encoder::Deflate(e) => e.deflate_compress(src, dst).unwrap(),
            Encoder::Zstd(e) => e.compress_to_buffer(src, dst).unwrap(),
        }
    }
}

thread_local! {
    static ZSTD: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
    static DEFLATE: RefCell<libdeflater::Decompressor> = RefCell::new(libdeflater::Decompressor::new());
}

pub fn decode(c: Codec, dict: &[u8], src: &[u8], dst: &mut [u8]) {
    let n = match c {
        Codec::Lz4 | Codec::Lz4Hc => lz4::block::decompress_to_buffer(src, Some(dst.len() as i32), dst).unwrap(),
        Codec::Deflate(_) => DEFLATE.with_borrow_mut(|d| d.deflate_decompress(src, dst).unwrap()),
        Codec::Zstd(_) | Codec::ZstdDict(_) => ZSTD.with_borrow_mut(|d| {
            d.get_or_insert_with(|| zstd::bulk::Decompressor::with_dictionary(dict).unwrap()).decompress_to_buffer(src, dst).unwrap()
        }),
    };
    assert_eq!(n, dst.len());
}

pub enum Source {
    File(File),
    Ram(Vec<u8>),
}

impl Source {
    pub fn with<T>(&self, at: u64, len: usize, f: impl FnOnce(&[u8]) -> T) -> T {
        match self {
            Source::Ram(v) => f(&v[at as usize..at as usize + len]),
            Source::File(file) => {
                let mut b = vec![0; len];
                let mut done = 0;
                while done < len {
                    let n = file.seek_read(&mut b[done..], at + done as u64).unwrap();
                    assert!(n > 0, "unexpected end of file");
                    done += n;
                }
                f(&b)
            }
        }
    }
}

pub fn write(db: &[u8], codec: Codec, chunk: usize, out: &Path) -> io::Result<u64> {
    let dict = match codec {
        Codec::ZstdDict(_) => {
            // about 100 MB of samples, spread over the whole file
            let step = (db.len() / chunk / (100 << 20) * chunk).max(db.len() / (100 << 20)).max(1);
            let samples: Vec<&[u8]> = db.chunks(chunk).step_by(step).collect();
            zstd::dict::from_samples(&samples, 112 << 10)?
        }
        _ => Vec::new(),
    };
    // 4 MB per task: (compressed bytes, compressed and original length of every chunk)
    let parts: Vec<(Vec<u8>, Vec<(u32, u32)>)> = db
        .par_chunks(((4 << 20) / chunk).max(1) * chunk)
        .map(|group| {
            let mut e = Encoder::new(codec, &dict);
            let mut buf = vec![0; chunk + chunk / 8 + 1024];
            let (mut data, mut lens) = (Vec::with_capacity(group.len() / 2), Vec::new());
            for c in group.chunks(chunk) {
                let n = e.encode(c, &mut buf);
                data.extend_from_slice(&buf[..n]);
                lens.push((n as u32, c.len() as u32));
            }
            (data, lens)
        })
        .collect();
    let mut f = io::BufWriter::with_capacity(4 << 20, File::create(out)?);
    let mut table = Vec::new();
    for (data, lens) in &parts {
        f.write_all(data)?;
        for (packed, len) in lens {
            table.extend(packed.to_le_bytes());
            table.extend(len.to_le_bytes());
        }
    }
    f.write_all(&0x184D_2A5Eu32.to_le_bytes())?;
    f.write_all(&(table.len() as u32 + 9).to_le_bytes())?;
    f.write_all(&table)?;
    f.write_all(&(table.len() as u32 / 8).to_le_bytes())?;
    f.write_all(&[0])?;
    f.write_all(&0x8F92_EAB1u32.to_le_bytes())?;
    f.flush()?;
    if !dict.is_empty() {
        std::fs::write(out.with_extension("dict"), &dict)?;
    }
    Ok(std::fs::metadata(out)?.len() + dict.len() as u64)
}

/// Decompressed chunks, replaced by the CLOCK algorithm (approximately least recently used)
struct Cache {
    slots: Vec<Option<Arc<Vec<u8>>>>,
    used: Vec<bool>,
    ring: VecDeque<u32>,
    bytes: usize,
}

pub struct Store {
    src: Source,
    codec: Codec,
    dict: Vec<u8>,
    pub chunk: usize,
    pub size: u64,
    /// start of every chunk in the file, plus the end of the last one
    pos: Vec<u64>,
    cap: usize,
    cache: Mutex<Cache>,
    pub decoded: AtomicU64,
}

impl Store {
    /// `cap`: maximum size of the cache for decompressed chunks
    pub fn open(path: &Path, src: Source, codec: Codec, cap: usize) -> Self {
        let len = match &src {
            Source::File(f) => f.metadata().unwrap().len(),
            Source::Ram(v) => v.len() as u64,
        };
        let u32at = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let n = src.with(len - 9, 9, |b| {
            assert_eq!(u32at(b, 5), 0x8F92_EAB1);
            u32at(b, 0) as usize
        });
        let (mut pos, mut at, mut size, mut chunk) = (vec![0], 0u64, 0u64, 0);
        src.with(len - 9 - 8 * n as u64, 8 * n, |t| {
            for i in 0..n {
                at += u32at(t, 8 * i) as u64;
                pos.push(at);
                size += u32at(t, 8 * i + 4) as u64;
                chunk = chunk.max(u32at(t, 8 * i + 4) as usize);
            }
        });
        let dict = std::fs::read(path.with_extension("dict")).unwrap_or_default();
        let cache = Cache { slots: vec![None; n], used: vec![false; n], ring: VecDeque::new(), bytes: 0 };
        Store { src, codec, dict, chunk, size, pos, cap, cache: Mutex::new(cache), decoded: AtomicU64::new(0) }
    }

    pub fn chunks(&self) -> usize {
        self.pos.len() - 1
    }

    fn len_of(&self, i: usize) -> usize {
        (self.size - (i * self.chunk) as u64).min(self.chunk as u64) as usize
    }

    /// Decompresses the chunk range into `dst`, with one read for all of them
    pub fn decode_range(&self, from: usize, to: usize, dst: &mut [u8], parallel: bool) {
        let base = self.pos[from];
        self.src.with(base, (self.pos[to] - base) as usize, |b| {
            let one = |(k, d): (usize, &mut [u8])| {
                let i = from + k;
                decode(self.codec, &self.dict, &b[(self.pos[i] - base) as usize..(self.pos[i + 1] - base) as usize], d)
            };
            if parallel {
                dst.par_chunks_mut(self.chunk).enumerate().for_each(one);
            } else {
                dst.chunks_mut(self.chunk).enumerate().for_each(one);
            }
        });
        self.decoded.fetch_add(dst.len() as u64, Relaxed);
    }

    /// Everything into RAM, on all cores
    pub fn decode_all(&self) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::with_capacity(self.size as usize);
        // SAFETY: every byte is written by decode_range below (it checks the length of each chunk).
        // Skipping the zeroing lets the pages be touched first by the worker threads.
        #[allow(clippy::uninit_vec)]
        unsafe {
            out.set_len(self.size as usize)
        };
        let group = ((4 << 20) / self.chunk).max(1);
        out.par_chunks_mut(group * self.chunk).enumerate().for_each(|(g, d)| {
            let from = g * group;
            self.decode_range(from, (from + group).min(self.chunks()), d, false);
        });
        out
    }

    /// `ahead`: number of chunks to load at once if this one is missing
    fn get(&self, i: usize, ahead: usize) -> Arc<Vec<u8>> {
        {
            let mut c = self.cache.lock().unwrap();
            if let Some(d) = c.slots[i].clone() {
                c.used[i] = true;
                return d;
            }
        }
        let to = (i + ahead).min(self.chunks());
        let base = self.pos[i];
        let new: Vec<Arc<Vec<u8>>> = self.src.with(base, (self.pos[to] - base) as usize, |b| {
            let one = |k: usize| {
                let mut d = vec![0; self.len_of(k)];
                decode(self.codec, &self.dict, &b[(self.pos[k] - base) as usize..(self.pos[k + 1] - base) as usize], &mut d);
                Arc::new(d)
            };
            if to - i > 1 {
                (i..to).into_par_iter().map(one).collect()
            } else {
                vec![one(i)]
            }
        });
        self.decoded.fetch_add(new.iter().map(|d| d.len() as u64).sum(), Relaxed);
        let mut c = self.cache.lock().unwrap();
        for (k, d) in new.iter().enumerate() {
            let k = i + k;
            if c.slots[k].is_none() {
                c.bytes += d.len();
                c.slots[k] = Some(d.clone());
                c.used[k] = false;
                c.ring.push_back(k as u32);
            }
        }
        while c.bytes > self.cap {
            let Some(k) = c.ring.pop_front() else { break };
            if std::mem::take(&mut c.used[k as usize]) {
                c.ring.push_back(k);
            } else if let Some(d) = c.slots[k as usize].take() {
                c.bytes -= d.len();
            }
        }
        new[0].clone()
    }

    /// `seq` belongs to one connection: (last chunk, length of the current sequential run)
    pub fn read(&self, mut at: u64, mut dst: &mut [u8], seq: &mut (usize, usize)) {
        while !dst.is_empty() {
            let i = (at / self.chunk as u64) as usize;
            if i != seq.0 {
                seq.1 = if i == seq.0 + 1 { seq.1 + 1 } else { 0 };
                seq.0 = i;
            }
            // two chunks in a row look like a scan: read 4 MB ahead
            let ahead = if seq.1 >= 2 { ((4 << 20) / self.chunk).max(1) } else { 1 };
            let d = self.get(i, ahead);
            let off = (at % self.chunk as u64) as usize;
            let n = dst.len().min(d.len() - off);
            dst[..n].copy_from_slice(&d[off..off + n]);
            dst = &mut dst[n..];
            at += n as u64;
        }
    }
}
