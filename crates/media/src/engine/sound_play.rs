//! A sound of a soundboard that this device sends (ADR 0709). Its samples are added to the
//! frames of the microphone after the gate, in the pump, and never pass the processing or the
//! voice gate. The engine task decides whether a sound may be sent; the pump adds it frame by
//! frame and gives the same samples to a source of the playout mix, so that the person hears
//! what is sent, when it is sent. A close of the microphone for a mute or a block, and the
//! close of the engine, end the sound at once, before the engine task takes them.

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use livekit::webrtc::audio_frame::AudioFrame;

use crate::audio::playout::{Mixer, SourceHandle};
use crate::audio::{FRAME_SAMPLES, SAMPLE_RATE};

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
    /// The audio source did not take the frame with its last sample.
    Failed,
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
    /// The fences from outside the engine task, the number of them that the engine task has
    /// taken, and the reason of the last one. Nothing of a sound is added and no sound starts
    /// while the engine task has not taken every fence.
    fences: u64,
    fences_taken: u64,
    fence_end: Option<PlayEnd>,
    playing: Option<Playing>,
    /// The playout source of the running sound.
    heard: Option<SourceHandle>,
    /// The playout sources of sounds that were played out, so that the frames that wait in
    /// them are heard after the last one was sent. Each stays until it has played out.
    tails: Vec<SourceHandle>,
    /// The frames handed to the audio source, while a test records them.
    #[cfg(any(test, feature = "test-support"))]
    recorded: Option<Vec<Vec<i16>>>,
}

/// The sound that this device sends, shared by the engine task, the pump and the calls.
pub(crate) struct OwnPlay {
    mixer: Arc<Mixer>,
    /// Tells the engine task an end that a fence made.
    told: Box<dyn Fn(EndedPlay) + Send + Sync>,
    state: Mutex<State>,
    /// Runs before a start is installed and between the mix of a frame and its handoff.
    #[cfg(test)]
    step: Mutex<Option<StepHook>>,
}

#[cfg(test)]
type StepHook = Box<dyn Fn(&OwnPlay, Step) + Send + Sync>;

/// A step at which a test acts on a sound.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Start,
    Mixed,
    /// The frame and the end of its sound are decided, and the audio source has not taken
    /// the frame.
    Handing,
}

/// The part of a frame that the pump took from a sound: the frame before the sound was
/// added, the number of fences then, and the number of the sound when the frame held its
/// last sample.
pub(crate) struct Mixed {
    dry: Vec<i16>,
    fences: u64,
    last: Option<u64>,
}

impl OwnPlay {
    pub(crate) fn new(mixer: Arc<Mixer>, told: impl Fn(EndedPlay) + Send + Sync + 'static) -> Self {
        Self {
            mixer,
            told: Box::new(told),
            state: Mutex::default(),
            #[cfg(test)]
            step: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn at_step(&self, step: impl Fn(&OwnPlay, Step) + Send + Sync + 'static) {
        *self.step.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(step));
    }

    #[cfg(test)]
    pub(super) fn step(&self, step: Step) {
        let held = self.step.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(act) = held.as_ref() {
            act(self, step);
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets whether a sound may be added, and returns whether it could before.
    pub(crate) fn set_sendable(&self, sendable: bool) -> bool {
        std::mem::replace(&mut self.lock().sendable, sendable)
    }

    /// Ends the running sound at once, from any thread, for `end`: the microphone closed for
    /// a mute or a block, or the engine closes. The engine task is told the end. Until the
    /// engine task has taken the fence ([`OwnPlay::take_fences`]) nothing of a sound is added
    /// and no sound starts. Returns the number of fences.
    pub(crate) fn fence(&self, end: PlayEnd) -> u64 {
        let mut state = self.lock();
        self.fence_in(&mut state, end)
    }

    /// A fence of the engine task itself, for an end of the capture or of the published
    /// track: a play that was asked before it never starts. The engine task takes it at once,
    /// unless a fence from outside still waits to be taken.
    pub(crate) fn fence_own(&self, end: PlayEnd) {
        let mut state = self.lock();
        let taken = state.fences_taken == state.fences;
        let fences = self.fence_in(&mut state, end);
        if taken {
            state.fences_taken = fences;
        }
    }

    fn fence_in(&self, state: &mut State, end: PlayEnd) -> u64 {
        state.fences += 1;
        state.fence_end = Some(end);
        if let Some(running) = state.playing.take() {
            state.heard = None;
            (self.told)(EndedPlay {
                play: running.play,
                end,
            });
        }
        state.fences
    }

    /// The number of fences, for the controls that the engine task takes.
    pub(crate) fn fences(&self) -> u64 {
        self.lock().fences
    }

    /// The engine task holds controls that were read when the number of fences was `fences`.
    pub(crate) fn take_fences(&self, fences: u64) {
        let mut state = self.lock();
        state.fences_taken = state.fences_taken.max(fences);
    }

    /// The reason of a fence that the engine task has not taken.
    #[cfg(test)]
    pub(crate) fn fenced(&self) -> Option<PlayEnd> {
        let state = self.lock();
        (state.fences_taken < state.fences)
            .then_some(state.fence_end)
            .flatten()
    }

    /// Starts a sound in place of the running one, unless a fence that the engine task has
    /// not taken holds: the check and the start are one step. Returns the number of the one
    /// it replaced, or the reason of the fence.
    pub(crate) fn start(&self, play: u64, samples: Arc<[i16]>) -> Result<Option<u64>, PlayEnd> {
        let heard = self.mixer.add(1.0);
        #[cfg(test)]
        self.step(Step::Start);
        let mut state = self.lock();
        if state.fences_taken < state.fences {
            return Err(state.fence_end.unwrap_or(PlayEnd::Withdrawn));
        }
        let replaced = state.playing.take().map(|replaced| replaced.play);
        let before = state.heard.replace(heard);
        let mixer = self.mixer.clone();
        state.tails.retain(|tail| mixer.waiting(tail) > 0);
        if replaced.is_none() {
            state.tails.extend(before);
        }
        state.playing = Some(Playing {
            play,
            samples,
            at: 0,
        });
        Ok(replaced)
    }

    /// Ends the running sound, or only the sound `play` when one is named, and drops what of
    /// it waits in the playout mix. Returns the number of the sound that ended.
    pub(crate) fn clear(&self, play: Option<u64>) -> Option<u64> {
        let mut state = self.lock();
        let running = state.playing.as_ref()?.play;
        if play.is_some_and(|play| play != running) {
            return None;
        }
        state.playing = None;
        state.heard = None;
        Some(running)
    }

    /// Adds the next frame of the running sound to `frame`, saturated, while the sound may be
    /// sent, and gives the same samples to the playout mix on both channels. Returns what the
    /// pump needs to hand the frame over ([`OwnPlay::handoff`]), when a sound was added.
    pub(crate) fn mix_into(&self, frame: &mut [i16]) -> Option<Mixed> {
        let mut state = self.lock();
        let sendable = state.sendable && state.fences_taken == state.fences;
        let fences = state.fences;
        let State { playing, heard, .. } = &mut *state;
        let running = playing.as_mut().filter(|_| sendable)?;
        let dry = frame.to_vec();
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
            return Some(Mixed {
                dry,
                fences,
                last: None,
            });
        }
        let ended = running.play;
        *playing = None;
        if let Some(heard) = heard {
            heard.finish();
        }
        Some(Mixed {
            dry,
            fences,
            last: Some(ended),
        })
    }

    /// Hands the frame of the pump to the audio source after [`OwnPlay::mix_into`]: the result
    /// of the source, and the end of a sound that the frame ends. A fence after the mix takes
    /// the sound out of the frame: the frame goes without it, and a sound whose last sample it
    /// held ends by the fence. The choice of the frame and the start of the take of the source,
    /// in which the source of the call takes the frame (it buffers none), are one step under
    /// the lock of the sound: a fence that has returned keeps the sound out of the frame, and a
    /// fence that comes during the step waits for it, so the frame was taken before it.
    pub(super) async fn hand_over<S: super::FrameSink>(
        &self,
        mixed: Option<Mixed>,
        frame: Vec<i16>,
        sink: &S,
    ) -> (Result<(), String>, Option<EndedPlay>) {
        #[cfg(test)]
        self.step(Step::Mixed);
        let wet = frame_of(frame);
        let mixed = mixed.map(|Mixed { dry, fences, last }| (frame_of(dry), fences, last));
        let (wet, mixed) = (&wet, &mixed);
        let mut ended = None;
        let mut taking: Option<Taking<'_>> = None;
        let (ended_ref, taking_ref) = (&mut ended, &mut taking);
        let taken = std::future::poll_fn(move |cx| {
            if let Some(take) = taking_ref.as_mut() {
                return std::pin::Pin::as_mut(take).poll(cx);
            }
            let mut state = self.lock();
            let chosen = match mixed {
                None => wet,
                Some((_, fences, last)) if state.fences == *fences => {
                    *ended_ref = last.map(|play| EndedPlay {
                        play,
                        end: PlayEnd::PlayedOut,
                    });
                    wet
                }
                Some((dry, _, last)) => {
                    if last.is_some() && state.playing.is_none() {
                        state.heard = None;
                    }
                    let end = state.fence_end.unwrap_or(PlayEnd::Withdrawn);
                    *ended_ref = last.map(|play| EndedPlay { play, end });
                    dry
                }
            };
            #[cfg(any(test, feature = "test-support"))]
            if let Some(recorded) = &mut state.recorded {
                recorded.push(chosen.data.to_vec());
            }
            #[cfg(test)]
            self.step(Step::Handing);
            let take = taking_ref.insert(Box::pin(sink.take(chosen)));
            let polled = std::pin::Pin::as_mut(take).poll(cx);
            drop(state);
            polled
        })
        .await;
        (taken, ended)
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
}

/// The take of a frame by the audio source.
type Taking<'a> = std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

/// A frame of 10 ms of the microphone for the audio source.
fn frame_of(samples: Vec<i16>) -> AudioFrame<'static> {
    AudioFrame {
        data: samples.into(),
        sample_rate: SAMPLE_RATE,
        num_channels: 1,
        samples_per_channel: FRAME_SAMPLES as u32,
    }
}

#[cfg(test)]
#[path = "sound_play_tests.rs"]
mod tests;
