// SPDX-License-Identifier: GPL-3.0-or-later
use crate::wave::{read_wave_image, Artwork};
use std::{ffi::c_void, io::{self, Read, Seek, SeekFrom}, panic::{catch_unwind, AssertUnwindSafe},
    ptr, sync::{atomic::{AtomicUsize, Ordering}, Mutex}};
use windows::Win32::{
    Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_INVALIDARG, E_POINTER, E_UNEXPECTED, S_FALSE, S_OK},
    Graphics::{Gdi::{CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP}, Imaging::*},
    System::Com::{CoCreateInstance, IClassFactory, IClassFactory_Impl, IStream, CLSCTX_INPROC_SERVER, STREAM_SEEK_SET, STREAM_SEEK_CUR, STREAM_SEEK_END},
    UI::Shell::{SHCreateMemStream, IThumbnailProvider, IThumbnailProvider_Impl, WTS_ALPHATYPE, WTSAT_ARGB, WTSAT_UNKNOWN,
        PropertiesSystem::{IInitializeWithStream, IInitializeWithStream_Impl}},
};
use windows_core::{implement, Error, Interface, IUnknown, Ref, Result, GUID, HRESULT, BOOL};

const CLSID_MIXTAPE_WAV: GUID = GUID::from_u128(0xc8b9a14f_e005_4c2b_b18e_157ac212136c);
const EXTRACTION_FAILED: HRESULT = HRESULT(0x8004b200u32 as i32);
static OBJECTS: AtomicUsize = AtomicUsize::new(0);
static LOCKS: AtomicUsize = AtomicUsize::new(0);

fn guarded(action: impl FnOnce() -> Result<()>) -> Result<()> {
    catch_unwind(AssertUnwindSafe(action)).unwrap_or_else(|_| Err(Error::from_hresult(E_UNEXPECTED)))
}

struct StreamReader<'a>(&'a IStream);
impl Read for StreamReader<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = bytes.len().min(u32::MAX as usize) as u32;
        let mut read = 0;
        unsafe { self.0.Read(bytes.as_mut_ptr().cast(), count, Some(&mut read)) }.ok()
            .map_err(|e| io::Error::other(e.to_string()))?;
        if read > count { return Err(io::Error::other("invalid stream read count")); }
        Ok(read as usize)
    }
}
impl Seek for StreamReader<'_> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let (offset, mode) = match from {
            SeekFrom::Start(n) => (i64::try_from(n).map_err(|_| io::Error::other("stream seek overflow"))?, STREAM_SEEK_SET),
            SeekFrom::Current(n) => (n, STREAM_SEEK_CUR), SeekFrom::End(n) => (n, STREAM_SEEK_END),
        };
        let mut result = 0;
        unsafe { self.0.Seek(offset, mode, Some(&mut result)) }.map_err(|e| io::Error::other(e.to_string()))?;
        Ok(result)
    }
}

#[derive(Default)]
struct State { initialized: bool, image: Option<Artwork> }

#[implement(IInitializeWithStream, IThumbnailProvider)]
struct Thumbnail { state: Mutex<State> }
impl Thumbnail {
    fn new() -> Self {
        OBJECTS.fetch_add(1, Ordering::SeqCst);
        Self { state: Mutex::new(State::default()) }
    }
}
impl Drop for Thumbnail {
    fn drop(&mut self) { OBJECTS.fetch_sub(1, Ordering::SeqCst); }
}
impl IInitializeWithStream_Impl for Thumbnail_Impl {
    fn Initialize(&self, stream: Ref<IStream>, mode: u32) -> Result<()> {
        guarded(|| {
            let stream = stream.ok()?;
            if mode & 3 != 0 { return Err(Error::from_hresult(E_INVALIDARG)); }
            let mut state = self.state.lock().map_err(|_| Error::from_hresult(E_UNEXPECTED))?;
            if state.initialized { return Err(Error::from_hresult(E_UNEXPECTED)); }
            state.initialized = true;
            let mut reader = StreamReader(stream);
            let previous = reader.stream_position().map_err(|_| Error::from_hresult(E_FAIL))?;
            let extracted = read_wave_image(&mut reader);
            // Restore the caller's read cursor, even when parsing fails; retain no IStream.
            reader.seek(SeekFrom::Start(previous)).map_err(|_| Error::from_hresult(E_FAIL))?;
            state.image = extracted.map_err(|_| Error::from_hresult(EXTRACTION_FAILED))?;
            Ok(())
        })
    }
}
impl IThumbnailProvider_Impl for Thumbnail_Impl {
    fn GetThumbnail(&self, size: u32, bitmap: *mut HBITMAP, alpha: *mut WTS_ALPHATYPE) -> Result<()> {
        guarded(|| {
            if bitmap.is_null() || alpha.is_null() { return Err(Error::from_hresult(E_POINTER)); }
            unsafe { *bitmap = HBITMAP::default(); *alpha = WTSAT_UNKNOWN; }
            if !(1..=1024).contains(&size) { return Err(Error::from_hresult(E_INVALIDARG)); }
            let state = self.state.lock().map_err(|_| Error::from_hresult(E_UNEXPECTED))?;
            let image = state.image.as_ref().ok_or_else(|| Error::from_hresult(EXTRACTION_FAILED))?;
            let result = unsafe { raster(image, size)? };
            unsafe { *bitmap = result; *alpha = WTSAT_ARGB; }
            Ok(())
        })
    }
}

struct OwnedBitmap(HBITMAP);
impl Drop for OwnedBitmap { fn drop(&mut self) { unsafe { let _ = DeleteObject(self.0.into()); } } }

unsafe fn raster(image: &Artwork, edge: u32) -> Result<HBITMAP> {
    let stream = SHCreateMemStream(Some(&image.bytes)).ok_or_else(|| Error::from_hresult(E_FAIL))?;
    let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let decoder = factory.CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnLoad)?;
    let frame = decoder.GetFrame(0)?;
    let (mut width, mut height) = (0, 0);
    frame.GetSize(&mut width, &mut height)?;
    if (width, height) != (image.width, image.height) { return Err(Error::from_hresult(EXTRACTION_FAILED)); }
    let max = width.max(height);
    let (w, h) = if max > edge { ((width as u64 * edge as u64 / max as u64).max(1) as u32,
        (height as u64 * edge as u64 / max as u64).max(1) as u32) } else { (width, height) };
    let scaler = factory.CreateBitmapScaler()?;
    scaler.Initialize(&frame, w, h, WICBitmapInterpolationModeFant)?;
    let converter = factory.CreateFormatConverter()?;
    converter.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32, biHeight: -(h as i32), biPlanes:1, biBitCount:32, biCompression:BI_RGB.0,
        ..Default::default() }, ..Default::default() };
    let mut pixels: *mut c_void = ptr::null_mut();
    let bitmap = OwnedBitmap(CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0)?);
    if pixels.is_null() { return Err(Error::from_hresult(E_FAIL)); }
    let data = std::slice::from_raw_parts_mut(pixels.cast::<u8>(), (w*h*4) as usize);
    converter.CopyPixels(ptr::null(), w*4, data)?;
    let output = bitmap.0;
    std::mem::forget(bitmap);
    Ok(output)
}

#[implement(IClassFactory)]
struct Factory;
impl Factory { fn new() -> Self { OBJECTS.fetch_add(1, Ordering::SeqCst); Self } }
impl Drop for Factory { fn drop(&mut self) { OBJECTS.fetch_sub(1, Ordering::SeqCst); } }
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, output: *mut *mut c_void) -> Result<()> {
        guarded(|| {
            if iid.is_null() || output.is_null() { return Err(Error::from_hresult(E_POINTER)); }
            unsafe { *output = ptr::null_mut(); }
            if outer.as_ref().is_some() { return Err(Error::from_hresult(CLASS_E_NOAGGREGATION)); }
            let object: IUnknown = Thumbnail::new().into();
            unsafe { object.query(iid, output).ok() }
        })
    }
    fn LockServer(&self, lock: BOOL) -> Result<()> {
        guarded(|| {
            if lock.as_bool() { LOCKS.fetch_add(1, Ordering::SeqCst); }
            else { LOCKS.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .map_err(|_| Error::from_hresult(E_UNEXPECTED))?; }
            Ok(())
        })
    }
}

/// Standard COM export. Registration is deliberately an external optional action.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(class: *const GUID, iid: *const GUID, output: *mut *mut c_void) -> HRESULT {
    guarded(|| {
        if class.is_null() || iid.is_null() || output.is_null() { return Err(Error::from_hresult(E_POINTER)); }
        *output = ptr::null_mut();
        if *class != CLSID_MIXTAPE_WAV { return Err(Error::from_hresult(CLASS_E_CLASSNOTAVAILABLE)); }
        let factory: IUnknown = Factory::new().into();
        factory.query(iid, output).ok()
    }).into()
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if OBJECTS.load(Ordering::SeqCst) == 0 && LOCKS.load(Ordering::SeqCst) == 0 { S_OK } else { S_FALSE }
}
