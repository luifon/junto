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
use symphonia::core::errors::Error;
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
    /// Larger than [`LARGEST_INPUT_BYTES`]. The design names no text of its own for it.
    #[error("This sound is longer than 10 seconds.")]
    TooLarge,
}

/// Imports the bytes of a file. The type is read from the content, never from a name.
pub fn import_sound(bytes: &[u8]) -> Result<ImportedSound, ImportError> {
    if bytes.len() > LARGEST_INPUT_BYTES {
        return Err(ImportError::TooLarge);
    }
    let decoded = decode(bytes)?;
    let mut samples = to_pipeline(&decoded.mono, decoded.rate)?;
    limit_loudness(&mut samples);
    let bytes = soundboard::encode(&samples);
    let canonical = soundboard::validate(&bytes).map_err(|_| ImportError::Unsupported)?;
    Ok(ImportedSound {
        bytes,
        duration_ms: canonical.duration_ms(),
    })
}

struct Decoded {
    mono: Vec<i16>,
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

/// The bytes after the ID3v2 tags at the start of an MP3 file.
fn after_id3(mut bytes: &[u8]) -> &[u8] {
    while let Some(header) = bytes.get(0..10).filter(|header| header.starts_with(b"ID3")) {
        if header[6..10].iter().any(|byte| byte & 0x80 != 0) {
            break;
        }
        let size = header[6..10]
            .iter()
            .fold(0usize, |size, byte| (size << 7) | usize::from(*byte));
        let footer = if header[5] & 0x10 != 0 { 10 } else { 0 };
        let Some(rest) = bytes.get(10 + size + footer..) else {
            break;
        };
        bytes = rest;
    }
    bytes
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
}

fn open(bytes: &[u8]) -> Result<Opened<'_>, ImportError> {
    let options = AudioDecoderOptions::default();
    let (reader, decoder): (Box<dyn FormatReader + '_>, Box<dyn AudioDecoder>) = if is_wave(bytes) {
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
        let reader = MpaReader::try_new(stream(after_id3(bytes)), FormatOptions::default())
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
    })
}

/// Decodes the file into one channel at its own rate, and stops as soon as the sound passes
/// 10 seconds. A file that ends early, or a damaged MP3 frame, ends or skips the sound
/// there; a file of which nothing decodes is refused.
fn decode(bytes: &[u8]) -> Result<Decoded, ImportError> {
    let Opened {
        mut reader,
        mut decoder,
        rate,
    } = open(bytes)?;
    let longest = u64::from(rate) * u64::from(LONGEST_SECONDS);
    let mut mono: Vec<i16> = Vec::new();
    let mut interleaved: Vec<i16> = Vec::new();
    loop {
        let packet = match reader.next_packet() {
            Ok(Some(packet)) if !packet.data.is_empty() => packet,
            Ok(_) | Err(Error::IoError(_) | Error::DecodeError(_)) => break,
            Err(_) => return Err(ImportError::Unsupported),
        };
        let buffer = match decoder.decode(&packet) {
            Ok(buffer) => buffer,
            Err(Error::DecodeError(_)) => continue,
            Err(Error::IoError(_)) => break,
            Err(_) => return Err(ImportError::Unsupported),
        };
        let channels = buffer.spec().channels().count();
        if !(1..=2).contains(&channels) {
            return Err(ImportError::Unsupported);
        }
        buffer.copy_to_vec_interleaved(&mut interleaved);
        let frames = interleaved.len() / channels;
        if mono.len() as u64 + frames as u64 > longest {
            return Err(ImportError::TooLong);
        }
        mono.extend(interleaved.chunks_exact(channels).map(|frame| {
            let sum: i32 = frame.iter().map(|sample| i32::from(*sample)).sum();
            (sum / channels as i32) as i16
        }));
    }
    if mono.is_empty() {
        return Err(ImportError::Unsupported);
    }
    Ok(Decoded { mono, rate })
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
