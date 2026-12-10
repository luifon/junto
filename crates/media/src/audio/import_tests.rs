use super::*;

/// One second of a tone at 44.1 kHz, one channel, 32 kbit/s, written by ffmpeg from its sine
/// source, without tags: 40 frames of 1,152 samples.
const TONE_MP3: &[u8] = include_bytes!("../../tests/fixtures/tone.mp3");
const TONE_MP3_FRAMES: usize = 40;
/// Half a second of the same tone at 128 kbit/s, written the same way: 21 frames.
const LOUD_MP3: &[u8] = include_bytes!("../../tests/fixtures/tone-128k.mp3");
const LOUD_MP3_FRAMES: usize = 21;
const MP3_FRAME_SAMPLES: usize = 1_152;
/// Half a second of a tone at 44.1 kHz, one channel, 64 kbit/s, written by LAME 3.100 with
/// error protection from a generated sine: a CRC-protected Info frame, then 21 protected frames.
const PROTECTED_MP3: &[u8] = include_bytes!("../../tests/fixtures/tone-protected.mp3");

#[derive(Clone, Copy)]
enum Encoding {
    Unsigned8,
    Integer16,
    Integer24,
    Integer32,
    Float32,
}

/// A WAV file of a tone with `frames` frames, at `amplitude` of full scale.
fn wav(encoding: Encoding, channels: u16, rate: u32, frames: usize, amplitude: f64) -> Vec<u8> {
    let mut data = Vec::new();
    for frame in 0..frames {
        let value =
            amplitude * (2.0 * std::f64::consts::PI * 440.0 * frame as f64 / f64::from(rate)).sin();
        for _ in 0..channels {
            match encoding {
                Encoding::Unsigned8 => data.push((128.0 + value * 127.0).round() as u8),
                Encoding::Integer16 => {
                    data.extend_from_slice(&((value * 32_767.0).round() as i16).to_le_bytes())
                }
                Encoding::Integer24 => data
                    .extend_from_slice(&((value * 8_388_607.0).round() as i32).to_le_bytes()[0..3]),
                Encoding::Integer32 => data
                    .extend_from_slice(&((value * 2_147_483_647.0).round() as i32).to_le_bytes()),
                Encoding::Float32 => data.extend_from_slice(&(value as f32).to_le_bytes()),
            }
        }
    }
    let (format, bits) = match encoding {
        Encoding::Unsigned8 => (1u16, 8u16),
        Encoding::Integer16 => (1, 16),
        Encoding::Integer24 => (1, 24),
        Encoding::Integer32 => (1, 32),
        Encoding::Float32 => (3, 32),
    };
    wav_with(format, channels, rate, bits, &data, data.len() as u32)
}

fn wav_with(
    format: u16,
    channels: u16,
    rate: u32,
    bits: u16,
    data: &[u8],
    stated_data: u32,
) -> Vec<u8> {
    wav_with_chunks(format, channels, rate, bits, &[], data, stated_data)
}

/// A WAV file with `chunks`, whole chunks with their headers, between `fmt ` and `data`.
fn wav_with_chunks(
    format: u16,
    channels: u16,
    rate: u32,
    bits: u16,
    chunks: &[u8],
    data: &[u8],
    stated_data: u32,
) -> Vec<u8> {
    let block = u32::from(channels) * u32::from(bits) / 8;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    let riff = stated_data.saturating_add(36 + chunks.len() as u32);
    bytes.extend_from_slice(&riff.to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&format.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&rate.wrapping_mul(block).to_le_bytes());
    bytes.extend_from_slice(&(block as u16).to_le_bytes());
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes.extend_from_slice(chunks);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&stated_data.to_le_bytes());
    bytes.extend_from_slice(data);
    bytes
}

/// A float WAV whose samples are `channels` given per frame, as they are, without a limit.
fn float_wav(channels: u16, rate: u32, frames: impl Iterator<Item = Vec<f32>>) -> Vec<u8> {
    let mut data = Vec::new();
    for frame in frames {
        for value in frame {
            data.extend_from_slice(&value.to_le_bytes());
        }
    }
    wav_with(3, channels, rate, 32, &data, data.len() as u32)
}

/// The frames of an MPEG-1 layer III stream, read from their headers without the decoder.
fn mp3_frames(bytes: &[u8]) -> Vec<&[u8]> {
    const KBITS: [usize; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    let mut frames = Vec::new();
    let mut at = 0;
    while let Some(header) = bytes.get(at..at + 4) {
        assert_eq!(header[0], 0xff);
        assert_eq!(header[1] & 0xfe, 0xfa);
        assert_eq!(header[2] >> 2 & 3, 0, "44.1 kHz");
        let size =
            144_000 * KBITS[usize::from(header[2] >> 4)] / 44_100 + usize::from(header[2] >> 1 & 1);
        frames.push(&bytes[at..at + size]);
        at += size;
    }
    assert_eq!(at, bytes.len());
    frames
}

/// A stream of variable bitrate: the frames of the 128 kbit/s fixture, then those of the
/// 32 kbit/s fixture `repeats` times. Returns it with its number of frames.
fn vbr_mp3(repeats: usize) -> (Vec<u8>, usize) {
    let mut bytes = LOUD_MP3.to_vec();
    for _ in 0..repeats {
        bytes.extend_from_slice(TONE_MP3);
    }
    let frames = mp3_frames(&bytes).len();
    assert_eq!(frames, LOUD_MP3_FRAMES + repeats * TONE_MP3_FRAMES);
    (bytes, frames)
}

fn samples(sound: &ImportedSound) -> Vec<i16> {
    let (pairs, _) = sound.bytes[soundboard::HEADER_BYTES..].as_chunks::<2>();
    pairs.iter().map(|pair| i16::from_le_bytes(*pair)).collect()
}

/// The sound is canonical, and its length is that of `seconds` within one frame of 10 ms.
fn assert_canonical(sound: &ImportedSound, seconds: f64) {
    let canonical = soundboard::validate(&sound.bytes).unwrap();
    assert_eq!(canonical.duration_ms(), sound.duration_ms);
    let expected = seconds * f64::from(SAMPLE_RATE);
    assert!(
        (f64::from(canonical.samples) - expected).abs() <= 480.0,
        "{} samples for {seconds} s",
        canonical.samples
    );
    assert!(loudest_window_dbfs(&samples(sound)) <= LOUDNESS_LIMIT_DBFS + 1e-9);
}

#[test]
fn every_encoding_of_wav_is_imported() {
    for encoding in [
        Encoding::Unsigned8,
        Encoding::Integer16,
        Encoding::Integer24,
        Encoding::Integer32,
        Encoding::Float32,
    ] {
        let sound = import_sound(&wav(encoding, 1, 44_100, 22_050, 0.05)).unwrap();
        assert_canonical(&sound, 0.5);
        let level = loudest_window_dbfs(&samples(&sound));
        assert!((level - -29.0).abs() < 0.5, "{level} dBFS");
    }
}

#[test]
fn mono_and_stereo_become_one_channel() {
    for channels in [1, 2] {
        let sound =
            import_sound(&wav(Encoding::Integer16, channels, 48_000, 24_000, 0.05)).unwrap();
        assert_canonical(&sound, 0.5);
    }
    let mut data = Vec::new();
    for _ in 0..4_800 {
        data.extend_from_slice(&1_000i16.to_le_bytes());
        data.extend_from_slice(&3_000i16.to_le_bytes());
    }
    let sound = import_sound(&wav_with(1, 2, 48_000, 16, &data, data.len() as u32)).unwrap();
    assert!(
        samples(&sound)
            .iter()
            .all(|sample| (*sample - 2_000).abs() <= 1)
    );
}

#[test]
fn every_rate_of_the_range_is_converted_to_48_khz() {
    for rate in [8_000, 11_025, 22_050, 44_100, 48_000, 96_000, 192_000] {
        let frames = rate as usize * 3 / 2;
        let sound = import_sound(&wav(Encoding::Integer16, 2, rate, frames, 0.05)).unwrap();
        assert_canonical(&sound, 1.5);
        let level = loudest_window_dbfs(&samples(&sound));
        assert!((level - -29.0).abs() < 0.5, "{rate} Hz: {level} dBFS");
    }
}

#[test]
fn a_rate_that_the_pipeline_does_not_convert_is_converted_as_the_nearest() {
    for rate in [44_101, 8_001] {
        let sound = import_sound(&wav(Encoding::Integer16, 1, rate, rate as usize, 0.05)).unwrap();
        assert_canonical(&sound, 1.0);
    }
    let longest = wav(Encoding::Integer16, 1, 44_101, 441_010, 0.05);
    let sound = import_sound(&longest).unwrap();
    assert_eq!(
        soundboard::validate(&sound.bytes).unwrap().samples,
        MOST_SAMPLES
    );
    let longer = wav(Encoding::Integer16, 1, 44_101, 441_452, 0.05);
    assert_eq!(import_sound(&longer), Err(ImportError::TooLong));
    let exact = wav(Encoding::Integer16, 1, 44_100, 441_000, 0.05);
    let sound = import_sound(&exact).unwrap();
    assert_eq!(
        soundboard::validate(&sound.bytes).unwrap().samples,
        MOST_SAMPLES
    );
}

/// The fixture holds 40 frames of 1,152 samples: 46,080 samples at 44.1 kHz, exactly, and
/// 50,155 at 48 kHz, within one frame of 10 ms.
#[test]
fn an_mp3_is_imported() {
    assert_eq!(mp3_frames(TONE_MP3).len(), TONE_MP3_FRAMES);
    let decoded = decode(TONE_MP3).unwrap();
    assert_eq!(decoded.rate, 44_100);
    assert_eq!(decoded.mono.len(), 46_080);
    let sound = import_sound(TONE_MP3).unwrap();
    assert_canonical(&sound, 46_080.0 / 44_100.0);
}

fn id3(size: [u8; 4], body: usize) -> Vec<u8> {
    let mut bytes = b"ID3\x04\x00\x00".to_vec();
    bytes.extend_from_slice(&size);
    bytes.extend_from_slice(&vec![0u8; body]);
    bytes
}

#[test]
fn an_mp3_after_an_id3_tag_is_imported() {
    let mut bytes = id3([0, 0, 0x02, 0x2c], 300);
    bytes.extend_from_slice(TONE_MP3);
    let tagged = import_sound(&bytes).unwrap();
    assert_eq!(tagged, import_sound(TONE_MP3).unwrap());
}

#[test]
fn a_file_of_id3_tags_only_or_with_a_tag_past_its_end_is_refused() {
    let mut only = id3([0, 0, 0x02, 0x2c], 300);
    only.extend_from_slice(&id3([0, 0, 0, 20], 20));
    assert_eq!(import_sound(&only), Err(ImportError::Unsupported));
    assert_eq!(
        import_sound(&id3([0, 0, 0x02, 0x2d], 300)),
        Err(ImportError::Unsupported)
    );
    for size in [[0, 0, 0x7f, 0x7f], [0x7f; 4]] {
        let mut past = id3(size, 0);
        past.extend_from_slice(TONE_MP3);
        assert_eq!(import_sound(&past), Err(ImportError::Unsupported));
    }
    let mut not_synchsafe = id3([0, 0, 0x80, 0], 0);
    not_synchsafe.extend_from_slice(TONE_MP3);
    assert_eq!(import_sound(&not_synchsafe), Err(ImportError::Unsupported));
}

#[test]
fn an_mp3_with_an_id3v1_tag_at_its_end_is_imported() {
    let mut bytes = TONE_MP3.to_vec();
    let mut tag = b"TAG".to_vec();
    tag.extend_from_slice(&[b' '; 30]);
    tag.resize(128, 0);
    bytes.extend_from_slice(&tag);
    let tagged = import_sound(&bytes).unwrap();
    assert_eq!(tagged, import_sound(TONE_MP3).unwrap());
}

/// The MP3 reader estimates the length of a file without a Xing header from its first
/// frames. The import decodes every frame, so the length is that of the frames.
#[test]
fn a_variable_bitrate_mp3_is_imported_at_the_length_of_all_its_frames() {
    let (bytes, frames) = vbr_mp3(4);
    let decoded = decode(&bytes).unwrap();
    assert_eq!(decoded.mono.len(), frames * MP3_FRAME_SAMPLES);
    let sound = import_sound(&bytes).unwrap();
    assert_canonical(&sound, (frames * MP3_FRAME_SAMPLES) as f64 / 44_100.0);
}

#[test]
fn a_variable_bitrate_mp3_longer_than_10_seconds_is_refused() {
    let (bytes, frames) = vbr_mp3(10);
    assert!(frames * MP3_FRAME_SAMPLES > 441_000);
    assert_eq!(import_sound(&bytes), Err(ImportError::TooLong));
    let (fits, frames) = vbr_mp3(9);
    assert!(frames * MP3_FRAME_SAMPLES <= 441_000);
    assert_canonical(
        &import_sound(&fits).unwrap(),
        (frames * MP3_FRAME_SAMPLES) as f64 / 44_100.0,
    );
}

#[test]
fn a_sound_longer_than_10_seconds_is_refused() {
    let exact = wav(Encoding::Integer16, 1, 8_000, 80_000, 0.05);
    assert_canonical(&import_sound(&exact).unwrap(), 10.0);
    let longer = wav(Encoding::Integer16, 1, 8_000, 80_001, 0.05);
    let refused = import_sound(&longer);
    assert_eq!(refused, Err(ImportError::TooLong));
    assert_eq!(
        ImportError::TooLong.to_string(),
        "This sound is longer than 10 seconds."
    );
    let tenth_longer = wav(Encoding::Integer16, 1, 44_100, 441_441, 0.05);
    assert_eq!(import_sound(&tenth_longer), Err(ImportError::TooLong));
    let mut mp3 = Vec::new();
    while mp3.len() < 11 * TONE_MP3.len() {
        mp3.extend_from_slice(TONE_MP3);
    }
    assert_eq!(import_sound(&mp3), Err(ImportError::TooLong));
}

/// Seven seconds of 192 kHz stereo 32-bit float: 10,752,044 bytes, shorter than 10 s.
#[test]
fn a_file_larger_than_10_mib_is_refused() {
    let bytes = wav(Encoding::Float32, 2, 192_000, 7 * 192_000, 0.05);
    assert_eq!(bytes.len(), 10_752_044);
    let refused = import_sound(&bytes);
    assert_eq!(refused, Err(ImportError::TooLarge));
    assert_eq!(
        ImportError::TooLarge.to_string(),
        "This file is larger than 10 MB."
    );
    assert_eq!(
        import_sound(&vec![0u8; LARGEST_INPUT_BYTES + 1]),
        Err(ImportError::TooLarge)
    );
}

#[test]
fn an_empty_file_is_refused() {
    assert_eq!(import_sound(&[]), Err(ImportError::Unsupported));
    assert_eq!(
        ImportError::Unsupported.to_string(),
        "Only .wav and .mp3 files can be added."
    );
    let no_samples = wav(Encoding::Integer16, 1, 48_000, 0, 0.05);
    assert_eq!(import_sound(&no_samples), Err(ImportError::Unsupported));
}

#[test]
fn a_cut_wav_is_refused() {
    let whole = wav(Encoding::Integer16, 2, 44_100, 44_100, 0.05);
    for end in [44 + 4 * 22_050 + 3, 44 + 4 * 22_050, whole.len() - 1] {
        assert_eq!(import_sound(&whole[..end]), Err(ImportError::Unsupported));
    }
    for end in [0, 4, 12, 20, 30, 40, 43] {
        assert_eq!(import_sound(&whole[..end]), Err(ImportError::Unsupported));
    }
    assert!(import_sound(&whole).is_ok());
}

#[test]
fn an_mp3_that_ends_inside_a_frame_is_refused() {
    let frames = mp3_frames(TONE_MP3);
    let whole_frames: usize = frames[..20].iter().map(|frame| frame.len()).sum();
    let half = &TONE_MP3[..whole_frames + 7];
    assert_eq!(import_sound(half), Err(ImportError::Unsupported));
    assert_eq!(
        import_sound(&TONE_MP3[..TONE_MP3.len() - 1]),
        Err(ImportError::Unsupported)
    );
    assert_eq!(
        import_sound(&TONE_MP3[..100]),
        Err(ImportError::Unsupported)
    );
    let decoded = decode(&TONE_MP3[..whole_frames]).unwrap();
    assert_eq!(decoded.mono.len(), 20 * MP3_FRAME_SAMPLES);
}

/// The reader skips bytes that are not a frame; a frame whose header is damaged after the
/// first frame is a damaged file, as is a frame that does not decode.
#[test]
fn an_mp3_with_a_damaged_frame_is_refused() {
    let frames = mp3_frames(TONE_MP3);
    let tenth: usize = frames[..10].iter().map(|frame| frame.len()).sum();
    let mut header = TONE_MP3.to_vec();
    header[tenth] = 0;
    assert_eq!(import_sound(&header), Err(ImportError::Unsupported));
    let mut junk = TONE_MP3[..tenth].to_vec();
    junk.extend_from_slice(b"junk");
    junk.extend_from_slice(&TONE_MP3[tenth..]);
    assert_eq!(import_sound(&junk), Err(ImportError::Unsupported));
    let mut garbage = TONE_MP3.to_vec();
    garbage.extend_from_slice(&[0x55; 300]);
    assert_eq!(import_sound(&garbage), Err(ImportError::Unsupported));
}

#[test]
fn a_wav_that_states_more_data_than_it_holds_is_refused() {
    let whole = wav(Encoding::Integer16, 1, 48_000, 48_000, 0.05);
    let data = &whole[44..];
    for stated in [u32::MAX, u32::MAX - 36, 0x7fff_fff0, data.len() as u32 + 2] {
        let bytes = wav_with(1, 1, 48_000, 16, data, stated);
        assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    }
}

/// symphonia multiplies the channel count of `fmt ` without a check; the import refuses
/// the count before symphonia reads it.
#[test]
fn a_wav_with_a_channel_count_that_overflows_is_refused() {
    let data = vec![0u8; 1_000];
    let bytes = wav_with(1, 40_000, 48_000, 32, &data, 1_000);
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    for (channels, bits, rate) in [(3, 16, 48_000), (2, 12, 48_000), (2, 16, 400_000)] {
        let bytes = wav_with(1, channels, rate, bits, &data, 1_000);
        assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    }
}

fn list_chunk() -> Vec<u8> {
    let mut chunk = b"LIST".to_vec();
    chunk.extend_from_slice(&4u32.to_le_bytes());
    chunk.extend_from_slice(b"INFO");
    chunk
}

#[test]
fn a_wav_with_many_chunks_before_its_data_is_refused() {
    let tone = wav(Encoding::Integer16, 1, 48_000, 4_800, 0.05);
    let data = &tone[44..];
    let many = list_chunk().repeat(100_000);
    let bytes = wav_with_chunks(1, 1, 48_000, 16, &many, data, data.len() as u32);
    assert!(bytes.len() < LARGEST_INPUT_BYTES);
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    let most = list_chunk().repeat(MOST_WAVE_CHUNKS - 2);
    let bytes = wav_with_chunks(1, 1, 48_000, 16, &most, data, data.len() as u32);
    assert!(import_sound(&bytes).is_ok());
    let more = list_chunk().repeat(MOST_WAVE_CHUNKS - 1);
    let bytes = wav_with_chunks(1, 1, 48_000, 16, &more, data, data.len() as u32);
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
}

#[test]
fn a_wav_with_one_list_chunk_is_imported() {
    let tone = wav(Encoding::Integer16, 1, 48_000, 4_800, 0.05);
    let data = &tone[44..];
    let mut info = b"LIST".to_vec();
    info.extend_from_slice(&26u32.to_le_bytes());
    info.extend_from_slice(b"INFOISFT");
    info.extend_from_slice(&13u32.to_le_bytes());
    info.extend_from_slice(b"Tone maker 1\0\0");
    let bytes = wav_with_chunks(1, 1, 48_000, 16, &info, data, data.len() as u32);
    let sound = import_sound(&bytes).unwrap();
    assert_eq!(sound, import_sound(&tone).unwrap());
}

/// Two channels of +1.5 and -1.0 mix to +0.25: symphonia would clamp +1.5 to +1.0 before
/// the mix, and the sound would be silent.
#[test]
fn float_channels_are_mixed_before_any_clamp() {
    let bytes = float_wav(2, 48_000, (0..4_800).map(|_| vec![1.5, -1.0]));
    let sound = import_sound(&bytes).unwrap();
    assert_canonical(&sound, 0.1);
    let samples = samples(&sound);
    assert!(
        samples.iter().all(|sample| *sample > 1_000),
        "{:?}",
        &samples[..4]
    );
}

/// A float sound with a peak of 2.0 is scaled down as a whole and keeps the shape of its
/// wave: no flat tops.
#[test]
fn a_float_sound_above_full_scale_keeps_its_shape() {
    let wave = |frame: usize| (2.0 * std::f64::consts::PI * 440.0 * frame as f64 / 48_000.0).sin();
    let bytes = float_wav(
        1,
        48_000,
        (0..48_000).map(|frame| vec![(2.0 * wave(frame)) as f32]),
    );
    let samples = samples(&import_sound(&bytes).unwrap());
    let peak = f64::from(samples.iter().map(|sample| sample.abs()).max().unwrap());
    assert!(peak > 1_000.0, "{peak}");
    let at_peak = samples
        .iter()
        .filter(|sample| f64::from(sample.abs()) >= peak - 1.0)
        .count();
    assert!(
        at_peak < samples.len() / 20,
        "{at_peak} samples at the peak"
    );
    for (frame, sample) in samples.iter().enumerate() {
        let expected = peak * wave(frame);
        assert!(
            (f64::from(*sample) - expected).abs() <= 3.0,
            "sample {frame}: {sample} for {expected}"
        );
    }
}

#[test]
fn a_float_sound_that_is_not_a_number_is_refused() {
    for value in [f32::NAN, f32::INFINITY] {
        let bytes = float_wav(1, 48_000, (0..480).map(|_| vec![value]));
        assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    }
}

#[test]
fn the_content_decides_the_type_and_not_the_name() {
    let text = b"These words are a text file that a person named sound.mp3.\n".repeat(40);
    assert_eq!(import_sound(&text), Err(ImportError::Unsupported));
    let named_wav = TONE_MP3.to_vec();
    assert!(import_sound(&named_wav).is_ok());
    let wav_bytes = wav(Encoding::Integer16, 1, 48_000, 4_800, 0.05);
    assert!(import_sound(&wav_bytes).is_ok());
}

#[test]
fn other_encodings_channel_counts_and_rates_are_refused() {
    let data = vec![0u8; 1_000];
    let refused = [
        wav_with(6, 1, 8_000, 8, &data, 1_000),
        wav_with(7, 1, 8_000, 8, &data, 1_000),
        wav_with(3, 1, 8_000, 64, &data, 1_000),
        wav_with(1, 3, 48_000, 16, &data[..996], 996),
        wav_with(1, 1, 7_999, 16, &data, 1_000),
        wav_with(1, 1, 192_001, 16, &data, 1_000),
        wav_with(1, 0, 48_000, 16, &data, 1_000),
    ];
    for bytes in refused {
        assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    }
}

#[test]
fn a_loud_sound_is_scaled_down_to_the_limit() {
    let loud = wav(Encoding::Integer16, 1, 48_000, 48_000, 0.9);
    let sound = import_sound(&loud).unwrap();
    let level = loudest_window_dbfs(&samples(&sound));
    assert!(level <= LOUDNESS_LIMIT_DBFS, "{level} dBFS");
    assert!(level > LOUDNESS_LIMIT_DBFS - 0.01, "{level} dBFS");
    assert_canonical(&sound, 1.0);
}

#[test]
fn a_quiet_sound_is_kept_as_it_is() {
    let quiet = wav(Encoding::Integer16, 1, 48_000, 48_000, 0.1);
    let sound = import_sound(&quiet).unwrap();
    assert_eq!(sound.bytes, quiet);
    assert!(loudest_window_dbfs(&samples(&sound)) < LOUDNESS_LIMIT_DBFS);
}

#[test]
fn a_short_loud_burst_sets_the_level_of_the_whole_sound() {
    let mut values = vec![100i16; 96_000];
    for value in &mut values[40_000..44_800] {
        *value = 20_000;
    }
    let mut data = Vec::new();
    for value in &values {
        data.extend_from_slice(&value.to_le_bytes());
    }
    let sound = import_sound(&wav_with(1, 1, 48_000, 16, &data, data.len() as u32)).unwrap();
    let scaled = samples(&sound);
    assert!(loudest_window_dbfs(&scaled) <= LOUDNESS_LIMIT_DBFS);
    assert!((38..=45).contains(&scaled[0]), "{}", scaled[0]);
}

/// Damaged files end in an error or in a canonical sound, never in a panic.
#[test]
fn a_damaged_file_never_panics() {
    let wav_bytes = wav(Encoding::Integer24, 2, 22_050, 11_025, 0.5);
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for original in [wav_bytes.as_slice(), TONE_MP3] {
        for _ in 0..150 {
            let mut bytes = original.to_vec();
            for _ in 0..1 + next() % 8 {
                let at = (next() % bytes.len() as u64) as usize;
                bytes[at] = next() as u8;
            }
            let end = bytes.len() - (next() % bytes.len() as u64) as usize / 4;
            if let Ok(sound) = import_sound(&bytes[..end]) {
                soundboard::validate(&sound.bytes).unwrap();
            }
        }
        for at in (0..original.len()).step_by(97) {
            if let Ok(sound) = import_sound(&original[..at]) {
                soundboard::validate(&sound.bytes).unwrap();
            }
        }
    }
}

/// A WAV file of `chunks`, each with its header and a pad byte after an odd body, and the
/// RIFF size of all of them.
fn riff(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut body = b"WAVE".to_vec();
    for (id, chunk) in chunks {
        body.extend_from_slice(*id);
        body.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        body.extend_from_slice(chunk);
        if chunk.len() % 2 == 1 {
            body.push(0);
        }
    }
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&body);
    bytes
}

/// A `fmt ` chunk of the plain 16-byte form.
fn plain_format(tag: u16, channels: u16, rate: u32, bits: u16) -> Vec<u8> {
    let block = channels * bits / 8;
    let mut chunk = Vec::new();
    chunk.extend_from_slice(&tag.to_le_bytes());
    chunk.extend_from_slice(&channels.to_le_bytes());
    chunk.extend_from_slice(&rate.to_le_bytes());
    chunk.extend_from_slice(&(rate * u32::from(block)).to_le_bytes());
    chunk.extend_from_slice(&block.to_le_bytes());
    chunk.extend_from_slice(&bits.to_le_bytes());
    chunk
}

/// A `fmt ` chunk of the extensible form, 40 bytes, with the subformat whose first two bytes
/// are `subformat`.
fn extensible_format(subformat: u16, channels: u16, rate: u32, bits: u16, valid: u16) -> Vec<u8> {
    let mut chunk = plain_format(0xfffe, channels, rate, bits);
    chunk.extend_from_slice(&22u16.to_le_bytes());
    chunk.extend_from_slice(&valid.to_le_bytes());
    chunk.extend_from_slice(&3u32.to_le_bytes());
    chunk.extend_from_slice(&subformat.to_le_bytes());
    chunk.extend_from_slice(&[
        0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
    ]);
    chunk
}

/// The samples of a WAV file that [`wav`] wrote.
fn data_of(bytes: &[u8]) -> &[u8] {
    &bytes[44..]
}

/// symphonia reads a `fmt ` chunk of the extensible form as 40 bytes and leaves what follows
/// in the stream, where a hidden `data` header would be read as the next chunk. The import
/// gives symphonia a WAV of the checked chunks only: both files import as the sound of their
/// checked `data` chunk, never as the hidden samples.
#[test]
fn a_fmt_chunk_with_excess_bytes_imports_by_its_checked_chunks() {
    let tone = wav(Encoding::Integer16, 1, 48_000, 4_800, 0.05);
    let clean = import_sound(&tone).unwrap();
    let mut hidden = b"data".to_vec();
    hidden.extend_from_slice(&16u32.to_le_bytes());
    hidden.extend_from_slice(&[0xff, 0x7f].repeat(8));
    assert_eq!(hidden.len(), 24);
    let mut plain = plain_format(1, 1, 48_000, 16);
    plain.extend_from_slice(&(hidden.len() as u16).to_le_bytes());
    plain.extend_from_slice(&hidden);
    let mut extensible = extensible_format(1, 1, 48_000, 16, 16);
    extensible.extend_from_slice(&hidden);
    for format in [plain, extensible] {
        let bytes = riff(&[(b"fmt ", &format), (b"data", data_of(&tone))]);
        assert_eq!(import_sound(&bytes), Ok(clean.clone()));
    }
}

/// One `LIST` chunk of 300,000 empty subchunks never reaches symphonia: the reader gets the
/// rebuilt file of the `fmt ` and `data` chunks alone, the import takes less than two seconds
/// and gives the sound of the `data` chunk.
#[test]
fn a_list_chunk_of_many_subchunks_imports_quickly() {
    let tone = wav(Encoding::Integer16, 1, 48_000, 4_800, 0.05);
    let mut list = b"INFO".to_vec();
    for _ in 0..300_000 {
        list.extend_from_slice(b"ISFT");
        list.extend_from_slice(&0u32.to_le_bytes());
    }
    let format = plain_format(1, 1, 48_000, 16);
    let bytes = riff(&[
        (b"fmt ", &format),
        (b"LIST", &list),
        (b"data", data_of(&tone)),
    ]);
    assert!(bytes.len() < LARGEST_INPUT_BYTES);
    assert_eq!(reader_wave(&bytes), Ok(tone.clone()));
    let started = std::time::Instant::now();
    let sound = import_sound(&bytes);
    let took = started.elapsed();
    assert_eq!(sound, import_sound(&tone));
    assert!(took < std::time::Duration::from_secs(2), "{took:?}");
}

/// The extension size of an extensible or float `fmt ` chunk longer than 16 bytes must fit in
/// the chunk: 22 extension bytes in a 40-byte extensible chunk, not 23; a float chunk with
/// excess bytes and no extension size before them is refused too. Tag 1 ignores them.
#[test]
fn a_fmt_chunk_whose_extension_passes_the_chunk_is_refused() {
    let plain = wav(Encoding::Integer24, 2, 44_100, 4_410, 0.05);
    let mut format = extensible_format(1, 2, 44_100, 24, 24);
    assert_eq!(format.len(), 40);
    let bytes = riff(&[(b"fmt ", &format), (b"data", data_of(&plain))]);
    assert_eq!(import_sound(&bytes), import_sound(&plain));
    format[16..18].copy_from_slice(&23u16.to_le_bytes());
    let bytes = riff(&[(b"fmt ", &format), (b"data", data_of(&plain))]);
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    let float = wav(Encoding::Float32, 2, 44_100, 4_410, 0.05);
    for (tag, tone) in [(3, &float), (1, &plain)] {
        let bits = if tag == 3 { 32 } else { 24 };
        let mut hidden = plain_format(tag, 2, 44_100, bits);
        hidden.extend_from_slice(b"data");
        hidden.extend_from_slice(&4u32.to_le_bytes());
        let bytes = riff(&[(b"fmt ", &hidden), (b"data", data_of(tone))]);
        let expected = if tag == 3 {
            Err(ImportError::Unsupported)
        } else {
            let reference = import_sound(tone);
            assert!(reference.is_ok(), "{reference:?}");
            reference
        };
        assert_eq!(import_sound(&bytes), expected);
    }
}

/// A `fmt ` chunk of 18 bytes: the plain form of `tag` and the extension size `extension`.
fn format_of_18_bytes(tag: u16, bits: u16, extension: u16) -> Vec<u8> {
    let mut chunk = plain_format(tag, 1, 48_000, bits);
    chunk.extend_from_slice(&extension.to_le_bytes());
    chunk
}

/// WAVEFORMATEX ignores `cbSize` for `WAVE_FORMAT_PCM`: an 18-byte chunk of tag 1 with an
/// extension size of 5 imports as the same chunk with 0 and as the 16-byte form.
#[test]
fn a_plain_pcm_fmt_chunk_ignores_its_extension_size() {
    let tone = wav(Encoding::Integer16, 1, 48_000, 24_000, 0.05);
    let clean = import_sound(&tone).unwrap();
    assert_canonical(&clean, 0.5);
    for extension in [0, 5, u16::MAX] {
        let format = format_of_18_bytes(1, 16, extension);
        let bytes = riff(&[(b"fmt ", &format), (b"data", data_of(&tone))]);
        assert_eq!(
            import_sound(&bytes),
            Ok(clean.clone()),
            "cbSize {extension}"
        );
    }
}

/// A float chunk of 18 bytes holds its extension: an extension size of 1 is refused, 0 imports.
#[test]
fn a_float_fmt_chunk_whose_extension_size_passes_the_chunk_is_refused() {
    let tone = wav(Encoding::Float32, 1, 48_000, 4_800, 0.05);
    let format = format_of_18_bytes(3, 32, 0);
    let bytes = riff(&[(b"fmt ", &format), (b"data", data_of(&tone))]);
    assert_eq!(import_sound(&bytes), import_sound(&tone));
    assert!(import_sound(&tone).is_ok());
    let format = format_of_18_bytes(3, 32, 1);
    let bytes = riff(&[(b"fmt ", &format), (b"data", data_of(&tone))]);
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
}

#[test]
fn an_extensible_wav_of_integer_or_float_samples_is_imported() {
    let plain = wav(Encoding::Integer24, 2, 44_100, 22_050, 0.05);
    let extensible = extensible_format(1, 2, 44_100, 24, 24);
    let bytes = riff(&[(b"fmt ", &extensible), (b"data", data_of(&plain))]);
    let sound = import_sound(&bytes).unwrap();
    assert_canonical(&sound, 0.5);
    assert_eq!(sound, import_sound(&plain).unwrap());
    let float = wav(Encoding::Float32, 1, 48_000, 4_800, 0.05);
    let extensible = extensible_format(3, 1, 48_000, 32, 32);
    let bytes = riff(&[(b"fmt ", &extensible), (b"data", data_of(&float))]);
    assert_eq!(import_sound(&bytes), import_sound(&float));
}

#[test]
fn an_extensible_wav_of_another_subformat_or_fewer_valid_bits_is_refused() {
    let plain = wav(Encoding::Integer24, 2, 44_100, 4_410, 0.05);
    let mut other_guid = extensible_format(1, 2, 44_100, 24, 24);
    other_guid[39] ^= 1;
    for format in [
        extensible_format(2, 2, 44_100, 24, 24),
        extensible_format(6, 2, 44_100, 24, 24),
        extensible_format(1, 2, 44_100, 24, 20),
        extensible_format(3, 2, 44_100, 24, 24),
        other_guid,
        extensible_format(1, 2, 44_100, 24, 24)[..38].to_vec(),
    ] {
        let bytes = riff(&[(b"fmt ", &format), (b"data", data_of(&plain))]);
        assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    }
}

#[test]
fn a_second_fmt_chunk_is_refused() {
    let tone = wav(Encoding::Integer16, 1, 48_000, 4_800, 0.05);
    let format = plain_format(1, 1, 48_000, 16);
    let bytes = riff(&[
        (b"fmt ", &format),
        (b"fmt ", &format),
        (b"data", data_of(&tone)),
    ]);
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
}

#[test]
fn a_wav_with_a_part_of_a_sample_frame_is_refused() {
    let tone = wav(Encoding::Integer16, 1, 48_000, 4_800, 0.05);
    let format = plain_format(1, 1, 48_000, 16);
    let mut data = data_of(&tone).to_vec();
    data.push(0x10);
    let bytes = riff(&[(b"fmt ", &format), (b"data", &data)]);
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    let stereo = wav(Encoding::Integer24, 2, 48_000, 480, 0.05);
    let format = plain_format(1, 2, 48_000, 24);
    let bytes = riff(&[(b"fmt ", &format), (b"data", &data_of(&stereo)[..2_877])]);
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    let mut wrong_block = plain_format(1, 1, 48_000, 16);
    wrong_block[12] = 4;
    let bytes = riff(&[(b"fmt ", &wrong_block), (b"data", data_of(&tone))]);
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
}

#[test]
fn a_riff_size_past_the_end_of_the_file_is_refused() {
    let mut bytes = wav(Encoding::Integer16, 1, 48_000, 4_800, 0.05);
    assert!(import_sound(&bytes).is_ok());
    let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    bytes[4..8].copy_from_slice(&(riff_size + 2).to_le_bytes());
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
}

#[test]
fn a_wav_with_a_pad_byte_after_an_odd_chunk_is_imported() {
    let tone = wav(Encoding::Integer16, 1, 48_000, 4_800, 0.05);
    let format = plain_format(1, 1, 48_000, 16);
    let mut list = b"INFOISFT".to_vec();
    list.extend_from_slice(&5u32.to_le_bytes());
    list.extend_from_slice(b"Tone\0");
    assert_eq!(list.len() % 2, 1);
    let bytes = riff(&[
        (b"fmt ", &format),
        (b"LIST", &list),
        (b"data", data_of(&tone)),
    ]);
    assert_eq!(import_sound(&bytes), import_sound(&tone));
    let odd = wav(Encoding::Unsigned8, 1, 48_000, 4_801, 0.05);
    let format = plain_format(1, 1, 48_000, 8);
    let bytes = riff(&[(b"fmt ", &format), (b"data", data_of(&odd))]);
    assert_eq!(bytes.len(), odd.len() + 1);
    assert_canonical(&import_sound(&bytes).unwrap(), 4_801.0 / 48_000.0);
}

/// The main_data_begin field of a frame of the fixtures, which are MPEG-1 mono without CRC.
fn main_data_begin(frame: &[u8]) -> u16 {
    u16::from_be_bytes([frame[4], frame[5]]) >> 7
}

/// The reader drops the intact first frame when the header of the second is damaged and
/// starts at a later frame; the import refuses the file.
#[test]
fn an_mp3_whose_second_frame_header_is_damaged_is_refused() {
    let frames = mp3_frames(TONE_MP3);
    for (byte, value) in [(0, 0), (1, 0x0f), (2, 0xf0)] {
        let mut bytes = TONE_MP3.to_vec();
        bytes[frames[0].len() + byte] = value;
        assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    }
}

/// The first frame of the fixture refers to no earlier byte; the second refers to 5 bytes of
/// the first. A file that starts at the second frame is cut.
#[test]
fn an_mp3_whose_first_frame_refers_to_bytes_before_it_is_refused() {
    let frames = mp3_frames(TONE_MP3);
    assert_eq!(main_data_begin(frames[0]), 0);
    assert_eq!(main_data_begin(frames[1]), 5);
    assert_eq!(
        import_sound(&TONE_MP3[frames[0].len()..]),
        Err(ImportError::Unsupported)
    );
    assert!(import_sound(frames[0]).is_ok());
}

/// A Xing or Info frame of the 32 kbit/s fixture: its header, zero side information, and a
/// tag that states 40 frames.
fn info_frame(id: &[u8; 4]) -> Vec<u8> {
    let frames = mp3_frames(TONE_MP3);
    let mut frame = frames[0][..4].to_vec();
    frame.resize(21, 0);
    frame.extend_from_slice(id);
    frame.extend_from_slice(&1u32.to_be_bytes());
    frame.extend_from_slice(&40u32.to_be_bytes());
    frame.resize(frames[0].len(), 0);
    frame
}

#[test]
fn only_zero_bytes_and_one_description_frame_may_come_before_the_first_frame() {
    let plain = import_sound(TONE_MP3).unwrap();
    let with = |parts: &[&[u8]]| {
        let mut bytes = id3([0, 0, 0, 20], 20);
        for part in parts {
            bytes.extend_from_slice(part);
        }
        import_sound(&bytes)
    };
    let zeros = [0u8; 300];
    let (info, xing) = (info_frame(b"Info"), info_frame(b"Xing"));
    for parts in [
        vec![&zeros[..], TONE_MP3],
        vec![&info[..], TONE_MP3],
        vec![&xing[..], TONE_MP3],
        vec![&zeros[..], &info[..], &zeros[..], TONE_MP3],
    ] {
        assert_eq!(with(&parts), Ok(plain.clone()));
    }
    for parts in [
        vec![&b"junk"[..], TONE_MP3],
        vec![&[0, 0, 7][..], TONE_MP3],
        vec![&info[..], &info[..], TONE_MP3],
        vec![&[0xff, 0xfb, 0x10, 0xc4][..], TONE_MP3],
    ] {
        assert_eq!(with(&parts), Err(ImportError::Unsupported));
    }
}

/// The CRC-16 of MPEG audio, bit by bit over the message: polynomial 0x8005, initial value
/// 0xFFFF.
fn crc_by_bits(bytes: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for bit in bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |at| (byte >> at) & 1))
    {
        let top = (crc >> 15) as u8;
        crc <<= 1;
        if top ^ bit == 1 {
            crc ^= 0x8005;
        }
    }
    crc
}

/// The first frame of the fixture with its protection bit set and the CRC of its header and
/// side information after the header. The two bytes that the CRC takes come off the end of
/// the frame, which the first frame leaves to the bit reservoir of the second.
fn protected_frame() -> Vec<u8> {
    let first = mp3_frames(TONE_MP3)[0];
    let mut frame = first[..4].to_vec();
    frame[1] &= 0xfe;
    let mut covered = frame[2..4].to_vec();
    covered.extend_from_slice(&first[4..21]);
    frame.extend_from_slice(&crc_by_bits(&covered).to_be_bytes());
    frame.extend_from_slice(&first[4..first.len() - 2]);
    frame
}

#[test]
fn a_protected_frame_imports_only_with_its_crc() {
    assert_eq!(crc_by_bits(b"123456789"), 0xaee7);
    assert_eq!(mpeg_crc(&[b"1234", b"56789"]), 0xaee7);
    let frame = protected_frame();
    let unprotected = import_sound(mp3_frames(TONE_MP3)[0]).unwrap();
    assert_eq!(import_sound(&frame), Ok(unprotected));
    for bit in [0, 7, 8, 15] {
        let mut flipped = frame.clone();
        flipped[4 + bit / 8] ^= 1 << (bit % 8);
        assert_eq!(import_sound(&flipped), Err(ImportError::Unsupported));
    }
}

/// LAME writes the Info frame of a protected file with its CRC: the import compares it, as
/// it does for every frame that the reader returns.
#[test]
fn a_protected_info_frame_imports_only_with_its_crc() {
    let frames = mp3_frames(PROTECTED_MP3);
    assert!(frames.iter().all(|frame| frame[1] & 1 == 0));
    assert_eq!(&frames[0][21..25], b"Info");
    assert!(is_description(frames[0]));
    let decoded = decode(PROTECTED_MP3).unwrap();
    assert_eq!(decoded.mono.len(), (frames.len() - 1) * MP3_FRAME_SAMPLES);
    let sound = import_sound(PROTECTED_MP3).unwrap();
    assert_canonical(
        &sound,
        ((frames.len() - 1) * MP3_FRAME_SAMPLES) as f64 / 44_100.0,
    );
    for bit in [0, 9] {
        let mut flipped = PROTECTED_MP3.to_vec();
        flipped[4 + bit / 8] ^= 1 << (bit % 8);
        assert_eq!(import_sound(&flipped), Err(ImportError::Unsupported));
    }
}

fn id3v1(title: &[u8]) -> Vec<u8> {
    let mut tag = b"TAG".to_vec();
    tag.extend_from_slice(title);
    tag.resize(128, 0);
    tag
}

/// An APEv2 item: value size, flags, key, a zero byte and the value.
fn ape_item(key: &[u8], value: &[u8]) -> Vec<u8> {
    let mut item = (value.len() as u32).to_le_bytes().to_vec();
    item.extend_from_slice(&0u32.to_le_bytes());
    item.extend_from_slice(key);
    item.push(0);
    item.extend_from_slice(value);
    item
}

/// The header or footer of an APEv2 tag of version 2000.
fn ape_part(size: u32, count: u32, flags: u32) -> Vec<u8> {
    let mut part = b"APETAGEX".to_vec();
    for value in [2000, size, count, flags] {
        part.extend_from_slice(&value.to_le_bytes());
    }
    part.resize(32, 0);
    part
}

/// An APEv2 tag of `items` that states `count` of them, with a header when `header` is true.
fn ape_of(items: &[u8], count: u32, header: bool, footer_flags: u32) -> Vec<u8> {
    let size = (items.len() + 32) as u32;
    let mut tag = if header {
        ape_part(size, count, 0xa000_0000)
    } else {
        Vec::new()
    };
    tag.extend_from_slice(items);
    let has_header = if header { 0x8000_0000 } else { 0 };
    tag.extend_from_slice(&ape_part(size, count, has_header | footer_flags));
    tag
}

fn two_ape_items() -> Vec<u8> {
    [
        ape_item(b"Title", b"Tone"),
        ape_item(b"Artist", b"Generator"),
    ]
    .concat()
}

/// A well-formed APEv2 tag of two text items, with a header when `header` is true.
fn ape(header: bool) -> Vec<u8> {
    ape_of(&two_ape_items(), 2, header, 0)
}

#[test]
fn one_frame_with_an_id3v1_tag_is_imported() {
    let frame = mp3_frames(TONE_MP3)[0];
    let mut bytes = frame.to_vec();
    bytes.extend_from_slice(&id3v1(b"Tone"));
    assert!(import_sound(frame).is_ok());
    assert_eq!(import_sound(&bytes), import_sound(frame));
}

#[test]
fn an_mp3_with_an_apev2_tag_and_an_id3v1_tag_is_imported() {
    let plain = import_sound(TONE_MP3).unwrap();
    for tail in [
        ape(true),
        ape(false),
        [ape(true), id3v1(b"Tone")].concat(),
        [ape(false), id3v1(b"Tone")].concat(),
    ] {
        let bytes = [TONE_MP3, &tail].concat();
        assert_eq!(import_sound(&bytes), Ok(plain.clone()));
    }
}

#[test]
fn an_apev2_tag_larger_than_the_stream_is_refused() {
    let first = mp3_frames(TONE_MP3)[0];
    for (tail, footer_from_end) in [
        (ape(false), 32),
        ([ape(true), id3v1(b"Tone")].concat(), 160),
    ] {
        let mut bytes = [first, &tail].concat();
        let footer = bytes.len() - footer_from_end;
        bytes[footer + 12..footer + 16].copy_from_slice(&0x00ff_ffffu32.to_le_bytes());
        assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    }
    let mut no_header = [TONE_MP3, &ape(true)].concat();
    no_header[TONE_MP3.len()] = b'X';
    assert_eq!(import_sound(&no_header), Err(ImportError::Unsupported));
}

/// An empty APEv2 footer whose size reaches back over the last frame would cut that frame
/// from the stream. Only a well-formed tag is cut; any other APEv2 footer refuses the file.
#[test]
fn a_malformed_apev2_tag_is_refused() {
    let last = mp3_frames(TONE_MP3)[TONE_MP3_FRAMES - 1];
    let covering = ape_part(32 + last.len() as u32, 0, 0);
    let bytes = [TONE_MP3, &covering].concat();
    assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    let items = two_ape_items();
    let mut past_footer = items.clone();
    past_footer[ape_item(b"Title", b"Tone").len()..][..4].copy_from_slice(&10u32.to_le_bytes());
    let mut short_key = items.clone();
    short_key.extend_from_slice(&ape_item(b"K", b"v"));
    let mut control_key = items.clone();
    control_key.extend_from_slice(&ape_item(b"Ke\ny", b"v"));
    for (header, tag) in [false, true].into_iter().flat_map(|header| {
        [
            ape_of(&items, 2, header, 0x4000_0000),
            ape_of(&items, 2, header, 0x2000_0000),
            ape_of(&past_footer, 2, header, 0),
            ape_of(&items, 3, header, 0),
            ape_of(&items, 1, header, 0),
            ape_of(&short_key, 3, header, 0),
            ape_of(&control_key, 3, header, 0),
        ]
        .map(|tag| (header, tag))
    }) {
        for tail in [tag.clone(), [tag, id3v1(b"Tone")].concat()] {
            let bytes = [TONE_MP3, &tail].concat();
            assert_eq!(
                import_sound(&bytes),
                Err(ImportError::Unsupported),
                "header {header}"
            );
        }
    }
    let size = (items.len() + 32) as u32;
    for header in [
        ape_part(size, 2, 0x8000_0000),
        ape_part(size, 1, 0xa000_0000),
        ape_part(size + 1, 2, 0xa000_0000),
    ] {
        let tail = [&header[..], &items, &ape_part(size, 2, 0x8000_0000)].concat();
        let bytes = [TONE_MP3, &tail].concat();
        assert_eq!(import_sound(&bytes), Err(ImportError::Unsupported));
    }
}

#[test]
fn an_id3v1_tag_that_holds_a_frame_header_is_not_read() {
    let frames = mp3_frames(TONE_MP3);
    let bytes = [TONE_MP3, &id3v1(&frames[1][..100])].concat();
    assert_eq!(&bytes[TONE_MP3.len() + 3..][..2], &[0xff, 0xfb]);
    assert_eq!(import_sound(&bytes), import_sound(TONE_MP3));
    let one = [frames[0], &id3v1(&frames[1][..100])].concat();
    assert_eq!(import_sound(&one), import_sound(frames[0]));
}

/// Imports the files that `JUNTO_IMPORT_FILES` names, separated by commas, and prints what
/// came out: a check of real files made outside the tests.
#[test]
#[ignore]
fn the_files_named_by_the_environment_are_imported() {
    let Ok(paths) = std::env::var("JUNTO_IMPORT_FILES") else {
        return;
    };
    for path in paths.split(',') {
        let bytes = std::fs::read(path).unwrap();
        let sound = match import_sound(&bytes) {
            Ok(sound) => sound,
            Err(error) => {
                eprintln!("{path}: {} bytes in, refused: {error}", bytes.len());
                continue;
            }
        };
        let canonical = soundboard::validate(&sound.bytes).unwrap();
        let level = loudest_window_dbfs(&samples(&sound));
        eprintln!(
            "{path}: {} bytes in, {} bytes out, {} samples, {} ms, loudest 400 ms {level:.2} dBFS",
            bytes.len(),
            sound.bytes.len(),
            canonical.samples,
            sound.duration_ms
        );
        assert!(level <= LOUDNESS_LIMIT_DBFS);
    }
}
