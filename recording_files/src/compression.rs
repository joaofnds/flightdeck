//! zstd over contexts made once, at startup, in memory the caller owns, so compressing a piece
//! each second and decompressing columns in a seal never allocate (coding-style.md, Memory). A
//! context zstd makes itself frees and allocates its working space again when an input needs
//! more, and after 128 calls with three times what they need, which a static context never does.
use std::ffi::c_void;
use std::io;
use std::ptr::NonNull;

use zstd_sys::{
    ZSTD_CCtx, ZSTD_CCtx_reset, ZSTD_CCtx_setParameter, ZSTD_CCtx_setPledgedSrcSize,
    ZSTD_CStreamOutSize, ZSTD_DCtx, ZSTD_EndDirective, ZSTD_ResetDirective, ZSTD_cParameter,
    ZSTD_compress2, ZSTD_compressBound, ZSTD_compressStream2, ZSTD_decompressDCtx,
    ZSTD_estimateCCtxSize_usingCParams, ZSTD_estimateCStreamSize_usingCParams,
    ZSTD_estimateDCtxSize, ZSTD_getCParams, ZSTD_getFrameContentSize, ZSTD_inBuffer,
    ZSTD_initStaticCCtx, ZSTD_initStaticDCtx, ZSTD_isError, ZSTD_outBuffer,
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

/// A compression context that takes a frame's input a chunk at a time, for an input whose length
/// is known before it is compressed but which is never in memory whole, such as a column a seal
/// writes from passes over an open file. It pledges the input's length, from which zstd takes the
/// frame's parameters and its content size, so an input given in one call makes the frame
/// `Compressor::compress` makes. An input given in chunks can make another frame of the same
/// bytes: zstd's block splitter decides how to cut a 128 KiB block from what it sees of it.
pub struct StreamCompressor {
    _workspace: Vec<u64>,
    context: NonNull<ZSTD_CCtx>,
    input_max: usize,
    /// The frame's bytes as zstd gives them, before the caller takes them.
    output: Vec<u8>,
}

// SAFETY: as for `Compressor`.
unsafe impl Send for StreamCompressor {}

impl StreamCompressor {
    /// Makes a context at `level` for inputs up to `input_max` bytes, with its window and its
    /// buffers, as `Compressor::new` does.
    #[must_use]
    pub fn new(level: i32, input_max: usize) -> Self {
        let input_estimate = crate::convert::u64_from_usize(input_max);
        // SAFETY: both calls only compute sizes from their arguments.
        let size = unsafe {
            ZSTD_estimateCStreamSize_usingCParams(ZSTD_getCParams(level, input_estimate, 0))
        };
        let mut workspace = vec![0_u64; size.div_ceil(8)];
        // SAFETY: as in `Compressor::in_workspace`.
        let context = unsafe { ZSTD_initStaticCCtx(workspace.as_mut_ptr().cast(), size) };
        let Some(context) = NonNull::new(context) else {
            panic!("zstd refused a static stream compression context of {size} bytes");
        };
        compressor_set(context, ZSTD_cParameter::ZSTD_c_compressionLevel, level);
        compressor_set(context, ZSTD_cParameter::ZSTD_c_contentSizeFlag, 1);
        compressor_set(context, ZSTD_cParameter::ZSTD_c_checksumFlag, 0);
        // SAFETY: the call only returns a size.
        let output = vec![0; unsafe { ZSTD_CStreamOutSize() }];
        Self {
            _workspace: workspace,
            context,
            input_max,
            output,
        }
    }

    /// Starts a frame of exactly `content_size` bytes of input, dropping any frame under way.
    pub fn begin(&mut self, content_size: usize) -> Result<(), Refusal> {
        if content_size > self.input_max {
            return Err(Refusal);
        }
        // SAFETY: the context is valid.
        let reset = unsafe {
            ZSTD_CCtx_reset(
                self.context.as_ptr(),
                ZSTD_ResetDirective::ZSTD_reset_session_only,
            )
        };
        zstd_result(reset)?;
        let pledged = crate::convert::u64_from_usize(content_size);
        // SAFETY: the context is valid and no frame is under way.
        let set = unsafe { ZSTD_CCtx_setPledgedSrcSize(self.context.as_ptr(), pledged) };
        zstd_result(set).map(drop)
    }

    /// Compresses `input`, the frame's next bytes, and hands each piece of the frame zstd makes
    /// to `frame`. With `last`, `input` ends the frame, and every byte of it is handed over.
    pub fn feed(
        &mut self,
        input: &[u8],
        last: bool,
        mut frame: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let refused = |_| io::Error::from(io::ErrorKind::InvalidData);
        let directive = if last {
            ZSTD_EndDirective::ZSTD_e_end
        } else {
            ZSTD_EndDirective::ZSTD_e_continue
        };
        let mut source = ZSTD_inBuffer {
            src: input.as_ptr().cast::<c_void>(),
            size: input.len(),
            pos: 0,
        };
        // Each call either takes input or hands out a full buffer, so a frame of the largest
        // input ends within its compressed bound's buffers and a call more for each chunk.
        let calls_max = Compressor::output_bound(self.input_max)
            .div_ceil(self.output.len())
            .strict_add(input.len())
            .strict_add(2);
        for _call in 0..calls_max {
            let mut sink = ZSTD_outBuffer {
                dst: self.output.as_mut_ptr().cast::<c_void>(),
                size: self.output.len(),
                pos: 0,
            };
            // SAFETY: the context is valid, and both buffers name live slices.
            let left = unsafe {
                ZSTD_compressStream2(
                    self.context.as_ptr(),
                    &raw mut sink,
                    &raw mut source,
                    directive,
                )
            };
            let left = zstd_result(left).map_err(refused)?;
            frame(&self.output[..sink.pos])?;
            let taken = source.pos == source.size;
            if taken && (!last || left == 0) {
                return Ok(());
            }
        }
        unreachable!("zstd takes a chunk and flushes a frame within the calls counted");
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
