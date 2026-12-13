//! An interrupted retirement may contain a subset of the original entries.
//! Bind each name to its inode and birth time so a replacement at either
//! the root or a child name cannot inherit permission to be removed.
use std::fs::Metadata;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::UNIX_EPOCH;

use recording_files::crc32c;

use super::upgrade::{LOCKS, Source, invalid, single_file};
use super::{Identity, private, tree};

pub(super) const NAME: &str = "legacy-retirement";
const MAGIC: &[u8; 8] = b"FDRETIR1";
const HEADER: usize = 80;
const ENTRY: usize = 20;
const LIMIT: usize = HEADER + ENTRY * (1 << 20) + 4;

pub(super) struct Receipt {
    pub source: Source,
    pub bytes: Vec<u8>,
}

impl Receipt {
    pub fn capture(root: &Path, source: Source, destination: &[u8; 24]) -> io::Result<Self> {
        let mut bytes = MAGIC.to_vec();
        for word in [
            source.identity.0[0],
            source.identity.0[1],
            source.device,
            source.inode,
        ] {
            bytes.extend(word.to_be_bytes());
        }
        bytes.extend(source.created_ns.to_be_bytes());
        bytes.extend(destination);
        assert_eq!(bytes.len(), HEADER);
        tree::verify(root, source.identity, |name, metadata| {
            if !LOCKS.contains(&name) {
                if bytes.len() + ENTRY + 4 > LIMIT {
                    return Err(invalid());
                }
                bytes.extend(key(name, metadata)?);
            }
            Ok(())
        })?;
        let (entries, rest) = bytes[HEADER..].as_chunks_mut::<ENTRY>();
        assert!(rest.is_empty());
        entries.sort_unstable();
        bytes.extend(crc32c(&bytes).to_be_bytes());
        Ok(Self { source, bytes })
    }

    pub fn read(files: &Path, destination: &[u8; 24]) -> io::Result<Self> {
        let directory = private::PrivateDirectory::open(files)?;
        single_file(&files.join(NAME))?;
        let mut bytes = Vec::new();
        directory
            .open_file(NAME)?
            .take(crate::u64_from_usize(LIMIT + 1))
            .read_to_end(&mut bytes)?;
        if bytes.len() > LIMIT || bytes.len() < HEADER + ENTRY + 4 {
            return Err(invalid());
        }
        let (body, crc) = bytes.split_at(bytes.len() - 4);
        let (entries, rest) = body[HEADER..].as_chunks::<ENTRY>();
        if &body[..8] != MAGIC
            || &body[56..HEADER] != destination
            || crc32c(body).to_be_bytes() != crc
            || !rest.is_empty()
            || !entries.is_sorted()
        {
            return Err(invalid());
        }
        let word = |at| -> io::Result<u64> {
            Ok(u64::from_be_bytes(
                body[at..at + 8].try_into().map_err(|_| invalid())?,
            ))
        };
        let source = Source {
            identity: Identity([word(8)?, word(16)?]),
            device: word(24)?,
            inode: word(32)?,
            created_ns: u128::from_be_bytes(body[40..56].try_into().map_err(|_| invalid())?),
        };
        if source.identity == Identity([0, 0]) {
            return Err(invalid());
        }
        Ok(Self { source, bytes })
    }

    pub fn verify(&self, root: &Path) -> io::Result<()> {
        tree::verify(root, self.source.identity, |name, metadata| {
            self.allows(name, metadata)
        })
    }

    pub fn allows(&self, name: &str, metadata: &Metadata) -> io::Result<()> {
        // Empty role locks can be recreated while reacquiring exclusive access.
        if LOCKS.contains(&name) && metadata.len() == 0 {
            return Ok(());
        }
        let name = if name == "retiring.identity" {
            "identity"
        } else {
            name
        };
        let entries = self.bytes[HEADER..self.bytes.len() - 4]
            .as_chunks::<ENTRY>()
            .0;
        if metadata.dev() != self.source.device
            || entries.binary_search(&key(name, metadata)?).is_err()
        {
            return Err(invalid());
        }
        Ok(())
    }
}

fn key(name: &str, metadata: &Metadata) -> io::Result<[u8; ENTRY]> {
    let created = metadata
        .created()?
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid())?;
    let nanos = u64::try_from(created.as_nanos()).map_err(|_| invalid())?;
    let mut entry = [0; ENTRY];
    entry[..8].copy_from_slice(&metadata.ino().to_be_bytes());
    entry[8..16].copy_from_slice(&nanos.to_be_bytes());
    entry[16..].copy_from_slice(&crc32c(name.as_bytes()).to_be_bytes());
    Ok(entry)
}
