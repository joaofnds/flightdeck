//! zstd over contexts made once, at startup, in memory the caller owns, so compressing a piece
//! each second and decompressing columns in a seal never allocate (coding-style.md, Memory). A
//! context zstd makes itself frees and allocates its working space again when an input needs
//! more, and after 128 calls with three times what they need, which a static context never does.
use std::ffi::c_void;
use std::ptr::NonNull;

use zstd_sys::{
    ZSTD_CCtx, ZSTD_CCtx_setParameter, ZSTD_DCtx, ZSTD_cParameter, ZSTD_compress2,
    ZSTD_compressBound, ZSTD_decompressDCtx, ZSTD_estimateCCtxSize_usingCParams,
    ZSTD_estimateDCtxSize, ZSTD_getCParams, ZSTD_getFrameContentSize, ZSTD_initStaticCCtx,
    ZSTD_initStaticDCtx, ZSTD_isError,
};

use crate::Refusal;

#[cfg(test)]
mod tests;

/// The magic of a zstd1 frame, the only frame format a decoder hands to zstd.
pub const FRAME_MAGIC: u32 = 0xFD2F_B528;

/// A compression context at one level, sized for inputs up to a bound.
pub struct Compressor {
    /// The context's memory, in words so zstd gets the alignment it needs. The context points
    /// into it, so it lives as long as the context.
    _workspace: Vec<u64>,
    context: NonNull<ZSTD_CCtx>,
    input_max: usize,
}

// SAFETY: the context lives in the compressor's own workspace and is reached only through
// `&mut self`, so moving the compressor to another thread moves everything it touches.
unsafe impl Send for Compressor {}

impl Compressor {
    /// Makes a context at `level` that compresses inputs up to `input_max` bytes. It panics where
    /// zstd refuses the context, which happens only at startup, before any reading is taken.
    #[must_use]
    pub fn new(level: i32, input_max: usize) -> Self {
        Self::in_workspace(level, input_max, Self::workspace_bytes(level, input_max))
    }

    /// The bytes of the context's workspace at `level` for inputs up to `input_max` bytes.
    fn workspace_bytes(level: i32, input_max: usize) -> usize {
        let input_estimate = crate::convert::u64_from_usize(input_max);
        // SAFETY: both calls only compute sizes from their arguments.
        unsafe { ZSTD_estimateCCtxSize_usingCParams(ZSTD_getCParams(level, input_estimate, 0)) }
    }

    /// Makes the context in a workspace of `size` bytes, which a test makes smaller than a
    /// compression needs.
    fn in_workspace(level: i32, input_max: usize, size: usize) -> Self {
        let mut workspace = vec![0_u64; size.div_ceil(8)];
        // SAFETY: the workspace is `size` bytes or more, 8-byte aligned, and outlives the
        // context, which `_workspace` keeps beside it.
        let context = unsafe { ZSTD_initStaticCCtx(workspace.as_mut_ptr().cast(), size) };
        let Some(context) = NonNull::new(context) else {
            panic!("zstd refused a static compression context of {size} bytes");
        };
        // A static context starts with every parameter zero, the content size flag among them,
        // so each one a frame's reader relies on is set here.
        compressor_set(context, ZSTD_cParameter::ZSTD_c_compressionLevel, level);
        compressor_set(context, ZSTD_cParameter::ZSTD_c_contentSizeFlag, 1);
        compressor_set(context, ZSTD_cParameter::ZSTD_c_checksumFlag, 0);

        Self {
            _workspace: workspace,
            context,
            input_max,
        }
    }

    /// The most bytes a frame of `input_max` bytes of input takes.
    #[must_use]
    pub fn output_bound(input_max: usize) -> usize {
        // SAFETY: the call only computes a size.
        unsafe { ZSTD_compressBound(input_max) }
    }

    /// Compresses `input` into one frame at the start of `output`, with the content size in the
    /// frame, and returns the frame's length.
    pub fn compress(&mut self, input: &[u8], output: &mut [u8]) -> Result<usize, Refusal> {
        if input.len() > self.input_max {
            return Err(Refusal);
        }
        // SAFETY: the context is valid, and each pointer and length names a live slice.
        let result = unsafe {
            ZSTD_compress2(
                self.context.as_ptr(),
                output.as_mut_ptr().cast::<c_void>(),
                output.len(),
                input.as_ptr().cast::<c_void>(),
                input.len(),
            )
        };
        zstd_result(result)
    }
}

/// Sets one parameter of a context `Compressor::new` just made.
fn compressor_set(context: NonNull<ZSTD_CCtx>, parameter: ZSTD_cParameter, value: i32) {
    // SAFETY: the context is valid and no frame is under way.
    let result = unsafe { ZSTD_CCtx_setParameter(context.as_ptr(), parameter, value) };
    // SAFETY: `ZSTD_isError` only reads its argument.
    assert_eq!(unsafe { ZSTD_isError(result) }, 0);
}

/// A decompression context, which decompresses one frame at a time into a buffer of the length
/// its record states.
pub struct Decompressor {
    _workspace: Vec<u64>,
    context: NonNull<ZSTD_DCtx>,
}

// SAFETY: as for `Compressor`.
unsafe impl Send for Decompressor {}

impl Decompressor {
    #[must_use]
    pub fn new() -> Self {
        // SAFETY: the call only computes a size.
        let size = unsafe { ZSTD_estimateDCtxSize() };
        let mut workspace = vec![0_u64; size.div_ceil(8)];
        // SAFETY: as in `Compressor::new`.
        let context = unsafe { ZSTD_initStaticDCtx(workspace.as_mut_ptr().cast(), size) };
        let Some(context) = NonNull::new(context) else {
            panic!("zstd refused a static decompression context of {size} bytes");
        };
        Self {
            _workspace: workspace,
            context,
        }
    }

    /// Decompresses `frame` into the whole of `output`. It refuses a frame of another format, a
    /// frame whose content size is not `output`'s length, and one that does not give exactly
    /// that many bytes, so a frame can claim no memory past `output`.
    pub fn decompress(&mut self, frame: &[u8], output: &mut [u8]) -> Result<(), Refusal> {
        let magic = frame.first_chunk::<4>().ok_or(Refusal)?;
        if u32::from_le_bytes(*magic) != FRAME_MAGIC {
            return Err(Refusal);
        }
        // SAFETY: the pointer and length name a live slice.
        let content = unsafe { ZSTD_getFrameContentSize(frame.as_ptr().cast(), frame.len()) };
        if u64::try_from(output.len()) != Ok(content) {
            return Err(Refusal);
        }
        // SAFETY: the context is valid, and each pointer and length names a live slice.
        let result = unsafe {
            ZSTD_decompressDCtx(
                self.context.as_ptr(),
                output.as_mut_ptr().cast::<c_void>(),
                output.len(),
                frame.as_ptr().cast::<c_void>(),
                frame.len(),
            )
        };
        if zstd_result(result)? == output.len() {
            Ok(())
        } else {
            Err(Refusal)
        }
    }
}

impl Default for Decompressor {
    fn default() -> Self {
        Self::new()
    }
}

fn zstd_result(result: usize) -> Result<usize, Refusal> {
    // SAFETY: `ZSTD_isError` only reads its argument.
    if unsafe { ZSTD_isError(result) } == 0 {
        Ok(result)
    } else {
        Err(Refusal)
    }
}
