//! Explorer thumbnail handler for `.trsnp` files: shows the `thumbnail.png` stored in the archive.
//! Registered by the installer (packaging/windows/installer.nsi), which uses the same CLSID.
#![cfg(windows)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::io::{self, Read, Seek, SeekFrom};
use windows::Win32::Foundation::{BOOL, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, S_FALSE};
use windows::Win32::Graphics::Gdi::{CreateDIBSection, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl, IStream, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET};
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithStream, IInitializeWithStream_Impl};
use windows::Win32::UI::Shell::{IThumbnailProvider, IThumbnailProvider_Impl, WTSAT_RGB, WTS_ALPHATYPE};
use windows_core::{implement, IUnknown, Interface, Ref, GUID, HRESULT};

pub const CLSID: GUID = GUID::from_u128(0x7b1e4a52_9c3d_4f8e_a6b1_2d5c8e0f4a93);

/// upper limit for the image, so a crafted file cannot make Explorer allocate huge buffers
const MAX_EDGE: u32 = 2048;
const MAX_PNG: u64 = 8 << 20;

/// `IStream` as a Rust reader
struct Stream(IStream);

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = 0u32;
        let len = buf.len().min(u32::MAX as usize) as u32;
        unsafe { self.0.Read(buf.as_mut_ptr().cast(), len, Some(&mut n)) }.ok().map_err(io::Error::other)?;
        Ok(n as usize)
    }
}

impl Seek for Stream {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let (off, origin) = match pos {
            SeekFrom::Start(n) => (n as i64, STREAM_SEEK_SET),
            SeekFrom::Current(n) => (n, STREAM_SEEK_CUR),
            SeekFrom::End(n) => (n, STREAM_SEEK_END),
        };
        let mut new = 0u64;
        unsafe { self.0.Seek(off, origin, Some(&mut new)) }.map_err(io::Error::other)?;
        Ok(new)
    }
}

/// Pixels of the stored thumbnail as top-down BGRA, at most `max` pixels wide and high
fn load(stream: IStream, max: u32) -> Option<(u32, u32, Vec<u8>)> {
    let mut zip = zip::ZipArchive::new(Stream(stream)).ok()?;
    let mut png = Vec::new();
    zip.by_name("thumbnail.png").ok()?.take(MAX_PNG).read_to_end(&mut png).ok()?;
    let mut reader = png::Decoder::new(png.as_slice()).read_info().ok()?;
    let (w, h) = (reader.info().width, reader.info().height);
    if w == 0 || h == 0 || w > MAX_EDGE || h > MAX_EDGE {
        return None;
    }
    let mut rgb = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut rgb).ok()?;
    if frame.color_type != png::ColorType::Rgb || frame.bit_depth != png::BitDepth::Eight {
        return None;
    }
    Some(scale(&rgb, w, h, max.max(1)))
}

/// Box filter down to fit into `max` x `max`; converts RGB to BGRA
fn scale(rgb: &[u8], w: u32, h: u32, max: u32) -> (u32, u32, Vec<u8>) {
    let big = w.max(h);
    let (nw, nh) = if big <= max { (w, h) } else { ((w * max / big).max(1), (h * max / big).max(1)) };
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh {
        let (y0, y1) = (y * h / nh, ((y + 1) * h / nh).max(y * h / nh + 1));
        for x in 0..nw {
            let (x0, x1) = (x * w / nw, ((x + 1) * w / nw).max(x * w / nw + 1));
            let mut sum = [0u32; 3];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = ((sy * w + sx) * 3) as usize;
                    for i in 0..3 {
                        sum[i] += rgb[p + i] as u32;
                    }
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            out.extend_from_slice(&[(sum[2] / n) as u8, (sum[1] / n) as u8, (sum[0] / n) as u8, 255]);
        }
    }
    (nw, nh, out)
}

#[implement(IThumbnailProvider, IInitializeWithStream)]
struct Provider {
    stream: RefCell<Option<IStream>>,
}

impl IInitializeWithStream_Impl for Provider_Impl {
    fn Initialize(&self, stream: Ref<'_, IStream>, _mode: u32) -> windows_core::Result<()> {
        *self.stream.borrow_mut() = stream.clone();
        Ok(())
    }
}

impl IThumbnailProvider_Impl for Provider_Impl {
    fn GetThumbnail(&self, cx: u32, bitmap: *mut HBITMAP, alpha: *mut WTS_ALPHATYPE) -> windows_core::Result<()> {
        if bitmap.is_null() || alpha.is_null() {
            return Err(E_POINTER.into());
        }
        let stream = self.stream.borrow().clone().ok_or(E_FAIL)?;
        // a panic must not cross into Explorer
        let (w, h, bgra) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load(stream, cx)))
            .ok()
            .flatten()
            .ok_or(E_FAIL)?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        // the caller (Explorer) owns and frees the bitmap
        unsafe {
            let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len());
            *bitmap = bmp;
            *alpha = WTSAT_RGB;
        }
        Ok(())
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<'_, IUnknown>, iid: *const GUID, object: *mut *mut c_void) -> windows_core::Result<()> {
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let unknown: IUnknown = Provider { stream: RefCell::new(None) }.into();
        unsafe { unknown.query(iid, object).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> windows_core::Result<()> {
        Ok(())
    }
}

/// # Safety
/// Called by COM with valid pointers.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const GUID, iid: *const GUID, object: *mut *mut c_void) -> HRESULT {
    if clsid.is_null() || iid.is_null() || object.is_null() {
        return E_POINTER;
    }
    *object = std::ptr::null_mut();
    if *clsid != CLSID {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory: IClassFactory = Factory.into();
    factory.query(iid, object)
}

/// The DLL stays loaded until the host process ends.
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{DeleteObject, GetObjectW, BITMAP};
    use windows::Win32::UI::Shell::SHCreateMemStream;

    /// Goes through the same COM calls as Explorer. `TRSNP=<file>` checks a real snapshot
    /// instead of the generated archive.
    #[test]
    fn explorer_gets_the_thumbnail() {
        let data = match std::env::var("TRSNP") {
            Ok(p) => std::fs::read(p).unwrap(),
            Err(_) => sample(),
        };
        unsafe {
            let mut raw = std::ptr::null_mut();
            DllGetClassObject(&CLSID, &IClassFactory::IID, &mut raw).ok().unwrap();
            let factory = IClassFactory::from_raw(raw);
            let init: IInitializeWithStream = factory.CreateInstance(None).unwrap();
            init.Initialize(&SHCreateMemStream(Some(&data)).unwrap(), 0).unwrap();
            let provider: IThumbnailProvider = init.cast().unwrap();
            let (mut bmp, mut alpha) = (HBITMAP::default(), WTS_ALPHATYPE::default());
            provider.GetThumbnail(96, &mut bmp, &mut alpha).unwrap();
            let mut b = BITMAP::default();
            GetObjectW(bmp.into(), std::mem::size_of::<BITMAP>() as i32, Some((&mut b as *mut BITMAP).cast()));
            assert_eq!((b.bmWidth, b.bmHeight, b.bmBitsPixel), (96, 96, 32));
            let _ = DeleteObject(bmp.into());
        }
    }

    fn sample() -> Vec<u8> {
        let mut png = Vec::new();
        let mut enc = png::Encoder::new(&mut png, 256, 256);
        enc.set_color(png::ColorType::Rgb);
        enc.write_header().unwrap().write_image_data(&vec![128; 256 * 256 * 3]).unwrap();
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        zip.start_file("thumbnail.png", zip::write::SimpleFileOptions::default()).unwrap();
        io::Write::write_all(&mut zip, &png).unwrap();
        zip.finish().unwrap().into_inner()
    }
}
