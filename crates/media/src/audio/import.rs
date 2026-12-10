//! The import of a sound for a soundboard (ADR 0524): a WAV or MP3 file becomes a file of the
//! canonical form, one channel at 48 kHz, no louder than [`LOUDNESS_LIMIT_DBFS`].

use super::SAMPLE_RATE;
use super::rate::{self, Span};
use junto_client_core::protocol::soundboard::{self, LONGEST_SECONDS, MOST_SAMPLES};
use livekit::webrtc::native::audio_resampler::AudioResampler;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_MP3, CODEC_ID_PCM_F32LE, CODEC_ID_PCM_S16LE, CODEC_ID_PCM_S24LE, CODEC_ID_PCM_S32LE,
    CODEC_ID_PCM_U8,
};
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::default::codecs::{MpaDecoder, PcmDecoder};
use symphonia::default::formats::{MpaReader, WavReader};

/// The largest file that is imported: 10 MiB.
pub const LARGEST_INPUT_BYTES: usize = 10 * 1024 * 1024;
/// The RMS level of the loudest window of an imported sound. A louder sound is scaled down to
/// it; a quieter one is kept as it is.
pub const LOUDNESS_LIMIT_DBFS: f64 = -18.0;
/// The window of the loudness limit: 400 ms at 48 kHz.
pub const LOUDNESS_WINDOW_SAMPLES: usize = 19_200;

const LOWEST_RATE: u32 = 8_000;
const HIGHEST_RATE: u32 = 192_000;
/// The most chunks of a WAV file before its `data` chunk, counted with it.
pub const MOST_WAVE_CHUNKS: usize = 64;
/// The size of an ID3v1 tag, which may follow the last frame of an MP3 file.
const ID3V1_BYTES: usize = 128;
/// The size of the footer of an APEv2 tag, and of its header.
const APE_FOOTER_BYTES: usize = 32;

/// A sound in the canonical form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedSound {
    pub bytes: Vec<u8>,
    pub duration_ms: u32,
}

/// Why a file is not imported. The text of each is what the person reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    /// Not a WAV or MP3 file that the import reads, or a damaged one.
    #[error("Only .wav and .mp3 files can be added.")]
    Unsupported,
    /// Longer than 10.000 seconds.
    #[error("This sound is longer than 10 seconds.")]
    TooLong,
    /// Larger than [`LARGEST_INPUT_BYTES`].
    #[error("This file is larger than 10 MB.")]
    TooLarge,
}

/// Imports the bytes of a file. The type is read from the content, never from a name.
pub fn import_sound(bytes: &[u8]) -> Result<ImportedSound, ImportError> {
    if bytes.len() > LARGEST_INPUT_BYTES {
        return Err(ImportError::TooLarge);
    }
    let decoded = decode(bytes)?;
    let mono = to_integer(decoded.mono)?;
    let mut samples = to_pipeline(&mono, decoded.rate)?;
    limit_loudness(&mut samples);
    let bytes = soundboard::encode(&samples);
    let canonical = soundboard::validate(&bytes).map_err(|_| ImportError::Unsupported)?;
    Ok(ImportedSound {
        bytes,
        duration_ms: canonical.duration_ms(),
    })
}

struct Decoded {
    mono: Vec<f32>,
    rate: u32,
}

fn stream(bytes: &[u8]) -> MediaSourceStream<'_> {
    MediaSourceStream::new(
        Box::new(std::io::Cursor::new(bytes)),
        MediaSourceStreamOptions::default(),
    )
}

fn is_wave(bytes: &[u8]) -> bool {
    bytes.get(0..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WAVE")
}

/// The bytes after the ID3v2 tags at the start of an MP3 file. A tag with a size that is
/// not a synchsafe number, or that passes the end of the file, is refused.
fn after_id3(mut bytes: &[u8]) -> Result<&[u8], ImportError> {
    while let Some(header) = bytes.get(0..10).filter(|header| header.starts_with(b"ID3")) {
        if header[6..10].iter().any(|byte| byte & 0x80 != 0) {
            return Err(ImportError::Unsupported);
        }
        let size = header[6..10]
            .iter()
            .fold(0usize, |size, byte| (size << 7) | usize::from(*byte));
        let footer = if header[5] & 0x10 != 0 { 10 } else { 0 };
        bytes = size
            .checked_add(10 + footer)
            .and_then(|end| bytes.get(end..))
            .ok_or(ImportError::Unsupported)?;
    }
    Ok(bytes)
}

fn le_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The subformat GUID of `WAVE_FORMAT_EXTENSIBLE` after its first two bytes, which hold the
/// format tag: 1 for integer PCM, 3 for float.
const SUBFORMAT_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;

/// The format of a WAV file in the plain form: tag 1 for integer PCM or 3 for float.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WaveFormat {
    tag: u16,
    channels: u16,
    rate: u32,
    bits: u16,
}

impl WaveFormat {
    fn block(&self) -> usize {
        usize::from(self.channels) * usize::from(self.bits / 8)
    }
}

/// Reads a `fmt ` chunk: 1 or 2 channels, integer PCM of 8, 16, 24 or 32 bits or float of 32
/// bits, a rate in the range, and the block align that these give. A chunk of tag 3 or of the
/// extensible form longer than 16 bytes holds its extension size, and the extension inside it;
/// tag 1 ignores the bytes after the first 16, as WAVEFORMATEX does. An extensible chunk is read
/// as the plain form of its subformat, and only when its valid bits fill its samples.
fn check_format(chunk: &[u8]) -> Option<WaveFormat> {
    let mut tag = le_u16(chunk, 0)?;
    let channels = le_u16(chunk, 2)?;
    let rate = le_u32(chunk, 4)?;
    let block_align = le_u16(chunk, 12)?;
    let bits = le_u16(chunk, 14)?;
    if tag != WAVE_FORMAT_PCM
        && chunk.len() > 16
        && usize::from(le_u16(chunk, 16)?) + 18 > chunk.len()
    {
        return None;
    }
    if tag == WAVE_FORMAT_EXTENSIBLE {
        let extension = le_u16(chunk, 16)?;
        let valid_bits = le_u16(chunk, 18)?;
        let subformat = chunk.get(24..40)?;
        if extension < 22 || valid_bits != bits || subformat[2..] != SUBFORMAT_TAIL {
            return None;
        }
        tag = le_u16(subformat, 0)?;
    }
    let format = WaveFormat {
        tag,
        channels,
        rate,
        bits,
    };
    let encoded = match tag {
        1 => [8, 16, 24, 32].contains(&bits),
        3 => bits == 32,
        _ => false,
    };
    (encoded
        && (1..=2).contains(&channels)
        && (LOWEST_RATE..=HIGHEST_RATE).contains(&rate)
        && usize::from(block_align) == format.block())
    .then_some(format)
}

/// Walks the chunk headers of a WAV file up to its `data` chunk: at most [`MOST_WAVE_CHUNKS`],
/// inside the RIFF size, which the file holds whole, with one `fmt ` chunk that passes
/// [`check_format`] and a `data` chunk of whole blocks. Returns the format and the samples.
fn check_wave(bytes: &[u8]) -> Result<(WaveFormat, &[u8]), ImportError> {
    let riff = le_u32(bytes, 4).ok_or(ImportError::Unsupported)?;
    let riff_end = usize::try_from(riff)
        .ok()
        .and_then(|riff| riff.checked_add(8))
        .filter(|end| *end <= bytes.len())
        .ok_or(ImportError::Unsupported)?;
    let bytes = &bytes[..riff_end];
    let mut at = 12usize;
    let mut format = None;
    for _ in 0..MOST_WAVE_CHUNKS {
        let id = bytes.get(at..at + 4).ok_or(ImportError::Unsupported)?;
        let size = le_u32(bytes, at + 4).ok_or(ImportError::Unsupported)?;
        let body = at + 8;
        let end = usize::try_from(size)
            .ok()
            .and_then(|size| body.checked_add(size))
            .filter(|end| *end <= bytes.len())
            .ok_or(ImportError::Unsupported)?;
        if id == b"data" {
            let format: WaveFormat = format.ok_or(ImportError::Unsupported)?;
            let data = &bytes[body..end];
            if !data.len().is_multiple_of(format.block()) {
                return Err(ImportError::Unsupported);
            }
            return Ok((format, data));
        }
        if id == b"fmt " {
            if format.is_some() {
                return Err(ImportError::Unsupported);
            }
            format = Some(check_format(&bytes[body..end]).ok_or(ImportError::Unsupported)?);
        }
        at = end + (end & 1);
    }
    Err(ImportError::Unsupported)
}

/// A WAV file of the checked format and samples alone: the RIFF header, a `fmt ` chunk of the
/// plain 16-byte form, and the `data` chunk. symphonia reads this file, never the one given.
fn rebuilt_wave(format: WaveFormat, data: &[u8]) -> Result<Vec<u8>, ImportError> {
    let pad = data.len() & 1;
    let data_size = u32::try_from(data.len()).map_err(|_| ImportError::Unsupported)?;
    let riff = u32::try_from(36 + data.len() + pad).map_err(|_| ImportError::Unsupported)?;
    let block = u16::try_from(format.block()).map_err(|_| ImportError::Unsupported)?;
    let mut bytes = Vec::with_capacity(44 + data.len() + pad);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&riff.to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&format.tag.to_le_bytes());
    bytes.extend_from_slice(&format.channels.to_le_bytes());
    bytes.extend_from_slice(&format.rate.to_le_bytes());
    bytes.extend_from_slice(&(format.rate * u32::from(block)).to_le_bytes());
    bytes.extend_from_slice(&block.to_le_bytes());
    bytes.extend_from_slice(&format.bits.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_size.to_le_bytes());
    bytes.extend_from_slice(data);
    bytes.resize(bytes.len() + pad, 0);
    Ok(bytes)
}

/// The WAV file that symphonia reads in place of a given WAV file: its checked chunks, rebuilt.
fn reader_wave(bytes: &[u8]) -> Result<Vec<u8>, ImportError> {
    let (format, data) = check_wave(bytes)?;
    rebuilt_wave(format, data)
}

/// The flags of an APEv2 tag: the tag has a header, it has no footer, this part is the header.
const APE_HAS_HEADER: u32 = 1 << 31;
const APE_NO_FOOTER: u32 = 1 << 30;
const APE_IS_HEADER: u32 = 1 << 29;

/// The size, the item count and the flags of an APEv2 header or footer of version 2000.
fn ape_part(part: &[u8]) -> Option<(u32, u32, u32)> {
    if !part.starts_with(b"APETAGEX") || le_u32(part, 8)? != 2000 {
        return None;
    }
    Some((le_u32(part, 12)?, le_u32(part, 16)?, le_u32(part, 20)?))
}

/// Whether `items` holds exactly `count` APEv2 items back to back: a value size, flags, a key
/// of 2 to 255 printable ASCII bytes ended by a zero byte, and the value.
fn ape_items(mut items: &[u8], count: u32) -> bool {
    for _ in 0..count {
        let Some(size) = le_u32(items, 0).and_then(|size| usize::try_from(size).ok()) else {
            return false;
        };
        let Some(key) = items
            .get(8..)
            .and_then(|rest| rest.iter().take(256).position(|byte| *byte == 0))
        else {
            return false;
        };
        if !(2..=255).contains(&key)
            || !items[8..8 + key]
                .iter()
                .all(|byte| (0x20..=0x7e).contains(byte))
        {
            return false;
        }
        let Some(rest) = (8 + key + 1)
            .checked_add(size)
            .and_then(|end| items.get(end..))
        else {
            return false;
        };
        items = rest;
    }
    items.is_empty()
}

/// The start of the APEv2 tag whose footer ends `bytes`, when the tag is well formed: a footer
/// of version 2000 without the flags of a header and of a tag without footer, a size of the
/// items and the footer, exactly the stated count of items, and the header that it states.
fn ape_start(bytes: &[u8], footer: usize) -> Option<usize> {
    let (size, count, flags) = ape_part(&bytes[footer..])?;
    if flags & (APE_NO_FOOTER | APE_IS_HEADER) != 0 {
        return None;
    }
    let items = usize::try_from(size)
        .ok()?
        .checked_sub(APE_FOOTER_BYTES)
        .and_then(|length| footer.checked_sub(length))?;
    if !ape_items(&bytes[items..footer], count) {
        return None;
    }
    if flags & APE_HAS_HEADER == 0 {
        return Some(items);
    }
    let header = items.checked_sub(APE_FOOTER_BYTES)?;
    let (header_size, header_count, header_flags) = ape_part(&bytes[header..items])?;
    (header_size == size && header_count == count && header_flags & APE_IS_HEADER != 0)
        .then_some(header)
}

/// The MP3 stream without the tags at its end, which the reader does not see: an ID3v1 tag,
/// and before it an APEv2 tag, which must be well formed.
fn before_end_tags(mut bytes: &[u8]) -> Result<&[u8], ImportError> {
    if let Some(at) = bytes.len().checked_sub(ID3V1_BYTES)
        && bytes[at..].starts_with(b"TAG")
    {
        bytes = &bytes[..at];
    }
    if let Some(at) = bytes.len().checked_sub(APE_FOOTER_BYTES)
        && bytes[at..].starts_with(b"APETAGEX")
    {
        bytes = &bytes[..ape_start(bytes, at).ok_or(ImportError::Unsupported)?];
    }
    Ok(bytes)
}

/// The fields of the header of an MPEG audio layer III frame that the import checks.
struct Layer3 {
    mpeg1: bool,
    protected: bool,
    side_info: usize,
}

fn layer3(frame: &[u8]) -> Option<Layer3> {
    let header = frame.get(0..4)?;
    if header[0] != 0xff || header[1] & 0xe0 != 0xe0 || (header[1] >> 1) & 3 != 1 {
        return None;
    }
    let mpeg1 = match (header[1] >> 3) & 3 {
        3 => true,
        0 | 2 => false,
        _ => return None,
    };
    let mono = header[3] >> 6 == 3;
    Some(Layer3 {
        mpeg1,
        protected: header[1] & 1 == 0,
        side_info: match (mpeg1, mono) {
            (true, true) => 17,
            (true, false) => 32,
            (false, true) => 9,
            (false, false) => 17,
        },
    })
}

/// The length of the layer III frame at the start of `bytes`, from its header.
fn layer3_length(bytes: &[u8]) -> Option<usize> {
    const MPEG1_KBITS: [usize; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const MPEG2_KBITS: [usize; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let fields = layer3(bytes)?;
    let table = if fields.mpeg1 {
        &MPEG1_KBITS
    } else {
        &MPEG2_KBITS
    };
    let kbits = *table.get(usize::from(bytes[2] >> 4))?;
    let rate = match ((bytes[2] >> 2) & 3, (bytes[1] >> 3) & 3) {
        (0, 3) => 44_100,
        (1, 3) => 48_000,
        (2, 3) => 32_000,
        (0, 2) => 22_050,
        (1, 2) => 24_000,
        (2, 2) => 16_000,
        (0, 0) => 11_025,
        (1, 0) => 12_000,
        (2, 0) => 8_000,
        _ => return None,
    };
    if kbits == 0 {
        return None;
    }
    let slots = if fields.mpeg1 { 144_000 } else { 72_000 };
    Some(slots * kbits / rate + usize::from((bytes[2] >> 1) & 1))
}

/// Whether a frame is the Xing, Info or VBRI frame that the reader takes as the description
/// of the stream and does not return, by the test of the reader.
fn is_description(frame: &[u8]) -> bool {
    let Some(fields) = layer3(frame) else {
        return false;
    };
    let side_start = if fields.protected { 6 } else { 4 };
    let zero_until = |end: usize| {
        frame
            .get(side_start..end)
            .is_some_and(|side| side.iter().all(|byte| *byte == 0))
    };
    let offset = 4 + fields.side_info;
    if let Some(id) = frame.get(offset..offset + 4)
        && (id == b"Xing" || id == b"Info")
        && zero_until(offset)
    {
        let Some(flags) = frame.get(offset + 4..offset + 8) else {
            return false;
        };
        let flags = u32::from_be_bytes([flags[0], flags[1], flags[2], flags[3]]);
        let stated: usize = [(1, 4), (2, 4), (4, 100), (8, 4)]
            .iter()
            .filter(|(bit, _)| flags & bit != 0)
            .map(|(_, length)| length)
            .sum();
        return frame.len() >= offset + 8 + stated;
    }
    const VBRI_OFFSET: usize = 36;
    frame.get(VBRI_OFFSET..VBRI_OFFSET + 4) == Some(b"VBRI")
        && frame.len() >= VBRI_OFFSET + 26
        && zero_until(VBRI_OFFSET)
        && frame.get(VBRI_OFFSET + 4..VBRI_OFFSET + 6) == Some(&[0, 1])
}

fn after_zeros(bytes: &[u8], at: usize) -> usize {
    at + bytes
        .get(at..)
        .map_or(0, |rest| rest.iter().take_while(|byte| **byte == 0).count())
}

/// Where the first frame that the reader returns must start: after zero bytes and at most
/// one Xing, Info or VBRI frame, which zero bytes may follow too. A protected description
/// frame must match its CRC.
fn first_frame_start(stream: &[u8]) -> Result<usize, ImportError> {
    let at = after_zeros(stream, 0);
    let description = layer3_length(&stream[at..])
        .and_then(|length| stream.get(at..at.checked_add(length)?))
        .filter(|frame| is_description(frame));
    match description {
        Some(frame) => {
            check_crc(frame)?;
            Ok(after_zeros(stream, at + frame.len()))
        }
        None => Ok(at),
    }
}

/// The CRC-16 of MPEG audio: polynomial 0x8005, initial value 0xFFFF.
fn mpeg_crc(parts: &[&[u8]]) -> u16 {
    let mut crc = 0xffffu16;
    for byte in parts.iter().flat_map(|part| part.iter()) {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// The side information of a layer III frame, after its CRC when it has one, and checks that
/// the CRC matches bytes 2 and 3 of the header and the side information.
fn check_crc(frame: &[u8]) -> Result<(Layer3, &[u8]), ImportError> {
    let fields = layer3(frame).ok_or(ImportError::Unsupported)?;
    let side_start = if fields.protected { 6 } else { 4 };
    let side = frame
        .get(side_start..side_start + fields.side_info)
        .ok_or(ImportError::Unsupported)?;
    if fields.protected
        && mpeg_crc(&[&frame[2..4], side]) != u16::from_be_bytes([frame[4], frame[5]])
    {
        return Err(ImportError::Unsupported);
    }
    Ok((fields, side))
}

/// Checks one frame that the reader returned: a layer III frame whose CRC, when it has one,
/// matches its header and side information. The first frame refers to no byte before it.
fn check_frame(frame: &[u8], first: bool) -> Result<(), ImportError> {
    let (fields, side) = check_crc(frame)?;
    let main_data_begin = if fields.mpeg1 {
        u16::from_be_bytes([side[0], side[1]]) >> 7
    } else {
        u16::from(side[0])
    };
    if first && main_data_begin != 0 {
        return Err(ImportError::Unsupported);
    }
    Ok(())
}

/// Follows the frames that the MP3 reader returns through the bytes of the stream: the first
/// starts at [`first_frame_start`], each later one where the one before it ended, and the last
/// one ends at the end of the stream. The reader skips bytes that are not a frame and ends a
/// stream that stops inside a frame without an error; both are a damaged file.
struct Frames<'a> {
    stream: &'a [u8],
    next: usize,
    first: bool,
}

impl Frames<'_> {
    fn follow(&mut self, frame: &[u8]) -> Result<(), ImportError> {
        let end = self.next + frame.len();
        if self.stream.get(self.next..end) != Some(frame) {
            return Err(ImportError::Unsupported);
        }
        check_frame(frame, self.first)?;
        self.first = false;
        self.next = end;
        Ok(())
    }

    fn end(&self) -> Result<(), ImportError> {
        if self.next == self.stream.len() {
            Ok(())
        } else {
            Err(ImportError::Unsupported)
        }
    }
}

fn audio_parameters(reader: &dyn FormatReader) -> Result<AudioCodecParameters, ImportError> {
    match reader
        .tracks()
        .first()
        .and_then(|track| track.codec_params.as_ref())
    {
        Some(CodecParameters::Audio(parameters)) => Ok(parameters.clone()),
        _ => Err(ImportError::Unsupported),
    }
}

struct Opened<'a> {
    reader: Box<dyn FormatReader + 'a>,
    decoder: Box<dyn AudioDecoder>,
    rate: u32,
    frames: Option<Frames<'a>>,
}

/// Opens the reader and the decoder of a file. Gapless playback is off: the MP3 reader
/// marks as padding every sample after the length that a Xing or Info header states, or
/// that it estimates from the first frames of a file without one, and the decoder would
/// drop them; the import keeps every sample of every frame.
fn open(bytes: &[u8]) -> Result<Opened<'_>, ImportError> {
    let options = AudioDecoderOptions::default().gapless(false);
    let mut frames = None;
    let (reader, decoder): (Box<dyn FormatReader + '_>, Box<dyn AudioDecoder>) = if is_wave(bytes) {
        let rebuilt = MediaSourceStream::new(
            Box::new(std::io::Cursor::new(reader_wave(bytes)?)),
            MediaSourceStreamOptions::default(),
        );
        let reader = WavReader::try_new(rebuilt, FormatOptions::default())
            .map_err(|_| ImportError::Unsupported)?;
        let parameters = audio_parameters(&reader)?;
        let integer = [
            CODEC_ID_PCM_U8,
            CODEC_ID_PCM_S16LE,
            CODEC_ID_PCM_S24LE,
            CODEC_ID_PCM_S32LE,
        ];
        if !integer.contains(&parameters.codec) && parameters.codec != CODEC_ID_PCM_F32LE {
            return Err(ImportError::Unsupported);
        }
        let decoder =
            PcmDecoder::try_new(&parameters, &options).map_err(|_| ImportError::Unsupported)?;
        (Box::new(reader), Box::new(decoder))
    } else {
        let tagless = before_end_tags(after_id3(bytes)?)?;
        frames = Some(Frames {
            stream: tagless,
            next: first_frame_start(tagless)?,
            first: true,
        });
        let reader = MpaReader::try_new(stream(tagless), FormatOptions::default())
            .map_err(|_| ImportError::Unsupported)?;
        let parameters = audio_parameters(&reader)?;
        if parameters.codec != CODEC_ID_MP3 {
            return Err(ImportError::Unsupported);
        }
        let decoder =
            MpaDecoder::try_new(&parameters, &options).map_err(|_| ImportError::Unsupported)?;
        (Box::new(reader), Box::new(decoder))
    };
    let parameters = decoder.codec_params();
    let channels = parameters
        .channels
        .as_ref()
        .map(|channels| channels.count());
    let rate = parameters
        .sample_rate
        .filter(|rate| (LOWEST_RATE..=HIGHEST_RATE).contains(rate))
        .ok_or(ImportError::Unsupported)?;
    if !matches!(channels, Some(1 | 2)) {
        return Err(ImportError::Unsupported);
    }
    Ok(Opened {
        reader,
        decoder,
        rate,
        frames,
    })
}

/// Decodes the file into one channel at its own rate, mixed in floating point, and stops as
/// soon as the sound passes 10 seconds. Only the clean end of the stream ends the sound: an
/// error of the reader or of the decoder refuses the file, as does a file of which nothing
/// decodes.
fn decode(bytes: &[u8]) -> Result<Decoded, ImportError> {
    let Opened {
        mut reader,
        mut decoder,
        rate,
        mut frames,
    } = open(bytes)?;
    let longest = u64::from(rate) * u64::from(LONGEST_SECONDS);
    let mut mono: Vec<f32> = Vec::new();
    let mut interleaved: Vec<f32> = Vec::new();
    while let Some(packet) = reader.next_packet().map_err(|_| ImportError::Unsupported)? {
        if let Some(frames) = &mut frames {
            frames.follow(&packet.data)?;
        }
        let buffer = decoder
            .decode(&packet)
            .map_err(|_| ImportError::Unsupported)?;
        let channels = buffer.spec().channels().count();
        if !(1..=2).contains(&channels) {
            return Err(ImportError::Unsupported);
        }
        buffer.copy_to_vec_interleaved(&mut interleaved);
        let count = interleaved.len() / channels;
        if mono.len() as u64 + count as u64 > longest {
            return Err(ImportError::TooLong);
        }
        if interleaved.iter().any(|sample| !sample.is_finite()) {
            return Err(ImportError::Unsupported);
        }
        mono.extend(
            interleaved
                .chunks_exact(channels)
                .map(|frame| frame.iter().sum::<f32>() / channels as f32),
        );
    }
    if let Some(frames) = &frames {
        frames.end()?;
    }
    if mono.is_empty() {
        return Err(ImportError::Unsupported);
    }
    Ok(Decoded { mono, rate })
}

/// Converts the mixed sound to 16 bits. A sound whose peak is above full scale is first
/// scaled down as a whole so that its peak is full scale; a quieter one is never scaled up.
fn to_integer(mut mono: Vec<f32>) -> Result<Vec<i16>, ImportError> {
    let peak = mono
        .iter()
        .fold(0f32, |peak, sample| peak.max(sample.abs()));
    if !peak.is_finite() {
        return Err(ImportError::Unsupported);
    }
    if peak > 1.0 {
        for sample in &mut mono {
            *sample /= peak;
        }
    }
    Ok(mono
        .iter()
        .map(|sample| (sample * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16)
        .collect())
}

/// Converts one channel to 48 kHz with the resampler of capture and playout, in the steps of
/// the pipeline. A rate that the pipeline does not convert is converted as the nearest one
/// that it does; only the excess that this gives over the longest sound is cut.
fn to_pipeline(mono: &[i16], rate: u32) -> Result<Vec<i16>, ImportError> {
    let near = rate::nearest_converted(rate).ok_or(ImportError::Unsupported)?;
    let span = Span::of(near).ok_or(ImportError::Unsupported)?;
    let wanted = (mono.len() as u64 * u64::from(SAMPLE_RATE)).div_ceil(u64::from(near));
    let wanted = usize::try_from(wanted)
        .map_err(|_| ImportError::Unsupported)?
        .min(MOST_SAMPLES as usize);
    if near == SAMPLE_RATE {
        return Ok(mono[..wanted.min(mono.len())].to_vec());
    }
    let mut resampler = AudioResampler::default();
    let mut samples = Vec::with_capacity(wanted + span.pipeline_samples());
    let mut block = vec![0i16; span.device_samples];
    let mut step = Vec::with_capacity(span.pipeline_samples());
    for part in mono.chunks(span.device_samples) {
        if samples.len() >= wanted {
            break;
        }
        block[..part.len()].copy_from_slice(part);
        block[part.len()..].fill(0);
        let converted = resampler.remix_and_resample(
            &block,
            span.device_samples as u32,
            1,
            span.device_rate(),
            1,
            span.pipeline_rate(),
        );
        rate::whole_step(&mut step, converted, span.pipeline_samples());
        samples.extend_from_slice(&step);
    }
    samples.truncate(wanted);
    Ok(samples)
}

/// The mean square of the loudest window of [`LOUDNESS_WINDOW_SAMPLES`], or of the whole sound
/// when it is shorter, against full scale.
fn loudest_mean_square(samples: &[i16]) -> f64 {
    let window = LOUDNESS_WINDOW_SAMPLES.min(samples.len()).max(1);
    let square = |sample: &i16| i64::from(*sample) * i64::from(*sample);
    let mut sum: i64 = samples.iter().take(window).map(square).sum();
    let mut loudest = sum;
    for (leaving, entering) in samples.iter().zip(samples.iter().skip(window)) {
        sum += square(entering) - square(leaving);
        loudest = loudest.max(sum);
    }
    let full = f64::from(i16::MAX);
    loudest as f64 / window as f64 / (full * full)
}

/// The RMS level of the loudest window of a sound at 48 kHz, in dBFS.
pub fn loudest_window_dbfs(samples: &[i16]) -> f64 {
    let mean = loudest_mean_square(samples);
    if mean <= 0.0 {
        return f64::NEG_INFINITY;
    }
    10.0 * mean.log10()
}

/// Scales a sound whose loudest window is above the limit down to the limit. Each sample is
/// rounded toward zero, so the result is not above the limit.
fn limit_loudness(samples: &mut [i16]) {
    let level = loudest_window_dbfs(samples);
    if level <= LOUDNESS_LIMIT_DBFS {
        return;
    }
    let scale = 10f64.powf((LOUDNESS_LIMIT_DBFS - level) / 20.0);
    for sample in samples {
        *sample = (f64::from(*sample) * scale).trunc() as i16;
    }
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
