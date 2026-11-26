//! Uses only the installed Windows system raster codec; input never touches disk.
//! Header dimensions are checked before GDI+ loads a raster, then LockBits forces
//! full bounded pixel decoding. Streams/images/locks are released on every path.
fn dimensions_ok(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && w <= 8192 && h <= 8192 && (w as u64) * (h as u64) <= 32_000_000
}
pub fn header(b: &[u8]) -> Option<(&'static str, u32, u32)> {
    let (w, h, mime) =
        if b.starts_with(b"\x89PNG\r\n\x1a\n") && b.len() >= 33 && &b[8..16] == b"\0\0\0\rIHDR" {
            (
                u32::from_be_bytes(b[16..20].try_into().ok()?),
                u32::from_be_bytes(b[20..24].try_into().ok()?),
                "image/png",
            )
        } else if b.starts_with(&[255, 216]) && b.ends_with(&[255, 217]) {
            let mut at = 2;
            let mut found = None;
            while at + 4 <= b.len() {
                if b[at] != 255 {
                    return None;
                }
                while at < b.len() && b[at] == 255 {
                    at += 1;
                }
                let marker = *b.get(at)?;
                at += 1;
                if marker == 0xda || marker == 0xd9 {
                    break;
                }
                if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
                    continue;
                }
                let n = u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize;
                if n < 2 || at + n > b.len() {
                    return None;
                }
                if matches!(marker, 0xc0..=0xc2) {
                    if n < 8 {
                        return None;
                    }
                    let h = u16::from_be_bytes(b[at + 3..at + 5].try_into().ok()?) as u32;
                    let w = u16::from_be_bytes(b[at + 5..at + 7].try_into().ok()?) as u32;
                    found = Some((w, h, "image/jpeg"));
                    break;
                }
                at += n;
            }
            found?
        } else {
            return None;
        };
    dimensions_ok(w, h).then_some((mime, w, h))
}
#[cfg(windows)]
mod windows {
    use std::{ffi::c_void, ptr, sync::OnceLock};
    #[repr(C)]
    struct StartupInput {
        version: u32,
        callback: *mut c_void,
        suppress_background: i32,
        suppress_external: i32,
    }
    #[repr(C)]
    struct Rect {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct BitmapData {
        width: u32,
        height: u32,
        stride: i32,
        format: i32,
        scan0: *mut c_void,
        reserved: usize,
    }
    #[link(name = "gdiplus")]
    extern "system" {
        fn GdiplusStartup(
            token: *mut usize,
            input: *const StartupInput,
            output: *mut c_void,
        ) -> i32;
        fn GdipLoadImageFromStream(stream: *mut c_void, image: *mut *mut c_void) -> i32;
        fn GdipDisposeImage(image: *mut c_void) -> i32;
        fn GdipGetImageWidth(image: *mut c_void, w: *mut u32) -> i32;
        fn GdipGetImageHeight(image: *mut c_void, h: *mut u32) -> i32;
        fn GdipBitmapLockBits(
            image: *mut c_void,
            rect: *const Rect,
            flags: u32,
            format: i32,
            data: *mut BitmapData,
        ) -> i32;
        fn GdipBitmapUnlockBits(image: *mut c_void, data: *mut BitmapData) -> i32;
    }
    #[link(name = "shlwapi")]
    extern "system" {
        fn SHCreateMemStream(data: *const u8, len: u32) -> *mut c_void;
    }
    struct Stream(*mut c_void);
    impl Drop for Stream {
        fn drop(&mut self) {
            unsafe {
                // IUnknown::Release is the third COM vtable entry; stream stays alive until
                // after its image is disposed, as required by GDI+ lazy stream access.
                let vtable = *(self.0 as *mut *mut usize);
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*vtable.add(2));
                release(self.0);
            }
        }
    }
    struct Image(*mut c_void);
    impl Drop for Image {
        fn drop(&mut self) {
            unsafe {
                GdipDisposeImage(self.0);
            }
        }
    }
    pub fn decode(b: &[u8], w: u32, h: u32) -> bool {
        static START: OnceLock<Option<usize>> = OnceLock::new();
        let token = START.get_or_init(|| {
            let mut t = 0;
            let input = StartupInput {
                version: 1,
                callback: ptr::null_mut(),
                suppress_background: 0,
                suppress_external: 1,
            };
            (unsafe { GdiplusStartup(&mut t, &input, ptr::null_mut()) } == 0).then_some(t)
        });
        if token.is_none() {
            return false;
        }
        unsafe {
            let raw = SHCreateMemStream(b.as_ptr(), b.len() as u32);
            if raw.is_null() {
                return false;
            }
            let stream = Stream(raw);
            let mut img = ptr::null_mut();
            let status = GdipLoadImageFromStream(stream.0, &mut img);
            if img.is_null() {
                return false;
            }
            let image = Image(img);
            if status != 0 {
                return false;
            }
            let (mut actual_w, mut actual_h) = (0, 0);
            if GdipGetImageWidth(image.0, &mut actual_w) != 0
                || GdipGetImageHeight(image.0, &mut actual_h) != 0
                || actual_w != w
                || actual_h != h
            {
                return false;
            }
            let rect = Rect {
                x: 0,
                y: 0,
                width: w as i32,
                height: h as i32,
            };
            let mut pixels = BitmapData::default();
            if GdipBitmapLockBits(image.0, &rect, 1, 0x26200a, &mut pixels) != 0 {
                return false;
            }
            let valid = !pixels.scan0.is_null()
                && pixels.width == w
                && pixels.height == h
                && pixels.stride.unsigned_abs() as u64 * h as u64 <= 128 * 1024 * 1024;
            let unlocked = GdipBitmapUnlockBits(image.0, &mut pixels) == 0;
            valid && unlocked
        }
    }
}
pub fn validate(b: &[u8]) -> Option<(String, u32, u32)> {
    let (mime, w, h) = header(b)?;
    #[cfg(windows)]
    {
        windows::decode(b, w, h).then_some((mime.into(), w, h))
    }
    #[cfg(not(windows))]
    {
        let _ = (mime, w, h);
        None
    }
}
