//! The level of the microphone outside a call: the settings show it under the threshold of
//! voice activation (ADR 0733). Nothing is sent; the frames end at the meter.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use super::capture::{CaptureChain, CaptureLink};
use super::host::usable;
use super::processing::Processor;
use super::{AudioError, AudioHost, DeviceId, OpenStream, Processing, level};
use crate::engine::Levels;

/// How often the level is told to the window.
const LEVEL_PERIOD: Duration = Duration::from_millis(50);

/// An open input device whose level is written to `levels` until it is dropped.
pub struct InputTest {
    _stream: OpenStream,
    publisher: tokio::task::JoinHandle<()>,
}

impl InputTest {
    /// Opens the device. The call can wait for the sound system: it runs on a thread of the
    /// runtime, never on the thread of a window.
    pub fn open(
        host: &dyn AudioHost,
        device: Option<&DeviceId>,
        processing: Processing,
        levels: watch::Sender<Levels>,
        tell_strong_paused: impl Fn(bool) + Send + 'static,
        runtime: &tokio::runtime::Handle,
    ) -> Result<Self, AudioError> {
        let processor = Arc::new(Processor::new(processing));
        Self::with_processor(host, device, processor, levels, tell_strong_paused, runtime)
    }

    fn with_processor(
        host: &dyn AudioHost,
        device: Option<&DeviceId>,
        processor: Arc<Processor>,
        levels: watch::Sender<Levels>,
        tell_strong_paused: impl Fn(bool) + Send + 'static,
        runtime: &tokio::runtime::Handle,
    ) -> Result<Self, AudioError> {
        let link = Arc::new(CaptureLink::default());
        let (frames, taken) = mpsc::channel(1);
        drop(taken);
        let connected = host.devices().unwrap_or_default();
        let chosen = usable(device, &connected.inputs);
        let chain = CaptureChain::new(link.clone(), processor.clone(), frames);
        let stream = chain.open(host, chosen, Box::new(|_| {}))?;
        let publisher = runtime.spawn(async move {
            let mut every = tokio::time::interval(LEVEL_PERIOD);
            loop {
                every.tick().await;
                let input = level::meter(link.input.read());
                levels.send_if_modified(|held| {
                    let changed = held.input != input;
                    held.input = input;
                    changed
                });
                tell_strong_paused(processor.strong_noise_suppression_paused());
            }
        });
        Ok(Self {
            _stream: stream,
            publisher,
        })
    }
}

impl Drop for InputTest {
    fn drop(&mut self) {
        self.publisher.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::super::synthetic::SyntheticHost;
    use super::*;

    /// A microphone that does not keep up with strong noise suppression: the test tells the
    /// pause, and its end (ADR 0733).
    #[test]
    fn a_pause_of_strong_noise_suppression_is_told_by_the_level_test() {
        use super::super::processing::NoiseSuppression;
        let processor = Arc::new(Processor::with_model_file(
            Processing {
                noise_suppression: NoiseSuppression::Strong,
                ..Processing::OFF
            },
            super::super::denoise::model_in_tree(),
        ));
        processor.set_frame_time_for_test(Duration::from_millis(70));
        let (tell, mut told) = watch::channel(false);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let _test = InputTest::with_processor(
            &SyntheticHost::with_tone(440.0),
            None,
            processor.clone(),
            watch::Sender::new(Levels::default()),
            move |paused| {
                tell.send_if_modified(|held| std::mem::replace(held, paused) != paused);
            },
            runtime.handle(),
        )
        .unwrap();
        let mut wait = |paused: bool| {
            let told = told.wait_for(|told| *told == paused);
            runtime
                .block_on(async { tokio::time::timeout(Duration::from_secs(60), told).await })
                .unwrap()
                .unwrap();
        };
        wait(true);
        processor.set_frame_time_for_test(Duration::ZERO);
        processor.resume_strong_noise_suppression();
        wait(false);
    }
}
