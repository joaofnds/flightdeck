use super::{Compressor, Decompressor, FRAME_MAGIC};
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

    #[test]
    fn a_frame_with_another_magic_is_refused() {
        // Goal: no frame format but zstd1's reaches the decoder, so a legacy frame, which a
        // build that unifies zstd's features would otherwise decode, never does.
        // Method: put the magic of a v0.7 legacy frame on a valid frame.
        let mut frame = frame_of(&sample(1_000));
        frame[..4].copy_from_slice(&0xFD2F_B527_u32.to_le_bytes());
        let mut output = vec![0; 1_000];

        assert_eq!(
            Decompressor::new().decompress(&frame, &mut output),
            Err(Refusal)
        );
        assert_ne!(FRAME_MAGIC, 0xFD2F_B527);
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
