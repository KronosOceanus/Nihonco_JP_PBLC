use std::ffi::c_void;
use std::ptr::{null, null_mut};

use nihonco_core::{CoreError, CoreResult};

use super::Frame;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const JPEG_ENCODER: Guid = Guid(
    0x557c_f401,
    0x1a04,
    0x11d3,
    [0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e],
);
const ENCODER_QUALITY: Guid = Guid(
    0x1d5b_e4b5,
    0xfa4a,
    0x452d,
    [0x9c, 0xdd, 0x5d, 0xb3, 0x51, 0x05, 0xe7, 0xeb],
);
const PIXEL_FORMAT_32BPP_RGB: i32 = 0x0002_2009;

#[repr(C)]
struct StartupInput {
    version: u32,
    debug_callback: *const c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[repr(C)]
struct EncoderParameter {
    guid: Guid,
    value_count: u32,
    value_type: u32,
    value: *const u32,
}

#[repr(C)]
struct EncoderParameters {
    count: u32,
    parameter: EncoderParameter,
}

#[repr(C)]
struct Stream {
    vtable: *const StreamVTable,
}

// IUnknown and ISequentialStream precede Seek in the IStream vtable.
#[repr(C)]
struct StreamVTable {
    query_interface: unsafe extern "system" fn(*mut Stream, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut Stream) -> u32,
    release: unsafe extern "system" fn(*mut Stream) -> u32,
    read: unsafe extern "system" fn(*mut Stream, *mut c_void, u32, *mut u32) -> i32,
    write: unsafe extern "system" fn(*mut Stream, *const c_void, u32, *mut u32) -> i32,
    seek: unsafe extern "system" fn(*mut Stream, i64, u32, *mut u64) -> i32,
}

#[link(name = "gdiplus")]
unsafe extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const StartupInput, output: *mut c_void) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateBitmapFromScan0(
        width: i32,
        height: i32,
        stride: i32,
        format: i32,
        pixels: *mut u8,
        image: *mut *mut c_void,
    ) -> i32;
    fn GdipSaveImageToStream(
        image: *mut c_void,
        stream: *mut Stream,
        encoder: *const Guid,
        parameters: *const EncoderParameters,
    ) -> i32;
    fn GdipDisposeImage(image: *mut c_void) -> i32;
}

#[link(name = "shlwapi")]
unsafe extern "system" {
    fn SHCreateMemStream(data: *const u8, size: u32) -> *mut Stream;
}

struct GdiPlus(usize);
struct Bitmap(*mut c_void);
struct MemoryStream(*mut Stream);

impl Drop for GdiPlus {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.0) };
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe { GdipDisposeImage(self.0) };
    }
}

impl Drop for MemoryStream {
    fn drop(&mut self) {
        unsafe { ((*(*self.0).vtable).release)(self.0) };
    }
}

pub(super) fn encode(frame: &mut Frame) -> CoreResult<Vec<u8>> {
    let error = || CoreError::InvalidInput("Windows 无法在内存中编码屏幕 JPEG".into());
    let mut token = 0;
    let input = StartupInput {
        version: 1,
        debug_callback: null(),
        suppress_background_thread: 0,
        suppress_external_codecs: 1,
    };
    // The bitmap borrows the BGRA buffer until it is disposed. The IStream owns its
    // byte buffer. Both handles are dropped before GDI+ shuts down.
    unsafe {
        if GdiplusStartup(&mut token, &input, null_mut()) != 0 {
            return Err(error());
        }
        let _gdiplus = GdiPlus(token);
        let mut bitmap = null_mut();
        if GdipCreateBitmapFromScan0(
            frame.width as i32,
            frame.height as i32,
            (frame.width * 4) as i32,
            PIXEL_FORMAT_32BPP_RGB,
            frame.bgra.as_mut_ptr(),
            &mut bitmap,
        ) != 0
        {
            return Err(error());
        }
        let bitmap = Bitmap(bitmap);
        let stream = SHCreateMemStream(null(), 0);
        if stream.is_null() {
            return Err(error());
        }
        let stream = MemoryStream(stream);
        let quality = 75u32;
        let parameters = EncoderParameters {
            count: 1,
            parameter: EncoderParameter {
                guid: ENCODER_QUALITY,
                value_count: 1,
                value_type: 4,
                value: &quality,
            },
        };
        if GdipSaveImageToStream(bitmap.0, stream.0, &JPEG_ENCODER, &parameters) != 0 {
            return Err(error());
        }
        let vtable = &*(*stream.0).vtable;
        let mut length = 0u64;
        if (vtable.seek)(stream.0, 0, 2, &mut length) < 0
            || length == 0
            || length > u32::MAX as u64
            || (vtable.seek)(stream.0, 0, 0, null_mut()) < 0
        {
            return Err(error());
        }
        let mut bytes = vec![0u8; length as usize];
        let mut read = 0u32;
        if (vtable.read)(
            stream.0,
            bytes.as_mut_ptr().cast(),
            length as u32,
            &mut read,
        ) < 0
            || u64::from(read) != length
        {
            return Err(error());
        }
        Ok(bytes)
    }
}
