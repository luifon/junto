use super::*;

/// One second of a tone at 44.1 kHz, one channel, 32 kbit/s, written by ffmpeg from its sine
/// source, without tags.
const TONE_MP3: &[u8] = include_bytes!("../../tests/fixtures/tone.mp3");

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
    let block = channels * bits / 8;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(stated_data.saturating_add(36)).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&format.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(block)).to_le_bytes());
    bytes.extend_from_slice(&block.to_le_bytes());
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&stated_data.to_le_bytes());
    bytes.extend_from_slice(data);
    bytes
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

#[test]
fn an_mp3_is_imported() {
    let decoded = decode(TONE_MP3).unwrap();
    assert_eq!(decoded.rate, 44_100);
    let seconds = decoded.mono.len() as f64 / 44_100.0;
    assert!((1.0..1.1).contains(&seconds), "{seconds} s");
    let sound = import_sound(TONE_MP3).unwrap();
    assert_canonical(&sound, seconds);
}

#[test]
fn an_mp3_after_an_id3_tag_is_imported() {
    let tag_body = vec![0u8; 300];
    let mut bytes = b"ID3\x04\x00\x00".to_vec();
    bytes.extend_from_slice(&[0, 0, 0x02, 0x2c]);
    bytes.extend_from_slice(&tag_body);
    bytes.extend_from_slice(TONE_MP3);
    assert_eq!(import_sound(&bytes), import_sound(TONE_MP3));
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

#[test]
fn a_file_larger_than_10_mib_is_refused() {
    let data = vec![0u8; LARGEST_INPUT_BYTES];
    let bytes = wav_with(1, 1, 8_000, 8, &data, data.len() as u32);
    assert_eq!(import_sound(&bytes), Err(ImportError::TooLarge));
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
fn a_cut_wav_keeps_what_it_holds() {
    let whole = wav(Encoding::Integer16, 2, 44_100, 44_100, 0.05);
    let cut = &whole[..44 + 4 * 22_050 + 3];
    let sound = import_sound(cut).unwrap();
    assert_canonical(&sound, 0.5);
    for end in [0, 4, 12, 20, 30, 40, 43] {
        assert_eq!(import_sound(&whole[..end]), Err(ImportError::Unsupported));
    }
}

#[test]
fn a_cut_mp3_keeps_what_it_holds() {
    let half = &TONE_MP3[..TONE_MP3.len() / 2 + 7];
    let decoded = decode(half).unwrap();
    let seconds = decoded.mono.len() as f64 / 44_100.0;
    assert!((0.4..0.6).contains(&seconds), "{seconds} s");
    assert_canonical(&import_sound(half).unwrap(), seconds);
    assert_eq!(
        import_sound(&TONE_MP3[..100]),
        Err(ImportError::Unsupported)
    );
}

#[test]
fn a_wav_that_states_a_huge_data_length_keeps_what_it_holds() {
    let whole = wav(Encoding::Integer16, 1, 48_000, 48_000, 0.05);
    let data = &whole[44..];
    for stated in [u32::MAX, u32::MAX - 36, 0x7fff_fff0] {
        let bytes = wav_with(1, 1, 48_000, 16, data, stated);
        assert_canonical(&import_sound(&bytes).unwrap(), 1.0);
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
        let sound = import_sound(&bytes).unwrap();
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
