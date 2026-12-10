//! A sound of a soundboard that this device sends (ADR 0709). Its samples are added to the
//! frames of the microphone after the gate, in the pump, and never pass the processing or the
//! voice gate. The engine task decides whether a sound may be sent; the pump adds it frame by
//! frame and gives the same samples to a source of the playout mix, so that the person hears
//! what is sent, when it is sent.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::audio::FRAME_SAMPLES;
use crate::audio::playout::{Mixer, SourceHandle};

/// Why a sound of this device ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayEnd {
    /// Its last sample was sent.
    PlayedOut,
    /// The caller stopped it.
    Stopped,
    /// The caller started another sound.
    Replaced,
    /// The person closed the microphone.
    Muted,
    /// The microphone track is not published: it was withdrawn, the server or the media
    /// server blocks the microphone, or it was not published yet.
    Withdrawn,
    /// The capture stream of the microphone ended, or none runs.
    CaptureEnded,
}

/// The end of one sound: the number that [`super::Engine::start_sound_play`] gave it, and
/// why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndedPlay {
    pub play: u64,
    pub end: PlayEnd,
}

struct Playing {
    play: u64,
    samples: Arc<[i16]>,
    at: usize,
}

#[derive(Default)]
struct State {
    /// The person is not muted and the microphone track is published. The engine task sets
    /// it; without it nothing of a sound is added.
    sendable: bool,
    playing: Option<Playing>,
    /// The playout source of the last sound. It stays until the next sound, so that the
    /// frames that wait in it are heard after the last one was sent.
    heard: Option<SourceHandle>,
    /// The frames handed to the audio source, while a test records them.
    #[cfg(any(test, feature = "test-support"))]
    recorded: Option<Vec<Vec<i16>>>,
}

/// The sound that this device sends, shared by the engine task and the pump.
pub(crate) struct OwnPlay {
    mixer: Arc<Mixer>,
    state: Mutex<State>,
}

impl OwnPlay {
    pub(crate) fn new(mixer: Arc<Mixer>) -> Self {
        Self {
            mixer,
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set_sendable(&self, sendable: bool) {
        self.lock().sendable = sendable;
    }

    /// Starts a sound in place of the running one. Returns the number of the one it replaced.
    pub(crate) fn start(&self, play: u64, samples: Arc<[i16]>) -> Option<u64> {
        let heard = self.mixer.add(1.0);
        let mut state = self.lock();
        state.heard = Some(heard);
        state
            .playing
            .replace(Playing {
                play,
                samples,
                at: 0,
            })
            .map(|replaced| replaced.play)
    }

    /// Ends the running sound, or only the sound `play` when one is named. Returns the
    /// number of the sound that ended.
    pub(crate) fn clear(&self, play: Option<u64>) -> Option<u64> {
        let mut state = self.lock();
        let running = state.playing.as_ref()?.play;
        if play.is_some_and(|play| play != running) {
            return None;
        }
        state.playing = None;
        Some(running)
    }

    /// Adds the next frame of the running sound to `frame`, saturated, while the sound may be
    /// sent, and gives the same samples to the playout mix on both channels. Returns the number
    /// of the sound when this frame held its last sample.
    pub(crate) fn mix_into(&self, frame: &mut [i16]) -> Option<u64> {
        let mut state = self.lock();
        let sendable = state.sendable;
        let State { playing, heard, .. } = &mut *state;
        let running = playing.as_mut().filter(|_| sendable)?;
        let end = (running.at + FRAME_SAMPLES).min(running.samples.len());
        let part = running.samples.get(running.at..end).unwrap_or_default();
        let mut stereo = [0i16; FRAME_SAMPLES * 2];
        for (index, sample) in part.iter().enumerate() {
            if let Some(out) = frame.get_mut(index) {
                *out = out.saturating_add(*sample);
            }
            stereo[index * 2] = *sample;
            stereo[index * 2 + 1] = *sample;
        }
        if let Some(heard) = heard {
            heard.push(&stereo);
        }
        running.at = end;
        if end < running.samples.len() {
            return None;
        }
        let ended = running.play;
        *playing = None;
        Some(ended)
    }

    /// Keeps a copy of each frame that the pump hands to the audio source from now on.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn record(&self) {
        self.lock().recorded = Some(Vec::new());
    }

    /// The frames kept since [`OwnPlay::record`]; the recording goes on.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn recorded(&self) -> Vec<Vec<i16>> {
        self.lock()
            .recorded
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn handed(&self, frame: &[i16]) {
        if let Some(recorded) = &mut self.lock().recorded {
            recorded.push(frame.to_vec());
        }
    }
}

#[cfg(test)]
#[path = "sound_play_tests.rs"]
mod tests;
