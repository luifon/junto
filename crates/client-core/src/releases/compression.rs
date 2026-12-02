//! The compression of the archive that the Windows setup program carries (ADR 0728): the
//! filter for x86 machine code, then LZMA2. The bytes hold no header, length or checksum of
//! their own; the trailer of the setup program states their length and SHA-256.

use std::io::{Read, Write};

use lzma_rust2::filter::bcj::{BcjReader, BcjWriter};
use lzma_rust2::{Lzma2Options, Lzma2Reader, Lzma2Writer, LzmaOptions};

use super::Error;

/// The memory that an extraction needs for the bytes that a match can refer to. A change is a
/// change of the format.
const DICTIONARY: u32 = 64 * 1024 * 1024;

pub fn compress(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let mut options = Lzma2Options::with_preset(9);
    options.lzma_options.dict_size = DICTIONARY;
    // The match length and the search depth of `xz -9e`.
    options.lzma_options.nice_len = LzmaOptions::NICE_LEN_MAX;
    options.lzma_options.depth_limit = 512;
    let mut writer = BcjWriter::new_x86(Lzma2Writer::new(Vec::new(), options), 0);
    writer.write_all(bytes)?;
    Ok(writer.finish()?.finish()?)
}

#[cfg(test)]
thread_local! {
    /// The bytes that the decompressors of this thread have given.
    pub static DECODED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub struct Decompressor<'a>(BcjReader<Lzma2Reader<&'a [u8]>>);

impl<'a> Decompressor<'a> {
    pub fn new(compressed: &'a [u8]) -> Self {
        Self(BcjReader::new_x86(
            Lzma2Reader::new(compressed, DICTIONARY, None),
            0,
        ))
    }

    /// Refuses bytes after the end of the compressed ones.
    pub fn finish(self) -> Result<(), Error> {
        if self.0.into_inner().into_inner().is_empty() {
            Ok(())
        } else {
            Err(Error::Invalid("trailing compressed bytes"))
        }
    }
}

impl Read for Decompressor<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let length = self.0.read(buffer)?;
        #[cfg(test)]
        DECODED.with(|decoded| decoded.set(decoded.get() + length as u64));
        Ok(length)
    }
}
