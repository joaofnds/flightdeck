//! Logical pages end on sample cuts. Their encoded records borrow only the
//! chunks they fill, so a short record never reserves a full exit's counters.
use super::{BLOCK_EVENTS, BLOCKS_MAX, BURST, staging};
use crate::push_without_growing;
use std::io;
use std::sync::mpsc::{Receiver, TryRecvError};

// On the M5 Pro, allocating 16 or 32 KiB buffers touched the whole
// reserve at startup. At 48 KiB unused buffers stayed cold.
const CHUNK_BYTES: usize = 48 * 1024;
// Leave room for the encoder's largest write. Every chunk but a page's
// last therefore holds at least this many bytes.
const USABLE: usize = CHUNK_BYTES + 1 - staging::ROOM_BYTES;
pub(super) const CHUNKS_PER_BLOCK: usize = (BLOCK_EVENTS * staging::BYTES_MAX).div_ceil(USABLE);

// One cut can split a burst page. At the start the reader can hold one
// earlier page and the producer can already have a partial page.
const BURST_BLOCKS: usize = BLOCKS_MAX + 1;
pub(crate) const JOURNAL_BLOCKS: usize = BURST_BLOCKS + 2;
pub(super) const JOURNAL_CHUNKS: usize = 19 * 1024 * 1024 / CHUNK_BYTES;

const _: () = {
    // At 3,000 events every 9 ms, include an extra group at the edge
    // of a 220 ms stall. Also cover a complete burst averaging 48 bytes.
    let arrivals = (220_usize.div_ceil(9) + 1) * 3_000;
    assert!(arrivals <= BURST);
    let available = JOURNAL_CHUNKS - 2 * CHUNKS_PER_BLOCK - BURST_BLOCKS;
    assert!(available * USABLE >= arrivals * staging::BYTES_MAX);
    assert!(available * USABLE >= BURST * 48);
};

pub(super) struct Pool {
    returned: Receiver<Block>,
    blocks: Vec<Block>,
    chunks: Vec<Chunk>,
}

pub(super) struct Block {
    pub(super) first: u64,
    pub(super) lengths: Vec<u8>,
    chunks: Vec<Chunk>,
}

struct Chunk {
    bytes: Box<[u8]>,
    used: usize,
}

impl Pool {
    pub(super) fn new(returned: Receiver<Block>, count: usize, chunks: usize) -> Self {
        Self {
            returned,
            blocks: (0..count)
                .map(|_| Block {
                    first: 0,
                    lengths: Vec::with_capacity(BLOCK_EVENTS),
                    chunks: Vec::with_capacity(CHUNKS_PER_BLOCK),
                })
                .collect(),
            chunks: (0..chunks)
                .map(|_| Chunk {
                    bytes: vec![0; CHUNK_BYTES].into_boxed_slice(),
                    used: 0,
                })
                .collect(),
        }
    }

    // Prefer returned storage to touching another cold page. Every
    // returned block brings back at least one chunk.
    pub(super) fn extend(&mut self, current: &mut Option<Block>, first: u64) -> io::Result<bool> {
        match self.returned.try_recv() {
            Ok(mut block) => {
                assert!(!block.chunks.is_empty());
                assert!(self.chunks.len() + block.chunks.len() <= self.chunks.capacity());
                self.chunks.append(&mut block.chunks);
                block.lengths.clear();
                push_without_growing(&mut self.blocks, block);
            }
            Err(TryRecvError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            Err(TryRecvError::Empty) => {}
        }
        if self.chunks.is_empty() {
            return Ok(false);
        }
        if current.is_none() {
            let Some(mut block) = self.blocks.pop() else {
                return Ok(false);
            };
            block.first = first;
            *current = Some(block);
        }
        let Some(block) = current else { unreachable!() };
        let Some(mut chunk) = self.chunks.pop() else {
            unreachable!()
        };
        chunk.used = 0;
        push_without_growing(&mut block.chunks, chunk);
        Ok(true)
    }
}

impl Block {
    pub(super) fn has_room(&self) -> bool {
        self.chunks.last().is_some_and(|chunk| chunk.used < USABLE)
    }

    pub(super) fn encode(&mut self, observation: &super::EventObservation) -> io::Result<()> {
        let Some(chunk) = self.chunks.last_mut() else {
            unreachable!()
        };
        let end = chunk.used + staging::ROOM_BYTES;
        let output = &mut chunk.bytes[chunk.used..end];
        let length = staging::encode_into(
            &observation.event,
            &observation.identity,
            output.try_into().map_err(|_| io::ErrorKind::InvalidData)?,
        )
        .map_err(|_| io::ErrorKind::InvalidData)?;
        chunk.used += length;
        push_without_growing(
            &mut self.lengths,
            u8::try_from(length).map_err(|_| io::ErrorKind::InvalidData)?,
        );
        Ok(())
    }

    pub(super) fn pack(&self, buffer: &mut [u8]) -> usize {
        let mut end = self.lengths.len();
        buffer[..end].copy_from_slice(&self.lengths);
        for chunk in &self.chunks {
            let start = end;
            end += chunk.used;
            buffer[start..end].copy_from_slice(&chunk.bytes[..chunk.used]);
        }
        end
    }
}
