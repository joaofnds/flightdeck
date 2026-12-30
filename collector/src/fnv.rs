/// The FNV-1a hash of `parts`, one after the other.
pub(crate) fn hash<const PARTS: usize>(parts: [&[u8]; PARTS]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for &byte in part {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}
