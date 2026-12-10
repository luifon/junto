//! The sounds of a soundboard: the canonical form of a sound file, the limits, and the types
//! of the routes of the server soundboard (ADR 0524).
//!
//! A sound file is RIFF WAVE with one `fmt ` chunk of 16 bytes (PCM, format 1) followed by
//! one `data` chunk, and no other chunk: 48,000 Hz, one channel, signed 16-bit
//! little-endian samples, 1 to 480,000 samples.

use serde::{Deserialize, Serialize};

use crate::ids::{SoundId, SoundPlayId};

pub const SAMPLE_RATE: u32 = 48_000;
pub const LONGEST_SECONDS: u32 = 10;
pub const MOST_SAMPLES: u32 = SAMPLE_RATE * LONGEST_SECONDS;
/// The bytes of a canonical file before its samples.
pub const HEADER_BYTES: usize = 44;
/// The largest canonical file: 960,044 bytes.
pub const LARGEST_FILE_BYTES: usize = HEADER_BYTES + 2 * MOST_SAMPLES as usize;
/// The most sounds of one soundboard.
pub const MOST_SOUNDS: usize = 50;
/// The longest name of a sound, in characters after trimming.
pub const LONGEST_NAME_CHARACTERS: usize = 32;
/// The media type of a canonical file.
pub const MEDIA_TYPE: &str = "audio/wav";

const CHANNELS: u16 = 1;
const BITS_PER_SAMPLE: u16 = 16;
const BLOCK_BYTES: u16 = CHANNELS * BITS_PER_SAMPLE / 8;
const PCM: u16 = 1;

/// Why a file is not in the canonical form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SoundFileError {
    #[error("the file is larger than {LARGEST_FILE_BYTES} bytes")]
    TooLarge,
    #[error("the file is shorter than the header of a canonical file")]
    Short,
    #[error("the file is not RIFF WAVE")]
    NotWave,
    #[error("the first chunk is not a `fmt ` chunk of 16 bytes")]
    Format,
    #[error("the samples are not PCM, 48,000 Hz, one channel, 16 bits")]
    Encoding,
    #[error("the second chunk is not the `data` chunk")]
    NoData,
    #[error("the length of the file differs from the lengths that its header states")]
    Length,
    #[error("the sound has no sample, or more than {MOST_SAMPLES}")]
    Samples,
}

/// A file in the canonical form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanonicalSound {
    pub samples: u32,
}

impl CanonicalSound {
    /// The duration in milliseconds, rounded up.
    pub fn duration_ms(self) -> u32 {
        self.samples.div_ceil(SAMPLE_RATE / 1000)
    }
}

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Reads a file that must be in the canonical form.
pub fn validate(bytes: &[u8]) -> Result<CanonicalSound, SoundFileError> {
    if bytes.len() > LARGEST_FILE_BYTES {
        return Err(SoundFileError::TooLarge);
    }
    if bytes.len() < HEADER_BYTES {
        return Err(SoundFileError::Short);
    }
    let length = |at| read_u32(bytes, at).ok_or(SoundFileError::Short);
    let short = |at| read_u16(bytes, at).ok_or(SoundFileError::Short);
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(SoundFileError::NotWave);
    }
    if &bytes[12..16] != b"fmt " || length(16)? != 16 {
        return Err(SoundFileError::Format);
    }
    let rate = length(24)?;
    if short(20)? != PCM
        || short(22)? != CHANNELS
        || rate != SAMPLE_RATE
        || length(28)? != SAMPLE_RATE * u32::from(BLOCK_BYTES)
        || short(32)? != BLOCK_BYTES
        || short(34)? != BITS_PER_SAMPLE
    {
        return Err(SoundFileError::Encoding);
    }
    if &bytes[36..40] != b"data" {
        return Err(SoundFileError::NoData);
    }
    let data = length(40)?;
    let total = u32::try_from(bytes.len()).map_err(|_| SoundFileError::TooLarge)?;
    if data != total - HEADER_BYTES as u32 || length(4)? != total - 8 {
        return Err(SoundFileError::Length);
    }
    if data % u32::from(BLOCK_BYTES) != 0 {
        return Err(SoundFileError::Length);
    }
    let samples = data / u32::from(BLOCK_BYTES);
    if samples == 0 || samples > MOST_SAMPLES {
        return Err(SoundFileError::Samples);
    }
    Ok(CanonicalSound { samples })
}

/// A file in the canonical form with these samples. A caller keeps to [`MOST_SAMPLES`].
pub fn encode(samples: &[i16]) -> Vec<u8> {
    let data = u32::try_from(samples.len() * 2).unwrap_or(u32::MAX);
    let mut bytes = Vec::with_capacity(HEADER_BYTES + samples.len() * 2);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(data.saturating_add(36)).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&PCM.to_le_bytes());
    bytes.extend_from_slice(&CHANNELS.to_le_bytes());
    bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE * u32::from(BLOCK_BYTES)).to_le_bytes());
    bytes.extend_from_slice(&BLOCK_BYTES.to_le_bytes());
    bytes.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

/// Why a name of a sound is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SoundNameError {
    #[error("the name of a sound has 1 to {LONGEST_NAME_CHARACTERS} characters")]
    Length,
    #[error("the name of a sound has no line break")]
    LineBreak,
    #[error("the name of a sound has no control character")]
    Control,
}

/// The name of a sound as it is stored: trimmed, 1 to 32 characters, without a line break
/// and without a control character.
pub fn name(text: &str) -> Result<String, SoundNameError> {
    let trimmed = text.trim();
    if trimmed
        .chars()
        .any(|character| matches!(character, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'))
    {
        return Err(SoundNameError::LineBreak);
    }
    if trimmed.chars().any(char::is_control) {
        return Err(SoundNameError::Control);
    }
    let characters = trimmed.chars().count();
    if characters == 0 || characters > LONGEST_NAME_CHARACTERS {
        return Err(SoundNameError::Length);
    }
    Ok(trimmed.to_owned())
}

/// Whether two names are the same name in one soundboard: they are compared without case.
pub fn same_name(first: &str, second: &str) -> bool {
    first.to_lowercase() == second.to_lowercase()
}

/// One sound of the soundboard of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ServerSound {
    pub id: SoundId,
    pub name: String,
    /// One standard emoji, or none.
    pub emoji: Option<String>,
    pub duration_ms: u32,
    /// The bytes of the file.
    pub size: u32,
    /// The SHA-256 of the file, as 64 lowercase hexadecimal digits.
    pub sha256: String,
}

/// `POST /api/v1/server/sounds`: the name and the emoji of a new sound. The body of the
/// request is the file in the canonical form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::IntoParams))]
#[cfg_attr(feature = "openapi", into_params(parameter_in = Query))]
pub struct AddServerSound {
    /// 1 to 32 characters after trimming, without a line break or another control
    /// character, unique in the soundboard without regard to case.
    pub name: String,
    /// One standard emoji. Absent: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
}

/// The name and the emoji of a sound as the caller read them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SoundLabel {
    pub name: String,
    pub emoji: Option<String>,
}

/// `PATCH /api/v1/server/sounds/{sound_id}`. An absent field keeps its value.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct ChangeServerSound {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// One standard emoji, or `null` for none.
    #[serde(
        default,
        deserialize_with = "crate::structure::present",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, nullable))]
    pub emoji: Option<Option<String>>,
    /// The name and the emoji that the caller read. When given, the server changes the sound
    /// only while it has them, and answers `conflict` otherwise, so that a change made from
    /// an older value does not replace the change of another person without a word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<SoundLabel>,
}

/// Whose sound is played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum SoundKind {
    /// A sound of the person, which the server does not store.
    User,
    /// A sound of the soundboard of the server.
    Server,
    /// A kind that this build does not know. It is read and never written.
    #[serde(other, skip_serializing)]
    Unknown,
}

/// A request to play a sound in the call of the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct PlaySound {
    /// The call in which the device plays the sound. The server refuses the play when the
    /// device is in another call now.
    pub call_id: crate::ids::CallId,
    pub kind: SoundKind,
    /// The sound of the server soundboard; absent for a sound of the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_id: Option<SoundId>,
    /// One standard emoji for a sound of the person. A sound of the server has its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    /// The duration of a sound of the person in milliseconds, 1 to 10,000. Absent for a sound
    /// of the server, whose duration the server holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
}

/// The answer to [`PlaySound`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SoundPlayed {
    pub play_id: SoundPlayId,
    /// The position after the change that started the play, in the event stream of the
    /// caller. A state of the call after it that shows no play or another one tells that this
    /// play ended. Absent when the server could not read it after the commit; the play is
    /// started all the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<crate::events::Cursor>,
}

/// The sound that a person in a call plays now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct PlayingSound {
    pub play_id: SoundPlayId,
    pub kind: SoundKind,
    /// The sound of the server soundboard; absent for a sound of the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_id: Option<SoundId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(count: usize) -> Vec<i16> {
        (0..count).map(|index| (index % 200) as i16 * 100).collect()
    }

    fn put_u16(bytes: &mut [u8], at: usize, value: u16) {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn a_canonical_file_is_read_with_its_samples() {
        let file = encode(&samples(48_000));
        assert_eq!(file.len(), HEADER_BYTES + 96_000);
        let sound = validate(&file).unwrap();
        assert_eq!(sound.samples, 48_000);
        assert_eq!(sound.duration_ms(), 1_000);
        let longest = encode(&samples(MOST_SAMPLES as usize));
        assert_eq!(longest.len(), LARGEST_FILE_BYTES);
        assert_eq!(LARGEST_FILE_BYTES, 960_044);
        assert_eq!(validate(&longest).unwrap().duration_ms(), 10_000);
        assert_eq!(validate(&encode(&[1])).unwrap().duration_ms(), 1);
    }

    #[test]
    fn a_file_of_480_001_samples_is_refused() {
        let file = encode(&samples(MOST_SAMPLES as usize + 1));
        assert_eq!(validate(&file), Err(SoundFileError::TooLarge));
    }

    #[test]
    fn a_file_without_samples_is_refused() {
        assert_eq!(validate(&encode(&[])), Err(SoundFileError::Samples));
    }

    #[test]
    fn a_stereo_file_is_refused() {
        let mut file = encode(&samples(1_000));
        put_u16(&mut file, 22, 2);
        put_u32(&mut file, 28, 192_000);
        put_u16(&mut file, 32, 4);
        assert_eq!(validate(&file), Err(SoundFileError::Encoding));
    }

    #[test]
    fn a_file_of_44_100_hz_is_refused() {
        let mut file = encode(&samples(1_000));
        put_u32(&mut file, 24, 44_100);
        put_u32(&mut file, 28, 88_200);
        assert_eq!(validate(&file), Err(SoundFileError::Encoding));
    }

    #[test]
    fn an_extra_chunk_is_refused() {
        let file = encode(&samples(1_000));
        let mut extended = file[..36].to_vec();
        extended.extend_from_slice(b"LIST");
        extended.extend_from_slice(&4u32.to_le_bytes());
        extended.extend_from_slice(b"INFO");
        extended.extend_from_slice(&file[36..]);
        let total = u32::try_from(extended.len()).unwrap();
        put_u32(&mut extended, 4, total - 8);
        assert_eq!(validate(&extended), Err(SoundFileError::NoData));
        let mut trailing = file.clone();
        trailing.extend_from_slice(b"junk\x00\x00\x00\x00");
        let total = u32::try_from(trailing.len()).unwrap();
        put_u32(&mut trailing, 4, total - 8);
        assert_eq!(validate(&trailing), Err(SoundFileError::Length));
    }

    #[test]
    fn a_cut_header_is_refused() {
        let file = encode(&samples(10));
        assert_eq!(validate(&file[..30]), Err(SoundFileError::Short));
        assert_eq!(validate(b"RIFF"), Err(SoundFileError::Short));
        let mut other = file.clone();
        other[8..12].copy_from_slice(b"AVI ");
        assert_eq!(validate(&other), Err(SoundFileError::NotWave));
        let mut long_format = file;
        put_u32(&mut long_format, 16, 18);
        assert_eq!(validate(&long_format), Err(SoundFileError::Format));
    }

    #[test]
    fn a_wrong_data_length_is_refused() {
        let mut file = encode(&samples(1_000));
        put_u32(&mut file, 40, 1_998);
        assert_eq!(validate(&file), Err(SoundFileError::Length));
        let mut cut = encode(&samples(1_000));
        cut.truncate(cut.len() - 2);
        assert_eq!(validate(&cut), Err(SoundFileError::Length));
        let mut odd = encode(&samples(1_000));
        odd.push(0);
        put_u32(&mut odd, 40, 2_001);
        let total = u32::try_from(odd.len()).unwrap();
        put_u32(&mut odd, 4, total - 8);
        assert_eq!(validate(&odd), Err(SoundFileError::Length));
    }

    #[test]
    fn a_name_is_trimmed_and_bounded_and_compared_without_case() {
        assert_eq!(name("  Fanfare ").unwrap(), "Fanfare");
        assert_eq!(name(&"x".repeat(32)).unwrap().len(), 32);
        assert_eq!(name(&"x".repeat(33)), Err(SoundNameError::Length));
        assert_eq!(name("   "), Err(SoundNameError::Length));
        assert_eq!(name("two\nlines"), Err(SoundNameError::LineBreak));
        assert_eq!(name("two\u{2028}lines"), Err(SoundNameError::LineBreak));
        for control in ['\u{0}', '\u{b}', '\u{c}', '\u{1b}', '\u{7f}', '\u{9f}'] {
            assert_eq!(
                name(&format!("a{control}b")),
                Err(SoundNameError::Control),
                "{control:?}"
            );
        }
        assert!(same_name("Fanfare", "fANFARE"));
        assert!(!same_name("Fanfare", "Drum roll"));
    }
}
