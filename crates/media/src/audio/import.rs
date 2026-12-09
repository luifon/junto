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

/// Checks a `fmt ` chunk before symphonia reads it: 1 or 2 channels, 8, 16, 24 or 32 bits,
/// and a rate in the range.
fn check_format(chunk: &[u8]) -> Option<()> {
    let channels = le_u16(chunk, 2)?;
    let rate = le_u32(chunk, 4)?;
    let bits = le_u16(chunk, 14)?;
    ((1..=2).contains(&channels)
        && [8, 16, 24, 32].contains(&bits)
        && (LOWEST_RATE..=HIGHEST_RATE).contains(&rate))
    .then_some(())
}

/// Walks the chunk headers of a WAV file up to its `data` chunk, before symphonia reads
/// them: at most [`MOST_WAVE_CHUNKS`], every `fmt ` chunk passes [`check_format`], and the
/// file holds every byte that the `data` chunk states.
fn check_wave(bytes: &[u8]) -> Result<(), ImportError> {
    let mut at = 12usize;
    let mut format = false;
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
            return if format {
                Ok(())
            } else {
                Err(ImportError::Unsupported)
            };
        }
        if id == b"fmt " {
            check_format(&bytes[body..end]).ok_or(ImportError::Unsupported)?;
            format = true;
        }
        at = end + (end & 1);
    }
    Err(ImportError::Unsupported)
}

/// Follows the frames that the MP3 reader returns through the bytes of the stream: the
/// first may come after other bytes, each later one starts where the one before it ended,
/// and the last one ends at the end of the stream or before an ID3v1 tag. The reader skips
/// bytes that are not a frame and ends a stream that stops inside a frame without an error;
/// both are a damaged file.
struct Frames<'a> {
    stream: &'a [u8],
    next: Option<usize>,
}

impl Frames<'_> {
    fn follow(&mut self, frame: &[u8]) -> Result<(), ImportError> {
        let at = match self.next {
            Some(at) => at,
            None => self
                .stream
                .windows(frame.len().max(1))
                .position(|window| window == frame)
                .ok_or(ImportError::Unsupported)?,
        };
        let end = at + frame.len();
        if self.stream.get(at..end) != Some(frame) {
            return Err(ImportError::Unsupported);
        }
        self.next = Some(end);
        Ok(())
    }

    fn end(&self) -> Result<(), ImportError> {
        let rest = self
            .next
            .and_then(|next| self.stream.get(next..))
            .ok_or(ImportError::Unsupported)?;
        if rest.is_empty() || (rest.len() == ID3V1_BYTES && rest.starts_with(b"TAG")) {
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
        check_wave(bytes)?;
        let reader = WavReader::try_new(stream(bytes), FormatOptions::default())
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
        let tagless = after_id3(bytes)?;
        frames = Some(Frames {
            stream: tagless,
            next: None,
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
