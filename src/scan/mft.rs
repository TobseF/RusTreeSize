//! Windows, NTFS only: reads the Master File Table (MFT) directly from the raw volume instead of
//! listing every folder. The MFT has one record per file with its sizes, dates and names (each
//! with a reference to the parent folder), so one sequential read replaces one open + list per folder.
//!
//! Needs administrator rights. NTFS writes changed records with a delay of a few seconds, so very
//! recent changes can be missing. Idea: https://github.com/joreeves/rust-dirstat

use super::{Logger, Rec, Stats, ATTR_DIR};
use crate::{tr, trf, util::*};
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::thread;
use std::time::Instant;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Ioctl::*;
use windows_sys::Win32::System::Threading::CreateEventW;
use windows_sys::Win32::System::IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED};

/// Bytes per read, a multiple of every valid cluster and record size
const CHUNK: usize = 4 << 20;
/// Sector alignment that raw volume reads need for their buffer
const ALIGN: usize = 4096;
/// More readers do not help: a single one already reads large sequential blocks
const MAX_THREADS: usize = 16;

/// Records below 16 are NTFS internals ($MFT, $LogFile, …) and the root folder. The internals are
/// not part of folder listings and are left out here as well.
const FIRST_USER: u32 = 16;
/// Lower 48 bits of a file reference: record number, above that the sequence number
const RECORD_MASK: u64 = 0xFFFF_FFFF_FFFF;

const ATTR_REPARSE: u32 = 0x400;
const TAG_NAME_SURROGATE: u32 = 0x2000_0000;
/// Internal NTFS bits that Windows does not report ("has extended attributes", "is a folder")
const ATTR_INTERNAL: u32 = 0x1004_0000;

// ---------- Volume access ----------

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    std::ffi::OsString::from_wide(&buf[..n]).to_string_lossy().into_owned()
}

/// The volume that contains a path
struct Volume {
    /// `\\?\Volume{…}` without trailing backslash
    device: String,
    ntfs: bool,
    /// the path is the root folder of the volume
    is_root: bool,
}

fn volume_of(canon: &Path) -> Option<Volume> {
    let path: Vec<u16> = canon.as_os_str().encode_wide().chain([0]).collect();
    let mut mount = vec![0u16; 1024];
    let mut name = [0u16; 64];
    let mut fs = [0u16; 32];
    unsafe {
        if GetVolumePathNameW(path.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) == 0 {
            return None;
        }
        let mount = from_wide(&mount);
        let mount = mount.strip_prefix(r"\\?\").unwrap_or(&mount);
        // fails for network drives
        if GetVolumeNameForVolumeMountPointW(wide(mount).as_ptr(), name.as_mut_ptr(), name.len() as u32) == 0 {
            return None;
        }
        let ok = GetVolumeInformationW(
            name.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs.as_mut_ptr(),
            fs.len() as u32,
        );
        let path = display_path(&path[..path.len() - 1]);
        Some(Volume {
            device: from_wide(&name).trim_end_matches('\\').to_string(),
            ntfs: ok != 0 && from_wide(&fs) == "NTFS",
            is_root: path.trim_end_matches('\\').eq_ignore_ascii_case(mount.trim_end_matches('\\')),
        })
    }
}

/// Is `root` a complete NTFS volume? Only then the MFT is worth it: it always has to be read
/// completely, even for a small folder.
pub fn is_ntfs_volume(root: &str) -> bool {
    std::fs::canonicalize(root).ok().and_then(|p| volume_of(&p)).is_some_and(|v| v.ntfs && v.is_root)
}

fn open(path: &str, access: u32, flags: u32) -> io::Result<File> {
    File::options()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | flags)
        .open(path)
}

/// Returns the number of bytes written to `out` and whether there is more data
fn ioctl<I, O>(f: &File, code: u32, input: &[I], out: &mut [O]) -> io::Result<(usize, bool)> {
    let mut got = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            f.as_raw_handle() as HANDLE,
            code,
            input.as_ptr() as *const c_void,
            size_of_val(input) as u32,
            out.as_mut_ptr() as *mut c_void,
            size_of_val(out) as u32,
            &mut got,
            std::ptr::null_mut(),
        )
    };
    if ok != 0 {
        return Ok((got as usize, false));
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(ERROR_MORE_DATA as i32) {
        return Ok((got as usize, true));
    }
    Err(e)
}

fn volume_data(volume: &File) -> io::Result<NTFS_VOLUME_DATA_BUFFER> {
    let mut d = [unsafe { std::mem::zeroed::<NTFS_VOLUME_DATA_BUFFER>() }];
    ioctl::<u8, _>(volume, FSCTL_GET_NTFS_VOLUME_DATA, &[], &mut d).map_err(|e| step("volume data", e))?;
    if d[0].BytesPerFileRecordSegment < 512 {
        return Err(invalid("record size"));
    }
    Ok(d[0])
}

/// Contiguous piece of the MFT
#[derive(Clone, Copy, Debug, PartialEq)]
struct Extent {
    /// byte offset in the MFT
    at: u64,
    /// byte offset on the volume
    disk: u64,
    len: u64,
}

/// Where the MFT is on the volume, for reading it in large blocks
struct Layout {
    extents: Vec<Extent>,
    cluster: u64,
}

/// Finds the MFT on the volume
fn layout(device: &str, d: &NTFS_VOLUME_DATA_BUFFER) -> io::Result<Layout> {
    let (cluster, record_size) = (u64::from(d.BytesPerCluster), d.BytesPerFileRecordSegment as usize);
    if cluster == 0 || CHUNK as u64 % cluster != 0 || CHUNK % record_size != 0 {
        return Err(invalid("cluster or record size"));
    }
    let mft = open(&format!(r"{device}\$MFT"), FILE_READ_ATTRIBUTES, 0).map_err(|e| step("$MFT", e))?;
    let mut extents: Vec<Extent> = Vec::new();
    let mut vcn = 0u64;
    loop {
        // u32 count, padding, u64 first VCN, then (next VCN, LCN) per extent
        let mut buf = vec![0u64; 8192];
        let (got, more) = ioctl(&mft, FSCTL_GET_RETRIEVAL_POINTERS, &[vcn], &mut buf).map_err(|e| step("$MFT", e))?;
        let count = (buf[0] as u32 as usize).min((got / 8).saturating_sub(2) / 2);
        for pair in buf[2..2 + 2 * count].chunks_exact(2) {
            let (next, lcn) = (pair[0], pair[1]);
            if next <= vcn || lcn as i64 <= 0 {
                return Err(invalid("extent"));
            }
            extents.push(Extent { at: vcn * cluster, disk: lcn * cluster, len: (next - vcn) * cluster });
            vcn = next;
        }
        if !more {
            break;
        }
        if count == 0 {
            return Err(invalid("extent list"));
        }
    }
    if vcn * cluster < d.MftValidDataLength.max(0) as u64 {
        return Err(invalid("$MFT is incomplete"));
    }
    Ok(Layout { extents, cluster })
}

/// Names the failed step, otherwise the message of Windows does not help much
fn step(what: &str, e: io::Error) -> io::Error {
    let kind = if e.raw_os_error() == Some(ERROR_NOT_SUPPORTED as i32) { io::ErrorKind::Unsupported } else { e.kind() };
    io::Error::new(kind, format!("{what}: {e}"))
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("unexpected NTFS structure: {what}"))
}

/// Splits the range `at..at+len` of the MFT into (offset on the volume, length)
fn map_range(extents: &[Extent], mut at: u64, mut len: u64) -> io::Result<Vec<(u64, usize)>> {
    let mut out = Vec::new();
    let mut i = extents.partition_point(|e| e.at + e.len <= at);
    while len > 0 {
        let e = extents.get(i).ok_or_else(|| invalid("read behind the end"))?;
        let n = len.min(e.at + e.len - at);
        out.push((e.disk + (at - e.at), n as usize));
        at += n;
        len -= n;
        i += 1;
    }
    Ok(out)
}

/// Reads from a volume that all threads share. The first read of every new volume handle can take
/// more than half a second (seen on a slow NVMe drive), one after the other. So there is only one handle,
/// and it is overlapped because reads on a normal one wait for each other.
struct Reader<'a> {
    volume: &'a File,
    event: OwnedHandle,
}

impl<'a> Reader<'a> {
    /// `volume` has to be opened with `FILE_FLAG_OVERLAPPED`
    fn new(volume: &'a File) -> io::Result<Self> {
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Reader { volume, event: unsafe { OwnedHandle::from_raw_handle(event as _) } })
    }

    fn read_exact_at(&self, mut buf: &mut [u8], mut at: u64) -> io::Result<()> {
        let file = self.volume.as_raw_handle() as HANDLE;
        while !buf.is_empty() {
            let mut o: OVERLAPPED = unsafe { std::mem::zeroed() };
            o.Anonymous.Anonymous.Offset = at as u32;
            o.Anonymous.Anonymous.OffsetHigh = (at >> 32) as u32;
            o.hEvent = self.event.as_raw_handle() as HANDLE;
            let mut n = 0u32;
            // `o` and `buf` stay valid: this only returns after the read has finished
            unsafe {
                if ReadFile(file, buf.as_mut_ptr(), buf.len() as u32, std::ptr::null_mut(), &mut o) == 0
                    && GetLastError() != ERROR_IO_PENDING
                {
                    return Err(io::Error::last_os_error());
                }
                if GetOverlappedResult(file, &o, &mut n, 1) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n as usize..];
            at += u64::from(n);
        }
        Ok(())
    }
}

/// Buffer for raw reads
struct Aligned {
    raw: Vec<u8>,
    skip: usize,
    len: usize,
}

impl Aligned {
    fn new(len: usize) -> Self {
        let raw = vec![0u8; len + ALIGN];
        let skip = raw.as_ptr().align_offset(ALIGN);
        Aligned { raw, skip, len }
    }

    fn get(&mut self) -> &mut [u8] {
        &mut self.raw[self.skip..self.skip + self.len]
    }
}

// ---------- Records ----------

/// One file or folder (base record)
struct Base {
    record: u32,
    seq: u16,
    is_dir: bool,
    attrs: u32,
    mtime: i64,
    more: Extra,
}

/// Facts that NTFS moves to an extension record if the base record is full
#[derive(Default, Clone, Copy)]
struct Extra {
    /// (logical size, size on disk)
    data: Option<(u64, u64)>,
    /// junction or symlink
    link: bool,
}

/// A name of a file (one per hardlink)
struct Name {
    record: u32,
    /// expected sequence number of `record` (names from extension records)
    seq: Option<u16>,
    parent: u64,
    name: Box<str>,
}

#[derive(Default)]
struct Parsed {
    bases: Vec<Base>,
    extras: Vec<(u64, Extra)>,
    names: Vec<Name>,
    /// damaged records, or caught in the middle of a write
    bad: Vec<u64>,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// NTFS replaces the last two bytes of each 512-byte block by a check number and keeps the
/// original in the header. Restores them; `None` if the record was not written completely.
fn restore_blocks(rec: &mut [u8]) -> Option<()> {
    let at = u16_at(rec, 4)? as usize;
    let blocks = (u16_at(rec, 6)? as usize).checked_sub(1).filter(|&n| n > 0)?;
    let block = rec.len() / blocks;
    if block < 512 || block * blocks != rec.len() {
        return None;
    }
    let check = u16_at(rec, at)?;
    // check everything first: a record that does not match stays unchanged
    if (1..=blocks).any(|i| u16_at(rec, i * block - 2) != Some(check)) || rec.len() < at + 2 + 2 * blocks {
        return None;
    }
    for i in 0..blocks {
        let end = (i + 1) * block - 2;
        let original = u16_at(rec, at + 2 + 2 * i)?;
        rec[end..end + 2].copy_from_slice(&original.to_le_bytes());
    }
    Some(())
}

/// Raw attribute of a record
struct Attribute<'a> {
    kind: u32,
    raw: &'a [u8],
}

impl<'a> Attribute<'a> {
    /// Is the value stored in the record itself?
    fn resident(&self) -> bool {
        self.raw[8] == 0
    }

    fn unnamed(&self) -> bool {
        self.raw[9] == 0
    }

    fn value(&self) -> Option<&'a [u8]> {
        let start = u16_at(self.raw, 0x14)? as usize;
        self.raw.get(start..start + u32_at(self.raw, 0x10)? as usize)
    }
}

/// Attribute at `at`, which then points to the next one; `Some(None)` = end, `None` = damaged
fn next_attribute<'a>(rec: &'a [u8], at: &mut usize) -> Option<Option<Attribute<'a>>> {
    let kind = u32_at(rec, *at)?;
    if kind == u32::MAX {
        return Some(None);
    }
    let len = u32_at(rec, *at + 4)? as usize;
    if len < 0x18 {
        return None;
    }
    let raw = rec.get(*at..*at + len)?;
    *at += len;
    Some(Some(Attribute { kind, raw }))
}

/// Adds the content of a record to `out`; `None` = damaged
fn parse_record(rec: &mut [u8], number: u32, out: &mut Parsed) -> Option<()> {
    match &rec[..4] {
        b"FILE" => {}
        b"BAAD" => return None,
        _ => return Some(()), // never used
    }
    restore_blocks(rec)?;
    let rec = &*rec;
    let flags = u16_at(rec, 0x16)?;
    if flags & 1 == 0 {
        return Some(()); // deleted
    }
    let seq = u16_at(rec, 0x10)?;
    let base = u64_at(rec, 0x20)?;
    let (owner, owner_seq) = if base == 0 { (number, None) } else { ((base & RECORD_MASK) as u32, Some((base >> 48) as u16)) };
    let (mut attrs, mut mtime, mut more) = (0u32, 0i64, Extra::default());

    let mut at = u16_at(rec, 0x14)? as usize;
    while let Some(a) = next_attribute(rec, &mut at)? {
        let (resident, unnamed) = (a.resident(), a.unnamed());
        let value = if resident { a.value()? } else { &[] };
        let raw = a.raw;
        match a.kind {
            // $STANDARD_INFORMATION
            0x10 => {
                mtime = u64_at(value, 0x08)? as i64;
                attrs = u32_at(value, 0x20)? & !ATTR_INTERNAL;
            }
            // $FILE_NAME
            0x30 => {
                if u32_at(value, 0x38)? & ATTR_REPARSE != 0 && u32_at(value, 0x3C)? & TAG_NAME_SURROGATE != 0 {
                    more.link = true;
                }
                // 2 = only the short 8.3 name of a file that also has a long one
                if *value.get(0x41)? != 2 {
                    let bytes = value.get(0x42..0x42 + 2 * value[0x40] as usize)?;
                    let units = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
                    let name: String = char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
                    out.names.push(Name { record: owner, seq: owner_seq, parent: u64_at(value, 0)?, name: name.into() });
                }
            }
            // $DATA: the unnamed stream is the file content. Small ones are stored in the record
            // itself; Windows reports their size on disk rounded up to 8 bytes.
            0x80 if unnamed && resident => {
                let n = value.len() as u64;
                more.data = Some((n, n.next_multiple_of(8)));
            }
            // only the first piece of a fragmented stream has the sizes
            0x80 if unnamed && u64_at(raw, 0x10)? == 0 => {
                // compressed or sparse: the space really used is in an additional field
                let sparse = u16_at(raw, 0x0C)? & 0x80FF != 0 && u16_at(raw, 0x20)? >= 0x48;
                more.data = Some((u64_at(raw, 0x30)?, u64_at(raw, if sparse { 0x40 } else { 0x28 })?));
            }
            // $REPARSE_POINT
            0xC0 if resident => more.link |= u32_at(value, 0)? & TAG_NAME_SURROGATE != 0,
            _ => {}
        }
    }
    if base == 0 {
        out.bases.push(Base { record: number, seq, is_dir: flags & 2 != 0, attrs, mtime, more });
    } else {
        out.extras.push((base, more));
    }
    Some(())
}

/// Parses consecutive records starting with number `first`
fn parse_records(buf: &mut [u8], record_size: usize, first: u64, out: &mut Parsed) {
    for (i, rec) in buf.chunks_exact_mut(record_size).enumerate() {
        let number = first + i as u64;
        let names = out.names.len();
        if parse_record(rec, number as u32, out).is_none() {
            out.names.truncate(names);
            out.bad.push(number);
        }
    }
}

// ---------- Tree ----------

#[derive(Default, Clone, Copy)]
struct Info {
    size: u64,
    alloc: u64,
    mtime: i64,
    attrs: u32,
    seq: u16,
    used: bool,
    is_dir: bool,
    link: bool,
}

struct Tree {
    recs: Vec<Rec>,
    /// names whose folder does not exist (any more)
    orphans: u64,
    /// folders that are junctions or symlinks and were not followed
    links: u64,
}

/// Connects names and folders. IDs are given level by level, so parents come before children.
fn build(parts: Vec<Parsed>, records: usize, root: u32, root_name: String) -> Tree {
    let mut info = vec![Info::default(); records];
    for b in parts.iter().flat_map(|p| &p.bases) {
        let (size, alloc) = b.more.data.unwrap_or((0, 0));
        info[b.record as usize] =
            Info { size, alloc, mtime: b.mtime, attrs: b.attrs, seq: b.seq, used: true, is_dir: b.is_dir, link: b.more.link };
    }
    for (base, more) in parts.iter().flat_map(|p| &p.extras) {
        let Some(i) = info.get_mut((base & RECORD_MASK) as usize) else { continue };
        if i.used && i.seq == (base >> 48) as u16 {
            if let Some((size, alloc)) = more.data {
                (i.size, i.alloc) = (size, alloc);
            }
            i.link |= more.link;
        }
    }

    // group names by folder: those of folder p are at start[p]..start[p+1]
    let mut orphans = 0;
    let mut names: Vec<Name> = Vec::with_capacity(parts.iter().map(|p| p.names.len()).sum());
    for n in parts.into_iter().flat_map(|p| p.names) {
        let valid = info.get(n.record as usize).is_some_and(|i| i.used && n.seq.is_none_or(|s| s == i.seq));
        if !valid || n.record < FIRST_USER {
            continue;
        }
        let parent = info.get((n.parent & RECORD_MASK) as usize);
        if parent.is_some_and(|p| p.used && p.is_dir && p.seq == (n.parent >> 48) as u16) {
            names.push(n);
        } else {
            orphans += 1;
        }
    }
    let folder = |n: &Name| (n.parent & RECORD_MASK) as usize;
    let mut start = vec![0u32; records + 1];
    for n in &names {
        start[folder(n) + 1] += 1;
    }
    for i in 0..records {
        start[i + 1] += start[i];
    }
    let mut next = start.clone();
    let mut order = vec![0u32; names.len()];
    for (i, n) in names.iter().enumerate() {
        let slot = &mut next[folder(n)];
        order[*slot as usize] = i as u32;
        *slot += 1;
    }
    drop(next);

    let top = info.get(root as usize).copied().unwrap_or_default();
    let mut recs = Vec::with_capacity(names.len() + 1);
    // record number per entry
    let mut numbers = Vec::with_capacity(names.len() + 1);
    recs.push(Rec {
        id: 0,
        parent: 0,
        name: root_name.into(),
        is_dir: true,
        size: 0,
        alloc: 0,
        mtime: filetime_to_unix(top.mtime),
        attrs: ATTR_DIR,
        fid: 0,
    });
    numbers.push(root);
    let mut links = 0;
    let mut i = 0;
    while i < recs.len() {
        let number = numbers[i] as usize;
        let parent = i as u32;
        i += 1;
        if !recs[parent as usize].is_dir || !info[number].used || (parent > 0 && info[number].link) {
            continue;
        }
        // visit every folder only once, even if a damaged file system has loops
        info[number].used = false;
        for &k in &order[start[number] as usize..start[number + 1] as usize] {
            let n = &mut names[k as usize];
            let f = &info[n.record as usize];
            let is_dir = f.is_dir;
            links += u64::from(is_dir && f.link);
            recs.push(Rec {
                id: recs.len() as u32,
                parent,
                name: std::mem::take(&mut n.name),
                is_dir,
                size: if is_dir { 0 } else { f.size },
                alloc: if is_dir { 0 } else { f.alloc },
                mtime: filetime_to_unix(f.mtime),
                attrs: match f.attrs {
                    a if is_dir => a | ATTR_DIR,
                    0 => FILE_ATTRIBUTE_NORMAL,
                    a => a,
                },
                fid: if is_dir { 0 } else { u128::from(n.record) | u128::from(f.seq) << 48 },
            });
            numbers.push(n.record);
        }
    }
    Tree { recs, orphans, links }
}

// ---------- Scan ----------

/// Reads the whole MFT of the volume and returns the entries below `root`
pub fn scan(root: &str, threads: usize, log: &Logger, st: &Stats) -> io::Result<Vec<Rec>> {
    let canon = std::fs::canonicalize(root)?;
    let (rootp, root_name) = super::sys::root_path(&canon);
    let vol = volume_of(&canon).filter(|v| v.ntfs).ok_or_else(|| {
        io::Error::new(io::ErrorKind::Unsupported, tr!("MFT-Scan geht nur auf lokalen NTFS-Laufwerken", "the MFT scan only works on local NTFS drives"))
    })?;
    if !super::is_admin() {
        let msg = tr!("MFT-Scan braucht Administratorrechte", "the MFT scan needs administrator rights");
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, msg));
    }
    let volume = open(&vol.device, FILE_GENERIC_READ, 0)?;
    // behind the valid length there is only stale data
    let data = volume_data(&volume)?;
    let record_size = data.BytesPerFileRecordSegment as usize;
    let records = (data.MftValidDataLength.max(0) as u64 / record_size as u64).min(u64::from(u32::MAX));
    // Error 50: happened on NVMe drives, but only in programs that a sandboxed app had started. The same
    // program started by Explorer could read them. Do not fetch the records with
    // FSCTL_GET_NTFS_FILE_RECORD instead: 17,000 files were missing in that result, cause unknown.
    let lay = layout(&vol.device, &data).map_err(|e| match e.kind() {
        io::ErrorKind::Unsupported => io::Error::new(
            e.kind(),
            tr!(
                "Windows erlaubt diesem Prozess kein direktes Lesen des Laufwerks. RusTreeSize aus dem Explorer oder Startmenü starten.",
                "Windows does not allow this process to read the drive directly. Start RusTreeSize from Explorer or the start menu."
            ),
        ),
        _ => e,
    })?;

    // record number of the start folder
    let start = open(&String::from_utf16_lossy(&rootp), FILE_READ_ATTRIBUTES, 0)?;
    let mut fi: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(start.as_raw_handle() as HANDLE, &mut fi) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let fid = u64::from(fi.nFileIndexHigh) << 32 | u64::from(fi.nFileIndexLow);
    let root_record = fid & RECORD_MASK;
    if root_record >= records {
        return Err(invalid("start folder is not in the MFT yet"));
    }
    drop(start);

    let next = AtomicU64::new(0);
    let threads = threads.clamp(1, MAX_THREADS);
    drop(volume);
    let volume = open(&vol.device, FILE_GENERIC_READ, FILE_FLAG_OVERLAPPED)?;
    let begin = Instant::now();
    let parts = thread::scope(|s| {
        let work = || -> io::Result<Parsed> {
            let volume = Reader::new(&volume)?;
            let mut out = Parsed::default();
            read_chunks(&volume, &lay, record_size, records, &next, st, &mut out)?;
            Ok(out)
        };
        let handles: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
        handles.into_iter().map(|h| h.join().expect("MFT thread panicked")).collect::<io::Result<Vec<_>>>()
    })?;

    log.line(&format!("# MFT: {records} records read in {:.1}s", begin.elapsed().as_secs_f64()));
    for n in parts.iter().flat_map(|p| &p.bad) {
        log.err(0, "damaged record", "mft", &format!("record {n}"));
        st.errors.fetch_add(1, Relaxed);
    }
    let known = parts.iter().flat_map(|p| &p.bases).any(|b| u64::from(b.record) == root_record && b.is_dir && u64::from(b.seq) == fid >> 48);
    if !known {
        return Err(invalid("start folder not found"));
    }
    let tree = build(parts, records as usize, root_record as u32, root_name);
    if tree.orphans > 0 {
        let n = tree.orphans;
        log.line(&trf!("# {n} Einträge ohne Ordner im MFT ausgelassen", "# {n} entries without a folder in the MFT left out"));
    }

    // exact numbers instead of the running count of records
    let (mut dirs, mut files, mut size, mut alloc) = (0, 0, 0, 0);
    for r in &tree.recs {
        if r.is_dir {
            dirs += 1;
        } else {
            files += 1;
            size += r.size;
            alloc += r.alloc;
        }
    }
    st.dirs.store(dirs, Relaxed);
    st.files.store(files, Relaxed);
    st.size.store(size, Relaxed);
    st.alloc.store(alloc, Relaxed);
    st.links_skipped.store(tree.links, Relaxed);
    Ok(tree.recs)
}

/// Reads and parses chunks until none is left; `next` is shared by all threads
fn read_chunks(volume: &Reader, lay: &Layout, record_size: usize, records: u64, next: &AtomicU64, st: &Stats, out: &mut Parsed) -> io::Result<()> {
    let mut buf = Aligned::new(CHUNK);
    let buf = buf.get();
    let total = records * record_size as u64;
    loop {
        let at = next.fetch_add(1, Relaxed) * CHUNK as u64;
        if at >= total {
            return Ok(());
        }
        let len = (total - at).min(CHUNK as u64);
        let mut pos = 0;
        for (disk, n) in map_range(&lay.extents, at, len.next_multiple_of(lay.cluster))? {
            volume.read_exact_at(&mut buf[pos..pos + n], disk)?;
            pos += n;
        }
        let before = out.bases.len();
        parse_records(&mut buf[..len as usize], record_size, at / record_size as u64, out);
        count(&out.bases[before..], st);
    }
}

/// Running count for the progress display
fn count(bases: &[Base], st: &Stats) {
    let (mut d, mut f, mut a) = (0, 0, 0);
    for b in bases {
        if b.is_dir {
            d += 1;
        } else {
            f += 1;
            a += b.more.data.map_or(0, |x| x.1);
        }
    }
    st.dirs.fetch_add(d, Relaxed);
    st.files.fetch_add(f, Relaxed);
    st.alloc.fetch_add(a, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: usize = 1024;
    /// The root folder always has this record number
    const ROOT: u32 = 5;

    fn frn(record: u32, seq: u16) -> u64 {
        u64::from(record) | u64::from(seq) << 48
    }

    fn resident(kind: u32, value: &[u8]) -> Vec<u8> {
        let len = (0x18 + value.len()).next_multiple_of(8);
        let mut a = vec![0u8; len];
        a[..4].copy_from_slice(&kind.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[0x10..0x14].copy_from_slice(&(value.len() as u32).to_le_bytes());
        a[0x14] = 0x18;
        a[0x18..0x18 + value.len()].copy_from_slice(value);
        a
    }

    fn standard(attrs: u32) -> Vec<u8> {
        let mut v = [0u8; 0x30];
        // 2020-01-01
        v[8..16].copy_from_slice(&((1_577_836_800i64 + 11_644_473_600) * 10_000_000).to_le_bytes());
        v[0x20..0x24].copy_from_slice(&attrs.to_le_bytes());
        resident(0x10, &v)
    }

    fn name(parent: u64, namespace: u8, name: &str) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let mut v = vec![0u8; 0x42];
        v[..8].copy_from_slice(&parent.to_le_bytes());
        v[0x40] = units.len() as u8;
        v[0x41] = namespace;
        v.extend(units.iter().flat_map(|u| u.to_le_bytes()));
        resident(0x30, &v)
    }

    /// $DATA outside the record; `used` = really allocated bytes of a sparse/compressed file
    fn data(first_vcn: u64, alloc: u64, size: u64, used: Option<u64>) -> Vec<u8> {
        let mut a = vec![0u8; 0x50];
        a[0] = 0x80;
        a[4] = 0x50;
        a[8] = 1;
        a[0x0D] = if used.is_some() { 0x80 } else { 0 };
        a[0x10..0x18].copy_from_slice(&first_vcn.to_le_bytes());
        a[0x20] = if used.is_some() { 0x48 } else { 0x40 };
        a[0x28..0x30].copy_from_slice(&alloc.to_le_bytes());
        a[0x30..0x38].copy_from_slice(&size.to_le_bytes());
        a[0x40..0x48].copy_from_slice(&used.unwrap_or(0).to_le_bytes());
        a
    }

    fn record(seq: u16, flags: u16, base: u64, attributes: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0u8; SIZE];
        r[..4].copy_from_slice(b"FILE");
        r[4] = 0x30;
        r[6] = 3;
        r[0x10..0x12].copy_from_slice(&seq.to_le_bytes());
        r[0x14] = 0x38;
        r[0x16..0x18].copy_from_slice(&flags.to_le_bytes());
        r[0x20..0x28].copy_from_slice(&base.to_le_bytes());
        let mut at = 0x38;
        for a in attributes {
            r[at..at + a.len()].copy_from_slice(a);
            at += a.len();
        }
        r[at..at + 4].copy_from_slice(&[0xFF; 4]);
        // protect the blocks with check number 7
        r[0x30] = 7;
        for i in 0..2 {
            let end = (i + 1) * 512 - 2;
            let original = [r[end], r[end + 1]];
            r[0x32 + 2 * i..0x34 + 2 * i].copy_from_slice(&original);
            r[end..end + 2].copy_from_slice(&[7, 0]);
        }
        r
    }

    fn tree(records: &[(u32, Vec<u8>)]) -> (Tree, Vec<u64>) {
        let count = records.iter().map(|r| r.0).max().unwrap() as usize + 1;
        let mut buf = vec![0u8; count * SIZE];
        for (n, r) in records {
            buf[*n as usize * SIZE..][..SIZE].copy_from_slice(r);
        }
        let mut out = Parsed::default();
        parse_records(&mut buf, SIZE, 0, &mut out);
        let bad = std::mem::take(&mut out.bad);
        (build(vec![out], count, ROOT, "T:\\".into()), bad)
    }

    const FILE: u16 = 1;
    const DIR: u16 = 3;

    fn root() -> (u32, Vec<u8>) {
        (ROOT, record(5, DIR, 0, &[standard(0x16), name(frn(ROOT, 5), 3, ".")]))
    }

    fn find<'a>(t: &'a Tree, name: &str) -> &'a Rec {
        t.recs.iter().find(|r| &*r.name == name).unwrap_or_else(|| panic!("{name} is missing"))
    }

    #[test]
    fn sizes_folders_and_short_names() {
        let top = frn(ROOT, 5);
        let (t, bad) = tree(&[
            root(),
            (0, record(1, FILE, 0, &[standard(6), name(top, 3, "$MFT"), data(0, 4096, 4096, None)])),
            (20, record(2, DIR, 0, &[standard(0x2), name(top, 1, "Folder ä")])),
            (21, record(1, FILE, 0, &[standard(0x20), name(frn(20, 2), 2, "LONGNA~1.TXT"), name(frn(20, 2), 1, "long name.txt"), resident(0x80, &[1; 100])])),
            (22, record(1, FILE, 0, &[standard(0x20), name(top, 1, "big.iso"), data(0, 1 << 20, 1_000_000, None)])),
            (23, record(1, FILE, 0, &[standard(0x220), name(top, 1, "sparse"), data(0, 1 << 30, 1 << 30, Some(65536))])),
            (24, record(1, 0, 0, &[standard(0x20), name(top, 1, "deleted")])),
        ]);
        assert!(bad.is_empty());
        assert_eq!(t.recs.len(), 5, "root, folder and three files");
        for (i, r) in t.recs.iter().enumerate() {
            assert_eq!(r.id as usize, i);
            assert!(i == 0 || r.parent < r.id);
        }
        let dir = find(&t, "Folder ä");
        assert!(dir.is_dir && dir.attrs == 0x12);
        let small = find(&t, "long name.txt");
        assert_eq!((small.parent, small.size, small.alloc, small.mtime), (dir.id, 100, 104, 1_577_836_800));
        assert_eq!((find(&t, "big.iso").size, find(&t, "big.iso").alloc), (1_000_000, 1 << 20));
        assert_eq!((find(&t, "sparse").size, find(&t, "sparse").alloc), (1 << 30, 65536));
    }

    #[test]
    fn hardlinks_and_extension_records() {
        let top = frn(ROOT, 5);
        let (t, _) = tree(&[
            root(),
            (20, record(3, FILE, 0, &[standard(0x20), name(top, 1, "one")])),
            // further name and the sizes in an extension record, then a later piece without sizes
            (21, record(1, FILE, frn(20, 3), &[name(top, 1, "two"), data(0, 8192, 5000, None)])),
            (22, record(1, FILE, frn(20, 3), &[data(2, 0, 0, None)])),
            // belongs to a file that no longer exists
            (23, record(1, FILE, frn(20, 2), &[name(top, 1, "stale"), data(0, 1, 1, None)])),
        ]);
        let (one, two) = (find(&t, "one"), find(&t, "two"));
        assert_eq!((one.size, one.alloc), (5000, 8192));
        assert_eq!((two.size, two.alloc), (5000, 8192));
        assert_eq!(one.fid, u128::from(frn(20, 3)));
        assert_eq!(one.fid, two.fid);
        assert_eq!(t.recs.len(), 3);
    }

    #[test]
    fn junctions_orphans_and_damaged_records() {
        let top = frn(ROOT, 5);
        let mut torn = record(1, FILE, 0, &[standard(0x20), name(top, 1, "torn")]);
        torn[1022] = 8;
        let (t, bad) = tree(&[
            root(),
            (20, record(1, DIR, 0, &[standard(0x400), name(top, 1, "junction"), resident(0xC0, &0xA000_0003u32.to_le_bytes())])),
            (21, record(1, FILE, 0, &[standard(0x20), name(frn(20, 1), 1, "behind the junction")])),
            // cloud folder: reparse point, but no link
            (22, record(1, DIR, 0, &[standard(0x400), name(top, 1, "cloud"), resident(0xC0, &0x9000_001Au32.to_le_bytes())])),
            (23, record(1, FILE, 0, &[standard(0x20), name(frn(22, 1), 1, "in the cloud")])),
            (24, record(1, FILE, 0, &[standard(0x20), name(frn(22, 9), 1, "orphan")])),
            (25, torn),
        ]);
        let names: Vec<&str> = t.recs.iter().map(|r| &*r.name).collect();
        assert_eq!(names, ["T:\\", "junction", "cloud", "in the cloud"]);
        assert_eq!((t.orphans, t.links), (1, 1));
        assert_eq!(bad, [25]);
    }

    #[test]
    fn folder_loop_ends() {
        let (t, _) = tree(&[
            root(),
            (20, record(1, DIR, 0, &[standard(0), name(frn(ROOT, 5), 1, "a"), name(frn(21, 1), 1, "loop")])),
            (21, record(1, DIR, 0, &[standard(0), name(frn(20, 1), 1, "b")])),
        ]);
        assert_eq!(t.recs.len(), 4);
    }

    #[test]
    fn garbage_does_not_panic() {
        let good = record(1, FILE, 0, &[standard(0x20), name(frn(ROOT, 5), 1, "x"), data(0, 1, 1, Some(1))]);
        for i in 0..SIZE {
            for v in [0, 1, 0x7F, 0xFF] {
                let mut r = good.clone();
                r[i] = v;
                parse_records(&mut r, SIZE, 0, &mut Parsed::default());
            }
        }
    }

    #[test]
    fn threads_share_one_handle() {
        let path = std::env::temp_dir().join(format!("rustreesize-reader-{}", std::process::id()));
        let content: Vec<u8> = (0..1_000_000u32).map(|i| (i / 1000) as u8).collect();
        std::fs::write(&path, &content).unwrap();
        let file = open(path.to_str().unwrap(), FILE_GENERIC_READ, FILE_FLAG_OVERLAPPED).unwrap();
        thread::scope(|s| {
            for t in 0..8 {
                let (file, content) = (&file, &content);
                s.spawn(move || {
                    let reader = Reader::new(file).unwrap();
                    for i in 0..100 {
                        let at = (t * 100 + i) * 1200;
                        let mut buf = [0u8; 5000];
                        reader.read_exact_at(&mut buf, at as u64).unwrap();
                        assert_eq!(buf[..], content[at..at + 5000]);
                    }
                    assert!(reader.read_exact_at(&mut [0; 10], 999_995).is_err(), "behind the end");
                });
            }
        });
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn ranges_follow_the_extents() {
        let e = [Extent { at: 0, disk: 1000, len: 100 }, Extent { at: 100, disk: 5000, len: 50 }];
        assert_eq!(map_range(&e, 10, 20).unwrap(), [(1010, 20)]);
        assert_eq!(map_range(&e, 90, 40).unwrap(), [(1090, 10), (5000, 30)]);
        assert_eq!(map_range(&e, 100, 50).unwrap(), [(5000, 50)]);
        assert!(map_range(&e, 140, 20).is_err());
    }
}
