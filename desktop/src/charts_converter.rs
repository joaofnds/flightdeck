//! Hands a picture drawn for the layers to the window's own drawing. The two take other pixels: a
//! layer's are in the screen's own colors, multiplied by their opacity, and the window's are sRGB
//! and are not. Drawing a stack of 64 Apps takes 7 ms and more and converting it a quarter of one,
//! so a page that drew its charts again for the window stopped as each scroll began.
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::NonNull;

use objc2_core_foundation::{CFRetained, CFType, CGFloat};
use objc2_core_graphics::{CGColorSpace, CGImageAlphaInfo, CGImageByteOrderInfo};

/// `vImage_Error`, whose only good value is `kvImageNoError`.
type VImageError = isize;
const VIMAGE_NO_ERROR: VImageError = 0;
/// `kvImageNoFlags`, which lets the library share a large picture between the cores.
const VIMAGE_NO_FLAGS: u32 = 0;

/// `vImage_Buffer`.
#[repr(C)]
struct VImageBuffer {
    data: *mut c_void,
    height: usize,
    width: usize,
    row_bytes: usize,
}
const _: () = assert!(size_of::<VImageBuffer>() == 32);

/// `vImage_CGImageFormat`.
#[repr(C)]
struct VImageCGImageFormat {
    bits_per_component: u32,
    bits_per_pixel: u32,
    color_space: *const CGColorSpace,
    bitmap_info: u32,
    version: u32,
    decode: *const CGFloat,
    rendering_intent: i32,
}
const _: () = assert!(size_of::<VImageCGImageFormat>() == 40);

#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn vImageConverter_CreateWithCGImageFormat(
        source_format: *const VImageCGImageFormat,
        destination_format: *const VImageCGImageFormat,
        background_color: *const CGFloat,
        flags: u32,
        error: *mut VImageError,
    ) -> *mut CFType;
    fn vImageConvert_AnyToAny(
        converter: *const CFType,
        sources: *const VImageBuffer,
        destinations: *const VImageBuffer,
        temporary_buffer: *mut c_void,
        flags: u32,
    ) -> VImageError;
}

/// The bytes a pixel takes: blue, green, red and opacity.
pub(super) const PIXEL_BYTES: usize = 4;

/// Rows of pixels drawn for a layer.
pub(super) struct Rows<'a> {
    pub bytes: &'a [u8],
    /// The bytes from one row to the next, those no pixel uses included.
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

/// Converts pixels of a layer's picture to those of the window's.
pub(crate) struct Converter(CFRetained<CFType>);

impl Converter {
    /// From pixels in the space `layer` to those in `window`. None where macOS has no way from one
    /// to the other.
    pub(super) fn new(layer: &CGColorSpace, window: &CGColorSpace) -> Option<Self> {
        let format = |space: &CGColorSpace, alpha: CGImageAlphaInfo| VImageCGImageFormat {
            bits_per_component: 8,
            bits_per_pixel: 32,
            color_space: std::ptr::from_ref(space),
            bitmap_info: alpha.0 | CGImageByteOrderInfo::Order32Little.0,
            version: 0,
            decode: std::ptr::null(),
            rendering_intent: 0,
        };
        let source = format(layer, CGImageAlphaInfo::PremultipliedFirst);
        let destination = format(window, CGImageAlphaInfo::First);
        // SAFETY: Both formats outlive the call, which keeps what it needs of them. It takes no
        // background for a picture that stays clear, and its result alone tells whether it failed.
        let converter = unsafe {
            vImageConverter_CreateWithCGImageFormat(
                &raw const source,
                &raw const destination,
                std::ptr::null(),
                VIMAGE_NO_FLAGS,
                std::ptr::null_mut(),
            )
        };
        // SAFETY: The function's name says it creates, so the caller owns what it returns.
        let converter = unsafe { CFRetained::from_raw(NonNull::new(converter)?) };
        Some(Self(converter))
    }

    /// The pixels of `rows` as the window takes them, with nothing between two rows. None where
    /// macOS could not convert them.
    pub(super) fn window_pixels(&self, rows: &Rows<'_>) -> Option<Vec<u8>> {
        assert!(rows.stride >= rows.width * PIXEL_BYTES);
        assert!(rows.bytes.len() >= rows.stride * rows.height);
        let mut pixels = vec![0; rows.width * rows.height * PIXEL_BYTES];
        let source = VImageBuffer {
            data: rows.bytes.as_ptr().cast_mut().cast(),
            height: rows.height,
            width: rows.width,
            row_bytes: rows.stride,
        };
        let destination = VImageBuffer {
            data: pixels.as_mut_ptr().cast(),
            height: rows.height,
            width: rows.width,
            row_bytes: rows.width * PIXEL_BYTES,
        };
        // SAFETY: Each buffer names its own memory, which holds as many rows as it says, and the
        // library reads the first and writes the second. It asks for no room of its own beside.
        let error = unsafe {
            vImageConvert_AnyToAny(
                &raw const *self.0,
                &raw const source,
                &raw const destination,
                std::ptr::null_mut(),
                VIMAGE_NO_FLAGS,
            )
        };
        (error == VIMAGE_NO_ERROR).then_some(pixels)
    }
}
