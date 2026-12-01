use super::{Compressor, Decompressor};
use crate::Refusal;
use crate::allocator_count::allocator_calls_in;

const INPUT_MAX: usize = 256 * 1024;

fn sample(length: usize) -> Vec<u8> {
    (0..length)
        .map(|index| u8::try_from(index % 7 * 31 % 251).unwrap())
        .collect()
}

#[test]
fn a_frame_decompresses_to_what_was_compressed() {
    // Goal: a piece compressed at level 1 decompresses to the same bytes.
    // Method: compress a sample, decompress it into a buffer of its length, and compare.
    let input = sample(100_000);
    let mut compressor = Compressor::new(1, INPUT_MAX);
    let mut decompressor = Decompressor::new();
    let mut frame = vec![0; Compressor::output_bound(INPUT_MAX)];
    let mut output = vec![0; input.len()];

    let length = compressor.compress(&input, &mut frame).unwrap();
    decompressor
        .decompress(&frame[..length], &mut output)
        .unwrap();

    assert_eq!(output, input);
    assert!(length < input.len());
}

#[test]
fn compressing_and_decompressing_allocate_nothing() {
    // Goal: the collector compresses a piece every second and decompresses one in every seal,
    // so neither may allocate after startup (coding-style.md, Memory).
    // Method: make the contexts and buffers first, then count the allocator's calls over a
    // compression at each size up to the largest input and a decompression of each.
    let mut compressor = Compressor::new(3, INPUT_MAX);
    let mut decompressor = Decompressor::new();
    let inputs = [sample(10), sample(5_000), sample(INPUT_MAX)];
    let mut frame = vec![0; Compressor::output_bound(INPUT_MAX)];
    let mut output = vec![0; INPUT_MAX];

    let calls = allocator_calls_in(|| {
        for _round in 0..200 {
            for input in &inputs {
                let length = compressor.compress(input, &mut frame).unwrap();
                decompressor
                    .decompress(&frame[..length], &mut output[..input.len()])
                    .unwrap();
            }
        }
    });

    assert_eq!(calls, 0);
}

#[test]
fn an_input_past_the_context_s_bound_is_refused() {
    // Goal: a static context fails a call it cannot hold rather than allocating more.
    // Method: compress twice the input the context was sized for.
    let mut compressor = Compressor::new(3, 1024);
    let input = sample(64 * 1024);
    let mut frame = vec![0; Compressor::output_bound(input.len())];

    assert_eq!(compressor.compress(&input, &mut frame), Err(Refusal));
}

#[test]
fn a_context_in_too_small_a_workspace_refuses_rather_than_allocate() {
    // Goal: the compressor's context lives in the workspace it was given and never grows, which
    // the allocation tests cannot see, since zstd allocates outside Rust's allocator (review T1).
    // Method: make a context in half the workspace an input of 64 KiB needs, and compress one.
    let input_max = 64 * 1024;
    let size = Compressor::workspace_bytes(3, input_max) / 2;
    let mut compressor = Compressor::in_workspace(3, input_max, size);
    let input = sample(input_max);
    let mut frame = vec![0; Compressor::output_bound(input_max)];

    let compressed = compressor.compress(&input, &mut frame);

    assert_eq!(compressed, Err(Refusal));
}

mod when_a_frame_is_damaged {
    use super::*;

    fn frame_of(input: &[u8]) -> Vec<u8> {
        let mut compressor = Compressor::new(1, INPUT_MAX);
        let mut frame = vec![0; Compressor::output_bound(INPUT_MAX)];
        let length = compressor.compress(input, &mut frame).unwrap();
        frame.truncate(length);
        frame
    }

    #[test]
    fn a_frame_whose_content_size_differs_from_the_stated_length_is_refused() {
        // Goal: a record that states another length than its frame holds is refused before
        // zstd writes a byte.
        // Method: decompress a frame of 1,000 bytes into a buffer of 999.
        let frame = frame_of(&sample(1_000));
        let mut output = vec![0; 999];

        assert_eq!(
            Decompressor::new().decompress(&frame, &mut output),
            Err(Refusal)
        );
    }

    /// A whole zstd v0.7 frame of "abcd": its magic, a header of one byte of content size, a
    /// raw block and the end block (zstd's `lib/legacy/zstd_v07.c`, `getFrameParams` and
    /// `getcBlockSize`).
    const LEGACY_FRAME: [u8; 16] = [
        0x27, 0xB5, 0x2F, 0xFD, 0x20, 4, 0x40, 0, 4, b'a', b'b', b'c', b'd', 0xC0, 0, 0,
    ];

    #[test]
    fn a_legacy_frame_is_refused_before_zstd_writes_a_byte() {
        // Goal: no frame format but zstd1's reaches the decoder, so a legacy frame, which a
        // build that unifies zstd's features would otherwise decode, never does (review T2,
        // SE6).
        // Method: decompress a whole v0.7 frame into a buffer of its length filled with a
        // sentinel.
        let mut output = [0xAA; 4];

        let decompressed = Decompressor::new().decompress(&LEGACY_FRAME, &mut output);

        assert_eq!(decompressed, Err(Refusal));
        assert_eq!(output, [0xAA; 4]);
    }

    #[test]
    fn a_frame_that_states_no_content_size_is_refused() {
        // Goal: a frame whose header leaves its content size out is refused, though it holds
        // exactly the stated length, so no frame can claim memory its header does not state
        // (review T2).
        // Method: compress 1,000 bytes with the content size flag off, and decompress them
        // into a buffer of 1,000.
        let input = sample(1_000);
        let frame = frame_without_content_size(&input);
        let mut output = vec![0; input.len()];

        let decompressed = Decompressor::new().decompress(&frame, &mut output);

        assert_eq!(decompressed, Err(Refusal));
    }

    /// `input` compressed into one frame whose header states no content size.
    fn frame_without_content_size(input: &[u8]) -> Vec<u8> {
        use zstd_sys::{
            ZSTD_CCtx_setParameter, ZSTD_cParameter, ZSTD_compress2, ZSTD_createCCtx,
            ZSTD_freeCCtx, ZSTD_isError,
        };
        let mut frame = vec![0; Compressor::output_bound(input.len())];
        // SAFETY: the context is made, used and freed here, and each pointer and length names
        // a live slice.
        let length = unsafe {
            let context = ZSTD_createCCtx();
            assert!(!context.is_null());
            let flag = ZSTD_CCtx_setParameter(context, ZSTD_cParameter::ZSTD_c_contentSizeFlag, 0);
            assert_eq!(ZSTD_isError(flag), 0);
            let length = ZSTD_compress2(
                context,
                frame.as_mut_ptr().cast(),
                frame.len(),
                input.as_ptr().cast(),
                input.len(),
            );
            ZSTD_freeCCtx(context);
            assert_eq!(ZSTD_isError(length), 0);
            length
        };
        frame.truncate(length);
        frame
    }

    #[test]
    fn a_frame_cut_short_is_refused() {
        // Goal: a frame missing its end is refused rather than read past.
        // Method: drop the last byte of a frame.
        let frame = frame_of(&sample(1_000));
        let mut output = vec![0; 1_000];

        let refused = Decompressor::new().decompress(&frame[..frame.len() - 1], &mut output);

        assert_eq!(refused, Err(Refusal));
    }
}

#[test]
fn the_format_s_compression_bound_is_zstd_s() {
    // Goal: the bound the format's constants take at build time is the one zstd gives, so a row
    // never takes more room than its bound holds.
    // Method: compare both at sizes around zstd's 128 KiB step.
    let sizes = [0, 1, 4_095, 65_536, 128 * 1024 - 1, 128 * 1024, 256 * 1024];

    let differing: Vec<usize> = sizes
        .into_iter()
        .filter(|&size| crate::bounds::compress_bound(size) != Compressor::output_bound(size))
        .collect();

    assert_eq!(differing, Vec::<usize>::new());
}
