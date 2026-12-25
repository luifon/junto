//! The capture of macOS: ScreenCaptureKit (ADR 0502, ADR 0736).
//!
//! A share uses two streams. The stream of the picture captures a screen or one window and
//! no sound. The stream of the sound has the configuration that the step 0 test ran: a
//! filter that selects the sound, 48 kHz stereo, the sound of this process excluded, and a
//! picture of 16 × 16 pixels that nobody reads. The two are apart, so the person chooses
//! the sound whatever the picture is.
//!
//! The functions that decide something are plain functions with tests: which application
//! is the client itself, which windows are listed, and how a sound buffer of the system
//! becomes interleaved samples. Ordinary tests capture no screen and cause no permission
//! question; the explicit native tier exercises the system calls (ADR 0913).

use super::life::Life;
use super::workers::{Workers, cleanup_completion, wait_for_start};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use livekit::webrtc::video_frame::VideoBuffer;
use livekit::webrtc::video_frame::native::NativeBuffer;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioStreamBasicDescription};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGDisplayCopyDisplayMode, CGDisplayMode, CGMainDisplayID, CGPreflightScreenCaptureAccess,
    CGRectMakeWithDictionaryRepresentation, CGRequestScreenCaptureAccess, kCGColorSpaceSRGB,
    kCGDisplayStreamYCbCrMatrix_ITU_R_601_4,
};
use objc2_core_media::{
    CMAudioFormatDescriptionGetStreamBasicDescription, CMBlockBuffer, CMSampleBuffer, CMTime,
};
use objc2_foundation::{NSArray, NSBundle, NSError, NSProcessInfo, NSString};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCRunningApplication, SCScreenshotManager, SCShareableContent,
    SCStream, SCStreamConfiguration, SCStreamDelegate, SCStreamFrameInfoContentRect,
    SCStreamFrameInfoContentScale, SCStreamFrameInfoScaleFactor, SCStreamOutput,
    SCStreamOutputType,
};
use tokio::sync::oneshot;

use super::area::{Area, Followed, Placed, SMALLEST_WINDOW, application_area};
use super::listing::{Bounds, Own, application_pictures, clients, shareable_applications};
use super::picture::PictureFrame;
use super::{
    ApplicationId, CaptureError, CaptureRequest, CaptureSink, CaptureStream, DisplaySource,
    Pending, PictureSource, ScreenAccess, ScreenCapture, ShareSources, SoundChoice, WindowSource,
};
use crate::audio::Format;

/// The pixel format of the pictures: two planes of brightness and colour in video range,
/// which the video encoders of the system take without a conversion (`420v`).
const PIXEL_FORMAT: u32 = u32::from_be_bytes(*b"420v");
/// The format of linear PCM in an audio description (`lpcm`).
const LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const FLAG_FLOAT: u32 = 1 << 0;
const FLAG_NOT_INTERLEAVED: u32 = 1 << 5;
/// The code with which the system ends a stream that the person stopped.
const USER_STOPPED: isize = -3817;
/// The code of a capture that the system does not allow.
const USER_DECLINED: isize = -3801;
/// How long the system has to answer a request for its lists and for the start of a
/// stream. Without an answer startup fails and supervised cleanup is requested.
const ANSWER_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
/// The time from one reading of the windows of a shared application to the next request.
const AREA_INTERVAL: Duration = Duration::from_millis(500);
/// The part of the settings of the system that holds the permission.
const SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// What the client is to the system: its process, its bundle and its name.
fn read_own() -> Own {
    let bundle_id = NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
        .unwrap_or_default();
    Own {
        process_id: std::process::id() as i32,
        bundle_id,
        name: NSProcessInfo::processInfo().processName().to_string(),
    }
}

/// A window as the system lists it, before the rule of the list is applied.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ListedWindow {
    pub id: u32,
    pub title: String,
    pub layer: isize,
    pub on_screen: bool,
    /// The place of the top left corner in points, in the coordinates of the screens.
    pub origin: (f64, f64),
    /// The size in points.
    pub size: (f64, f64),
    /// The pixels of one point on the screen that shows the window.
    pub scale: f64,
    pub application: Option<(ApplicationId, String)>,
}

impl ListedWindow {
    fn frame(&self) -> Bounds {
        Bounds {
            x: self.origin.0,
            y: self.origin.1,
            width: self.size.0,
            height: self.size.1,
        }
    }
}

/// The windows that a person can share: ordinary windows on a screen that belong to an
/// application, the client itself included, each with its frame in points.
pub(crate) fn shareable_windows(listed: Vec<ListedWindow>) -> Vec<(WindowSource, Bounds)> {
    listed
        .into_iter()
        .filter(|window| window.layer == 0 && window.on_screen)
        .filter(|window| window.size.0 >= SMALLEST_WINDOW && window.size.1 >= SMALLEST_WINDOW)
        .filter_map(|window| {
            let frame = window.frame();
            let (application, application_name) = window.application?;
            Some((
                WindowSource {
                    id: window.id,
                    title: window.title,
                    application,
                    application_name,
                    width: (window.size.0 * window.scale).round() as u32,
                    height: (window.size.1 * window.scale).round() as u32,
                },
                frame,
            ))
        })
        .collect()
}

/// The screen of a content filter.
#[derive(Debug, Clone, Copy)]
enum Screen {
    Id(u32),
    /// The first screen that the system lists, for a filter of sound only.
    First,
}

/// What a content filter of the system selects.
#[derive(Debug, Clone, Copy)]
enum Selection<'a> {
    /// One screen.
    Screen(Screen),
    /// One window, wherever it is.
    Window(u32),
    /// Every window of one application on one screen, also a window that opens later
    /// (ADR 0738). `sound`: the filter selects the sound of the application. The client
    /// itself has no such filter (ADR 0502).
    Application {
        screen: Screen,
        application: &'a ApplicationId,
        sound: bool,
    },
}

/// The format of the samples of a sound buffer, as its description states it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SoundDescription {
    pub format_id: u32,
    pub flags: u32,
    pub sample_rate: f64,
    pub channels: u32,
    pub bits: u32,
}

/// Writes the samples of a sound buffer of the system into `out` as interleaved values
/// from -1 to 1. `planes` holds the bytes of each buffer of the list: one buffer per
/// channel, or one buffer with every channel. Returns the format, or nothing for a form
/// that the capture does not read.
pub(crate) fn interleave(
    description: SoundDescription,
    planes: &[&[u8]],
    out: &mut Vec<f32>,
) -> Option<Format> {
    out.clear();
    let channels = usize::try_from(description.channels).ok()?;
    let sample_rate = description.sample_rate;
    if description.format_id != LINEAR_PCM
        || !(1..=8).contains(&channels)
        || !(8_000.0..=192_000.0).contains(&sample_rate)
    {
        return None;
    }
    let float = description.flags & FLAG_FLOAT != 0;
    let width = match (float, description.bits) {
        (true, 32) => 4,
        (false, 16) => 2,
        _ => return None,
    };
    let read = |bytes: &[u8]| -> f32 {
        match (float, bytes) {
            (true, [a, b, c, d]) => f32::from_ne_bytes([*a, *b, *c, *d]),
            (false, [a, b]) => f32::from(i16::from_ne_bytes([*a, *b])) / f32::from(i16::MAX),
            _ => 0.0,
        }
    };
    if description.flags & FLAG_NOT_INTERLEAVED != 0 {
        if planes.len() != channels {
            return None;
        }
        let frames = planes.iter().map(|plane| plane.len() / width).min()?;
        out.reserve(frames * channels);
        for frame in 0..frames {
            for plane in planes {
                out.push(read(&plane[frame * width..(frame + 1) * width]));
            }
        }
    } else {
        let [plane] = planes else {
            return None;
        };
        let samples = plane.len() / width / channels * channels;
        out.extend(plane.chunks_exact(width).take(samples).map(read));
    }
    Some(Format {
        sample_rate: sample_rate.round() as u32,
        channels: channels as u16,
    })
}

struct OutputIvars {
    sink: Arc<dyn CaptureSink>,
    /// The sink was told the end of the capture.
    ended: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    /// The stream shows one window. When the system tells that the window is gone, the
    /// share has ended.
    one_window: bool,
    /// The samples of one sound buffer, kept between the calls of one stream.
    samples: Mutex<Vec<f32>>,
    /// The stream of one window follows the size of the window.
    follow: Option<Arc<Follow>>,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements, and `Output` does not implement
    // `Drop`; `define_class!` manages the destruction of its ivars.
    #[unsafe(super(NSObject))]
    #[ivars = OutputIvars]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output_sample_buffer_of_type(
            &self,
            stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if self.ivars().ended.load(Ordering::Relaxed) {
                return;
            }
            // A panic cannot unwind into ScreenCaptureKit; after one the share ends
            // (ADR 0757).
            crate::callback::stop_panic(
                "share sample",
                || self.end_after_a_panic(),
                || {
                    if kind == SCStreamOutputType::Screen {
                        self.picture(stream, sample);
                    } else if kind == SCStreamOutputType::Audio {
                        self.sound(sample);
                    }
                },
            );
        }
    }

    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        fn stream_did_stop_with_error(&self, _stream: &SCStream, error: &NSError) {
            crate::callback::stop_panic(
                "share stop",
                || self.end_after_a_panic(),
                || {
                    self.ivars().closed.store(true, Ordering::Release);
                    let reason = match error.code() {
                        USER_STOPPED => CaptureError::SourceGone,
                        USER_DECLINED => CaptureError::NotAllowed,
                        _ => CaptureError::Failed(error.localizedDescription().to_string()),
                    };
                    if !self.ivars().ended.swap(true, Ordering::Relaxed) {
                        self.ivars().sink.ended(reason);
                    }
                },
            );
        }

        // The system tells this when every window of the stream was closed (macOS 15.2
        // and later). The stream itself goes on; the share of a window does not.
        #[unsafe(method(streamDidBecomeInactive:))]
        fn stream_did_become_inactive(&self, _stream: &SCStream) {
            crate::callback::stop_panic(
                "share inactive",
                || self.end_after_a_panic(),
                || {
                    if self.ivars().one_window && !self.ivars().ended.swap(true, Ordering::Relaxed)
                    {
                        self.ivars().sink.ended(CaptureError::SourceGone);
                    }
                },
            );
        }
    }
);

impl Output {
    fn end_after_a_panic(&self) {
        crate::callback::after_a_panic("share end", || {
            if !self.ivars().ended.swap(true, Ordering::Relaxed) {
                self.ivars()
                    .sink
                    .ended(CaptureError::Failed("the share callback panicked".into()));
            }
        });
    }

    fn new(
        sink: Arc<dyn CaptureSink>,
        ended: Arc<AtomicBool>,
        closed: Arc<AtomicBool>,
        follow: Option<Arc<Follow>>,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputIvars {
            sink,
            ended,
            closed,
            one_window: follow.is_some(),
            samples: Mutex::new(Vec::new()),
            follow,
        });
        // SAFETY: the ivars are set, and `NSObject` is initialized with `init`.
        unsafe { msg_send![super(this), init] }
    }

    fn picture(&self, stream: &SCStream, sample: &CMSampleBuffer) {
        if let Some(follow) = &self.ivars().follow {
            // SAFETY: the system passes a valid sample buffer for the time of this call.
            if let Some(size) = unsafe { window_size(sample) } {
                follow.window_size(stream, size);
            }
        }
        // A sample without a picture tells that the screen did not change.
        // SAFETY: the sample buffer is valid for the time of this call, and the method
        // returns a retained reference to its image buffer.
        let Some(image) = (unsafe { sample.image_buffer() }) else {
            return;
        };
        let image: NonNull<c_void> = CFRetained::into_raw(image).cast();
        // SAFETY: the pointer is a pixel buffer with one reference that this call gives
        // away: the call library takes its own reference and releases the given one.
        let buffer = unsafe { NativeBuffer::from_cv_pixel_buffer(image.as_ptr()) };
        let buffer: Arc<dyn VideoBuffer> = Arc::new(buffer);
        self.ivars().sink.picture(buffer);
    }

    fn sound(&self, sample: &CMSampleBuffer) {
        let Ok(mut samples) = self.ivars().samples.lock() else {
            return;
        };
        // SAFETY: the sample buffer is valid for the time of this call.
        let format = unsafe { read_sound(sample, &mut samples) };
        if let Some(format) = format {
            self.ivars().sink.sound(&samples, format);
        }
    }
}

/// The picture of a sample buffer of a screenshot, at most `bound` pixels.
///
/// # Safety
///
/// `sample` is a valid sample buffer.
unsafe fn picture_of(
    sample: &CMSampleBuffer,
    bound: (u32, u32),
) -> Result<PictureFrame, CaptureError> {
    // SAFETY: the method returns a retained reference to the image buffer of the sample.
    let Some(image) = (unsafe { sample.image_buffer() }) else {
        return Err(CaptureError::Failed(
            "the screenshot has no picture".to_owned(),
        ));
    };
    let image: NonNull<c_void> = CFRetained::into_raw(image).cast();
    // SAFETY: the pointer is a pixel buffer with one reference that this call gives away:
    // the call library takes its own reference and releases the given one.
    let buffer = unsafe { NativeBuffer::from_cv_pixel_buffer(image.as_ptr()) };
    super::picture::convert(&buffer, bound)
        .ok_or_else(|| CaptureError::Failed("the screenshot has no picture".to_owned()))
}

/// Whether this macOS has the screenshot of ScreenCaptureKit (macOS 14 and later).
fn screenshots_available() -> bool {
    objc2::runtime::AnyClass::get(c"SCScreenshotManager").is_some()
}

/// Reads the samples of a sound buffer of the system.
///
/// # Safety
///
/// `sample` is a valid sample buffer.
unsafe fn read_sound(sample: &CMSampleBuffer, out: &mut Vec<f32>) -> Option<Format> {
    // SAFETY: the description belongs to the sample buffer, and the pointer into it is
    // read while the retained description lives.
    let description = unsafe {
        let description = sample.format_description()?;
        let basic: *const AudioStreamBasicDescription =
            CMAudioFormatDescriptionGetStreamBasicDescription(&description);
        let basic = basic.as_ref()?;
        SoundDescription {
            format_id: basic.mFormatID,
            flags: basic.mFormatFlags,
            sample_rate: basic.mSampleRate,
            channels: basic.mChannelsPerFrame,
            bits: basic.mBitsPerChannel,
        }
    };
    // The list of buffers has one entry per channel, so its size is asked for first.
    let mut needed = 0usize;
    // SAFETY: without a list, the call only writes the size that a list needs.
    let status = unsafe {
        sample.audio_buffer_list_with_retained_block_buffer(
            &mut needed,
            ptr::null_mut(),
            0,
            None,
            None,
            0,
            ptr::null_mut(),
        )
    };
    let header = std::mem::size_of::<AudioBufferList>();
    if status != 0 || needed < header || needed > header + 64 * std::mem::size_of::<AudioBuffer>() {
        return None;
    }
    // Words of eight bytes give the list the alignment of its pointers.
    let mut storage = vec![0u64; needed.div_ceil(8)];
    let list: *mut AudioBufferList = storage.as_mut_ptr().cast();
    let mut block: *mut CMBlockBuffer = ptr::null_mut();
    // SAFETY: `list` points to `needed` writable bytes with the alignment of the list, and
    // `block` receives a retained block buffer that holds the samples.
    let status = unsafe {
        sample.audio_buffer_list_with_retained_block_buffer(
            ptr::null_mut(),
            list,
            needed,
            None,
            None,
            0,
            &mut block,
        )
    };
    // SAFETY: a block buffer that the call returned is retained once for the caller. It
    // is released when `held` is dropped, after the last read of the samples.
    let held = NonNull::new(block).map(|block| unsafe { CFRetained::from_raw(block) });
    if status != 0 {
        return None;
    }
    // SAFETY: the call filled the list: `mNumberBuffers` entries follow its header inside
    // the `needed` bytes, and each entry points to `mDataByteSize` bytes that the block
    // buffer keeps alive.
    let format = unsafe {
        let count = (*list).mNumberBuffers as usize;
        let fits = header + count.saturating_sub(1) * std::mem::size_of::<AudioBuffer>() <= needed;
        if !fits {
            return None;
        }
        let buffers = std::slice::from_raw_parts((*list).mBuffers.as_ptr(), count);
        let planes: Vec<&[u8]> = buffers
            .iter()
            .filter(|buffer| !buffer.mData.is_null())
            .map(|buffer| {
                std::slice::from_raw_parts(buffer.mData.cast::<u8>(), buffer.mDataByteSize as usize)
            })
            .collect();
        interleave(description, &planes, out)
    };
    drop(held);
    format
}

/// The source rectangle of the system for an area: points from the top left corner of the
/// screen of the filter.
fn source_rect(area: &Area) -> CGRect {
    CGRect::new(
        CGPoint::new(area.rect.x, area.rect.y),
        CGSize::new(area.rect.width, area.rect.height),
    )
}

/// The configuration of the picture stream of a share at this size in pixels. `area` is the
/// part of the screen that a share of an application shows; without it the stream shows
/// everything that its filter selects.
fn picture_configuration(
    size: (u32, u32),
    area: Option<&Area>,
    frame_rate: u32,
) -> Retained<SCStreamConfiguration> {
    // SAFETY: the configuration is new and used on this thread; the setters take plain
    // values, and the colour setters retain their values.
    unsafe {
        let configuration = SCStreamConfiguration::new();
        configuration.setWidth(size.0 as usize);
        configuration.setHeight(size.1 as usize);
        configuration.setScalesToFit(true);
        configuration.setPixelFormat(PIXEL_FORMAT);
        configure_color(&configuration);
        configuration.setShowsCursor(true);
        if let Some(area) = area {
            configuration.setSourceRect(source_rect(area));
        }
        configuration.setMinimumFrameInterval(CMTime::new(1, frame_rate.clamp(1, 120) as i32));
        configuration
    }
}

/// The size in pixels of the window that a picture of a stream shows, from the frame
/// information of ScreenCaptureKit: the rectangle of the content in points, divided by the
/// scale that fitted the content into the frame, times the scale factor of the display.
///
/// # Safety
///
/// `sample` is a valid sample buffer.
unsafe fn window_size(sample: &CMSampleBuffer) -> Option<(u32, u32)> {
    // SAFETY: the sample buffer is valid; without creating one, the call returns the array of
    // the attachments of the sample, retained, or nothing.
    let attachments = unsafe { sample.sample_attachments_array(false) }?;
    if attachments.count() < 1 {
        return None;
    }
    // SAFETY: index 0 lies inside the array, whose values are Core Foundation objects; the
    // array, held until the end of this function, keeps the value alive.
    let info = unsafe { attachments.value_at_index(0).cast::<CFType>().as_ref() }?
        .downcast_ref::<CFDictionary>()?;
    let value = |key: &NSString| {
        // SAFETY: the key is a string of Foundation, which is the same object as a string of
        // Core Foundation; the value is a Core Foundation object that the dictionary keeps
        // alive while the array is held.
        unsafe {
            info.value((key as *const NSString).cast())
                .cast::<CFType>()
                .as_ref()
        }
    };
    // SAFETY: the keys are constant strings of the framework.
    let (rect_key, content_scale_key, scale_factor_key) = unsafe {
        (
            SCStreamFrameInfoContentRect,
            SCStreamFrameInfoContentScale,
            SCStreamFrameInfoScaleFactor,
        )
    };
    let rect = value(rect_key)?.downcast_ref::<CFDictionary>()?;
    let mut content = CGRect::default();
    // SAFETY: the dictionary and the rectangle are valid for the call, which writes the
    // rectangle.
    if !unsafe { CGRectMakeWithDictionaryRepresentation(Some(rect), &mut content) } {
        return None;
    }
    let content_scale = value(content_scale_key)?
        .downcast_ref::<CFNumber>()?
        .as_f64()?;
    let scale_factor = value(scale_factor_key)?
        .downcast_ref::<CFNumber>()?
        .as_f64()?;
    let pixels = |points: f64| (points / content_scale * scale_factor).round();
    let (width, height) = (pixels(content.size.width), pixels(content.size.height));
    (content_scale > 0.0
        && width >= 1.0
        && height >= 1.0
        && width.is_finite()
        && height.is_finite())
    .then_some((width as u32, height as u32))
}

/// The stream of one shared window follows the size of the window (ADR 0737). When a picture
/// shows the window at another size than the configuration of the stream was made for, the
/// stream is given a configuration of the new size, within the resolution of the share. One
/// update runs at a time; a picture that arrives after it compares its size again.
struct Follow {
    resolution: super::Resolution,
    frame_rate: u32,
    state: Arc<Mutex<Followed<(u32, u32)>>>,
}

/// Two sizes of a window that differ by at most one pixel in each direction are one size:
/// the frame information is in points, and the conversion rounds.
fn same_size(one: &(u32, u32), other: &(u32, u32)) -> bool {
    one.0.abs_diff(other.0) <= 1 && one.1.abs_diff(other.1) <= 1
}

impl Follow {
    fn new(source: (u32, u32), resolution: super::Resolution, frame_rate: u32) -> Self {
        Self {
            resolution,
            frame_rate,
            state: Arc::new(Mutex::new(Followed::new(source, same_size))),
        }
    }

    /// A picture of `stream` shows the window at this size.
    fn window_size(&self, stream: &SCStream, size: (u32, u32)) {
        if !(self.state.lock()).is_ok_and(|mut state| state.seen(&size)) {
            return;
        }
        let size = self.resolution.fit(size.0, size.1);
        let configuration = picture_configuration(size, None, self.frame_rate);
        update_stream(stream, &configuration, self.state.clone());
    }
}

/// Gives a running stream another configuration. The answer of the system ends the update
/// that `state` holds.
fn update_stream<T: Clone + 'static>(
    stream: &SCStream,
    configuration: &SCStreamConfiguration,
    state: Arc<Mutex<Followed<T>>>,
) {
    let handler = RcBlock::new(move |error: *mut NSError| {
        // A panic cannot unwind into the system that calls the block (ADR 0757).
        crate::callback::stop_panic(
            "share size update",
            || (),
            || {
                // SAFETY: the system passes a valid error or null.
                let error = unsafe { error.as_ref() };
                if let Some(error) = error {
                    tracing::warn!(
                        error = %error.localizedDescription(),
                        "the stream of a share did not take the new size"
                    );
                }
                if let Ok(mut state) = state.lock() {
                    state.updated(error.is_none());
                }
            },
        )
    });
    // SAFETY: the stream and the configuration are valid objects for the time of this
    // call; the system copies the block and calls it once on a queue of its own, and the
    // block owns what it uses.
    unsafe { stream.updateConfiguration_completionHandler(configuration, Some(&handler)) };
}

/// The stream of a share of an application follows the area of the windows of the
/// application on its screen (ADR 0738). The system tells no change of the windows of
/// another application, so the capture worker reads its lists again.
struct AreaFollow {
    application: ApplicationId,
    display: u32,
    resolution: super::Resolution,
    frame_rate: u32,
    state: Arc<Mutex<Followed<Area>>>,
    reading: Option<oneshot::Receiver<Result<Content, CaptureError>>>,
    next: Instant,
}

impl AreaFollow {
    fn new(
        picture: &Picture,
        application: ApplicationId,
        request: &CaptureRequest,
    ) -> Option<Self> {
        let (display, area) = picture.area?;
        Some(Self {
            application,
            display,
            resolution: request.quality.resolution,
            frame_rate: request.quality.frame_rate,
            state: Arc::new(Mutex::new(Followed::new(area, |one, other| one == other))),
            reading: None,
            next: Instant::now() + AREA_INTERVAL,
        })
    }

    /// Asks for the lists when it is time, and updates the stream when the answer shows the
    /// windows at another place. Never waits.
    fn turn(&mut self, stream: &SCStream) {
        let Some(reading) = &mut self.reading else {
            if Instant::now() >= self.next {
                self.reading = Some(content());
            }
            return;
        };
        let answer = match reading.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => None,
            Ok(answer) => answer.ok(),
        };
        self.reading = None;
        self.next = Instant::now() + AREA_INTERVAL;
        // Without a window on the screen the stream keeps its area.
        let Some(area) = answer.and_then(|content| {
            let listed = content.listed();
            listed.area(&self.application, self.display)
        }) else {
            return;
        };
        if !(self.state.lock()).is_ok_and(|mut state| state.seen(&area)) {
            return;
        }
        let size = self.resolution.fit(area.pixels.0, area.pixels.1);
        let configuration = picture_configuration(size, Some(&area), self.frame_rate);
        update_stream(stream, &configuration, self.state.clone());
    }
}

/// One stream of the system with the object that takes its output.
struct Stream {
    life: Arc<Life>,
    stream: Retained<SCStream>,
    output: Retained<Output>,
    kind: SCStreamOutputType,
    pending: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
}

impl Stream {
    fn new(
        filter: &SCContentFilter,
        configuration: &SCStreamConfiguration,
        kind: SCStreamOutputType,
        sink: Arc<dyn CaptureSink>,
        ended: Arc<AtomicBool>,
        follow: Option<Arc<Follow>>,
        life: Arc<Life>,
    ) -> Result<Self, CaptureError> {
        let output = Output::new(sink, ended, Arc::new(AtomicBool::new(false)), follow);
        // SAFETY: the filter and the configuration are valid objects. The stream keeps no
        // strong reference to its delegate; `Stream` holds the object for as long as the
        // stream lives.
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                filter,
                configuration,
                Some(ProtocolObject::from_ref(&*output)),
            )
        };
        // SAFETY: the output object implements the protocol, and without a queue the
        // system calls it on a queue of its own.
        let added = unsafe {
            stream.addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                kind,
                None,
            )
        };
        added.map_err(|error| CaptureError::Failed(error.localizedDescription().to_string()))?;
        Ok(Self {
            life,
            stream,
            output,
            kind,
            pending: Arc::new(AtomicBool::new(false)),
            started: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Starts the stream. The answer of the system arrives on the returned channel.
    fn start(&self) -> oneshot::Receiver<Result<(), CaptureError>> {
        self.pending.store(true, Ordering::Release);
        let pending = self.pending.clone();
        let running = self.started.clone();
        let (started, result) = oneshot::channel();
        let started = Mutex::new(Some(started));
        let stream = Shared(self.stream.clone());
        let sink = self.output.ivars().sink.clone();
        let handler = RcBlock::new(move |error: *mut NSError| {
            // A panic cannot unwind into the system that calls the block (ADR 0757).
            crate::callback::stop_panic(
                "share completion",
                || (),
                || {
                    // SAFETY: the system passes a valid error or null.
                    let outcome = match unsafe { error.as_ref() } {
                        None => Ok(()),
                        Some(error) if error.code() == USER_DECLINED => {
                            Err(CaptureError::NotAllowed)
                        }
                        Some(error) => Err(CaptureError::Failed(
                            error.localizedDescription().to_string(),
                        )),
                    };
                    let succeeded = outcome.is_ok();
                    running.store(succeeded, Ordering::Release);
                    pending.store(false, Ordering::Release);
                    let waited_for = started
                        .lock()
                        .ok()
                        .and_then(|mut started| started.take())
                        .is_some_and(|started| started.send(outcome).is_ok());
                    if !waited_for && succeeded {
                        // Nobody waits for this start any more: the share was stopped while the
                        // system prepared the stream. A stop that was asked for before the start
                        // had completed may not have ended it, so it is asked for again.
                        // SAFETY: the stream is a valid object that this block keeps alive.
                        let life = Arc::new(Life::default());
                        let (mut cleanup, _) = Workers::new(life.clone());
                        cleanup.report_failures_to(sink.clone());
                        let stream = Shared(stream.0.clone());
                        let _ = cleanup.spawn("macos-share-late-stop", move || {
                            autoreleasepool(|_| {
                                stream.stop(&life);
                                drop(stream);
                            })
                        });
                    }
                },
            )
        });
        // SAFETY: the system copies the block and calls it once on a queue of its own;
        // the block owns what it uses.
        unsafe {
            self.stream
                .startCaptureWithCompletionHandler(Some(&handler))
        };
        result
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.output.ivars().ended.store(true, Ordering::Release);
        // SAFETY: this capture worker owns the stream and its registered output.
        unsafe {
            let output = ProtocolObject::from_ref(&*self.output);
            if let Err(error) = self.stream.removeStreamOutput_type_error(output, self.kind) {
                self.life.cleanup_failed(CaptureError::StopFailed(format!(
                    "ScreenCaptureKit output removal: {}",
                    error.localizedDescription()
                )));
            }
        }
        if self.pending.load(Ordering::Acquire)
            || (self.started.load(Ordering::Acquire)
                && !self.output.ivars().closed.load(Ordering::Acquire))
        {
            stop_stream(&self.stream, &self.life);
        }
    }
}

fn stop_stream(stream: &SCStream, life: &Arc<Life>) {
    let (completed, answer) = cleanup_completion(life.clone());
    let handler = RcBlock::new(move |error: *mut NSError| {
        crate::callback::stop_panic(
            "share stop completion",
            || (),
            || {
                // SAFETY: ScreenCaptureKit passes a valid error or null during this callback.
                let result = unsafe { error.as_ref() }.map_or(Ok(()), |error| {
                    Err(CaptureError::StopFailed(format!(
                        "ScreenCaptureKit stop: {}",
                        error.localizedDescription()
                    )))
                });
                completed(result);
            },
        );
    });
    // SAFETY: the framework copies the completion block, which owns its sender.
    unsafe {
        stream.stopCaptureWithCompletionHandler(Some(&handler));
    }
    match answer.recv_timeout(Duration::from_secs(1)) {
        Ok(()) => {}
        Err(error) => life.cleanup_failed(CaptureError::StopFailed(format!(
            "ScreenCaptureKit stop did not complete: {error}"
        ))),
    }
}

/// A stream that the block of a completion handler holds.
struct Shared(Retained<SCStream>);
impl Shared {
    fn stop(&self, life: &Arc<Life>) {
        stop_stream(&self.0, life);
    }
}

// SAFETY: a stream of ScreenCaptureKit takes its calls on any thread.
unsafe impl Send for Shared {}

/// The streams of one share.
struct Streams {
    picture: Stream,
    sound: Option<Stream>,
    area: Option<AreaFollow>,
}

/// The content of the picture of a share.
struct Picture {
    filter: Retained<SCContentFilter>,
    /// The size of the source in pixels.
    size: (u32, u32),
    /// The screen of a share of an application and the part of it that the share shows.
    area: Option<(u32, Area)>,
}

/// A screen of the lists of the system.
struct ListedDisplay {
    source: DisplaySource,
    frame: Bounds,
    /// The pixels of one point.
    scale: f64,
}

/// The lists of the system, read into plain values.
struct Listed {
    displays: Vec<ListedDisplay>,
    windows: Vec<ListedWindow>,
    applications: Vec<(ApplicationId, String)>,
}

impl Listed {
    /// The part of the screen `display` that holds the windows of an application.
    fn area(&self, application: &ApplicationId, display: u32) -> Option<Area> {
        let display = (self.displays.iter()).find(|listed| listed.source.id == display)?;
        let windows: Vec<Placed> = self
            .windows
            .iter()
            .filter(|window| (window.application.as_ref()).is_some_and(|(id, _)| id == application))
            .map(|window| Placed {
                level: window.layer,
                on_screen: window.on_screen,
                frame: window.frame(),
            })
            .collect();
        application_area(&windows, &display.frame, display.scale)
    }
}

/// What the system lists, read on the queue on which the system gave it.
struct Content {
    content: Retained<SCShareableContent>,
}

// SAFETY: the content is an immutable list that the system gave to this process. It is
// read on one thread at a time.
unsafe impl Send for Content {}

/// Asks the system for what can be shared. Without the permission the system answers with
/// an error and shows its question to the person.
fn content() -> oneshot::Receiver<Result<Content, CaptureError>> {
    let (listed, result) = oneshot::channel();
    let listed = Mutex::new(Some(listed));
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // A panic cannot unwind into the system that calls the block (ADR 0757).
            crate::callback::stop_panic(
                "share completion",
                || (),
                || {
                    // SAFETY: the system passes a valid content or null, and a valid error or null.
                    let outcome = unsafe {
                        match (Retained::retain(content), error.as_ref()) {
                            (Some(content), _) => Ok(Content { content }),
                            (None, Some(error)) if error.code() == USER_DECLINED => {
                                Err(CaptureError::NotAllowed)
                            }
                            (None, Some(error)) => Err(CaptureError::Failed(
                                error.localizedDescription().to_string(),
                            )),
                            (None, None) => Err(CaptureError::Failed("no content".to_owned())),
                        }
                    };
                    if let Ok(mut listed) = listed.lock()
                        && let Some(listed) = listed.take()
                    {
                        let _ = listed.send(outcome);
                    }
                },
            )
        },
    );
    // SAFETY: the system copies the block and calls it once on a queue of its own; the
    // block owns what it uses.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true, true, &handler,
        );
    }
    result
}

/// Waits for an answer of the system, for a bounded time.
async fn answer<T>(waiting: oneshot::Receiver<T>) -> Result<T, CaptureError> {
    match tokio::time::timeout(ANSWER_LIMIT, waiting).await {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(_)) | Err(_) => Err(CaptureError::Failed("no answer of the system".to_owned())),
    }
}

/// The size of a screen in pixels, and the pixels of one of its points.
fn display_pixels(display: &SCDisplay) -> ((u32, u32), f64) {
    // SAFETY: the display is a valid object of the list of the system.
    let (id, points) = unsafe { (display.displayID(), display.width().max(1) as f64) };
    let mode = CGDisplayCopyDisplayMode(id);
    let (width, height) = (
        CGDisplayMode::pixel_width(mode.as_deref()),
        CGDisplayMode::pixel_height(mode.as_deref()),
    );
    if width == 0 || height == 0 {
        // SAFETY: as above.
        let size = unsafe {
            (
                display.width().max(1) as u32,
                display.height().max(1) as u32,
            )
        };
        return (size, 1.0);
    }
    ((width as u32, height as u32), width as f64 / points)
}

fn application_of(application: &SCRunningApplication) -> (ApplicationId, String) {
    // SAFETY: the application is a valid object of the list of the system.
    unsafe {
        (
            ApplicationId {
                process_id: application.processID(),
                bundle_id: application.bundleIdentifier().to_string(),
            },
            application.applicationName().to_string(),
        )
    }
}

impl Content {
    fn listed(&self) -> Listed {
        // SAFETY: the content and the objects of its lists are valid, and the calls read
        // values that do not change.
        let (displays, listed, applications) = unsafe {
            let displays = self.content.displays();
            let scales: Vec<_> = displays
                .iter()
                .map(|display| (display.frame(), display_pixels(&display).1))
                .collect();
            let listed = self
                .content
                .windows()
                .iter()
                .map(|window| {
                    let frame = window.frame();
                    let centre = (
                        frame.origin.x + frame.size.width / 2.0,
                        frame.origin.y + frame.size.height / 2.0,
                    );
                    // The screen that holds the middle of the window gives its scale.
                    let scale = scales
                        .iter()
                        .find(|(screen, _)| {
                            centre.0 >= screen.origin.x
                                && centre.0 < screen.origin.x + screen.size.width
                                && centre.1 >= screen.origin.y
                                && centre.1 < screen.origin.y + screen.size.height
                        })
                        .or(scales.first())
                        .map_or(1.0, |(_, scale)| *scale);
                    ListedWindow {
                        id: window.windowID(),
                        title: window
                            .title()
                            .map(|title| title.to_string())
                            .unwrap_or_default(),
                        layer: window.windowLayer(),
                        on_screen: window.isOnScreen(),
                        origin: (frame.origin.x, frame.origin.y),
                        size: (frame.size.width, frame.size.height),
                        scale,
                        application: window
                            .owningApplication()
                            .map(|application| application_of(&application)),
                    }
                })
                .collect();
            let applications: Vec<_> = self
                .content
                .applications()
                .iter()
                .map(|application| application_of(&application))
                .collect();
            let displays: Vec<ListedDisplay> = displays
                .iter()
                .zip(&scales)
                .map(|(display, (frame, scale))| {
                    let ((width, height), _) = display_pixels(&display);
                    let source = DisplaySource {
                        id: display.displayID(),
                        width,
                        height,
                    };
                    let frame = Bounds {
                        x: frame.origin.x,
                        y: frame.origin.y,
                        width: frame.size.width,
                        height: frame.size.height,
                    };
                    ListedDisplay {
                        source,
                        frame,
                        scale: *scale,
                    }
                })
                .collect();
            (displays, listed, applications)
        };
        Listed {
            displays,
            windows: listed,
            applications,
        }
    }

    fn sources(&self, own: &Own) -> ShareSources {
        let lists = self.listed();
        let windows = shareable_windows(lists.windows.clone());
        let displays: Vec<(DisplaySource, Bounds)> = lists
            .displays
            .iter()
            .map(|display| (display.source.clone(), display.frame))
            .collect();
        let mut application_pictures = application_pictures(&windows, &displays);
        for picture in &mut application_pictures {
            if let Some(area) = lists.area(&picture.application, picture.display) {
                (picture.width, picture.height) = area.pixels;
            }
        }
        let listed: Vec<WindowSource> = windows.iter().map(|(window, _)| window.clone()).collect();
        ShareSources {
            clients: clients(&listed, own),
            portal: Vec::new(),
            system_sound: true,
            started_the_client: Vec::new(),
            creators_unknown: false,
            application_capture: true,
            application_pictures,
            displays: displays.into_iter().map(|(display, _)| display).collect(),
            windows: windows.into_iter().map(|(window, _)| window).collect(),
            applications: shareable_applications(lists.applications, own),
        }
    }

    /// The filter of the picture of a share, its size, and the part of the screen that a
    /// share of an application shows.
    fn picture_filter(&self, picture: PictureSource, own: &Own) -> Result<Picture, CaptureError> {
        let whole = |(filter, size)| Picture {
            filter,
            size,
            area: None,
        };
        match picture {
            PictureSource::Portal(_) | PictureSource::Tab => Err(CaptureError::Unsupported),
            PictureSource::Display(id) => self
                .filter(Selection::Screen(Screen::Id(id)), own)
                .map(whole),
            PictureSource::Window(id) => self.filter(Selection::Window(id), own).map(whole),
            PictureSource::Application(process_id) => {
                let sources = self.sources(own);
                let listed = sources
                    .application_pictures
                    .iter()
                    .find(|listed| listed.application.process_id == process_id)
                    .ok_or(CaptureError::SourceGone)?;
                let area = (self.listed())
                    .area(&listed.application, listed.display)
                    .ok_or(CaptureError::SourceGone)?;
                let (filter, _) = self.filter(
                    Selection::Application {
                        screen: Screen::Id(listed.display),
                        application: &listed.application,
                        sound: false,
                    },
                    own,
                )?;
                Ok(Picture {
                    filter,
                    size: area.pixels,
                    area: Some((listed.display, area)),
                })
            }
        }
    }

    /// Makes a content filter of the system, and gives the size of what it selects in
    /// pixels. Every filter of a picture and of a sound is made here.
    fn filter(
        &self,
        selection: Selection<'_>,
        own: &Own,
    ) -> Result<(Retained<SCContentFilter>, (u32, u32)), CaptureError> {
        let listed_window = match selection {
            Selection::Window(id) => Some(
                self.sources(own)
                    .windows
                    .into_iter()
                    .find(|window| window.id == id)
                    .ok_or(CaptureError::SourceGone)?,
            ),
            Selection::Screen(_) | Selection::Application { .. } => None,
        };
        // SAFETY: the content and the objects of its lists are valid. The filter is made on
        // this thread.
        unsafe {
            let displays = self.content.displays();
            let display_of = |screen: Screen| {
                match screen {
                    Screen::Id(id) => displays.iter().find(|display| display.displayID() == id),
                    Screen::First => displays.iter().next(),
                }
                .ok_or(CaptureError::SourceGone)
            };
            match (selection, listed_window) {
                (Selection::Screen(screen), _) => {
                    let display = display_of(screen)?;
                    let filter = SCContentFilter::initWithDisplay_excludingWindows(
                        SCContentFilter::alloc(),
                        &display,
                        &NSArray::new(),
                    );
                    Ok((filter, display_pixels(&display).0))
                }
                (Selection::Window(id), Some(listed)) => {
                    let window = self
                        .content
                        .windows()
                        .iter()
                        .find(|window| window.windowID() == id)
                        .ok_or(CaptureError::SourceGone)?;
                    // The window server of this process is in use before a filter of one
                    // window is made; a process that never asked it stops in that call.
                    let _ = CGMainDisplayID();
                    let filter = SCContentFilter::initWithDesktopIndependentWindow(
                        SCContentFilter::alloc(),
                        &window,
                    );
                    Ok((filter, (listed.width, listed.height)))
                }
                (Selection::Window(_), None) => Err(CaptureError::SourceGone),
                (
                    Selection::Application {
                        screen,
                        application: wanted,
                        sound,
                    },
                    _,
                ) => {
                    let display = display_of(screen)?;
                    let application = self
                        .content
                        .applications()
                        .iter()
                        .find(|application| {
                            let (id, name) = application_of(application);
                            id == *wanted && !(sound && own.is(id.process_id, &id.bundle_id, &name))
                        })
                        .ok_or(CaptureError::SourceGone)?;
                    let filter =
                        SCContentFilter::initWithDisplay_includingApplications_exceptingWindows(
                            SCContentFilter::alloc(),
                            &display,
                            &NSArray::from_slice(&[&*application]),
                            &NSArray::new(),
                        );
                    Ok((filter, display_pixels(&display).0))
                }
            }
        }
    }

    /// Asks the system for one picture of a screen or a window, at most `bound` pixels
    /// (`SCScreenshotManager`, macOS 14 and later). The answer arrives on a queue of the
    /// system.
    fn screenshot(
        &self,
        picture: PictureSource,
        bound: (u32, u32),
        own: &Own,
    ) -> Result<oneshot::Receiver<Result<PictureFrame, CaptureError>>, CaptureError> {
        let Picture { filter, size, area } = self.picture_filter(picture, own)?;
        let (width, height) = super::picture::fit(size, bound);
        let (taken, result) = oneshot::channel();
        let taken = Mutex::new(Some(taken));
        let handler = RcBlock::new(move |sample: *mut CMSampleBuffer, error: *mut NSError| {
            // SAFETY: the system passes a valid sample buffer or null, and a valid error or
            // null, for the time of this call.
            let outcome = unsafe {
                match (sample.as_ref(), error.as_ref()) {
                    (Some(sample), _) => picture_of(sample, bound),
                    (None, Some(error)) if error.code() == USER_DECLINED => {
                        Err(CaptureError::NotAllowed)
                    }
                    (None, Some(error)) => Err(CaptureError::Failed(
                        error.localizedDescription().to_string(),
                    )),
                    (None, None) => Err(CaptureError::Failed("no picture".to_owned())),
                }
            };
            if let Ok(mut taken) = taken.lock()
                && let Some(taken) = taken.take()
            {
                let _ = taken.send(outcome);
            }
        });
        // SAFETY: the filter and the configuration are valid objects of this thread; the
        // system copies the block and calls it once on a queue of its own, and the block
        // owns what it uses.
        unsafe {
            let configuration = SCStreamConfiguration::new();
            configuration.setWidth(width as usize);
            configuration.setHeight(height as usize);
            configuration.setScalesToFit(true);
            configuration.setPixelFormat(PIXEL_FORMAT);
            configure_color(&configuration);
            configuration.setShowsCursor(false);
            if let Some((_, area)) = &area {
                configuration.setSourceRect(source_rect(area));
            }
            SCScreenshotManager::captureSampleBufferWithFilter_configuration_completionHandler(
                &filter,
                &configuration,
                Some(&*handler),
            );
        }
        Ok(result)
    }

    fn streams(
        &self,
        request: &CaptureRequest,
        sink: &Arc<dyn CaptureSink>,
        own: &Own,
        life: Arc<Life>,
    ) -> Result<(Streams, (u32, u32)), CaptureError> {
        let ended = Arc::new(AtomicBool::new(false));
        life.on_stop({
            let ended = ended.clone();
            move || ended.store(true, Ordering::Release)
        });
        let content = self.picture_filter(request.picture, own)?;
        let source = content.size;
        let area = match request.picture {
            PictureSource::Application(_) => self
                .sources(own)
                .application_of(request.picture)
                .and_then(|(application, _)| {
                    AreaFollow::new(&content, application.clone(), request)
                }),
            _ => None,
        };
        let sound_filter = match &request.sound {
            SoundChoice::None | SoundChoice::Tab => None,
            SoundChoice::System => Some(self.filter(Selection::Screen(Screen::First), own)?.0),
            SoundChoice::Application(wanted) => Some(
                self.filter(
                    Selection::Application {
                        screen: Screen::First,
                        application: wanted,
                        sound: true,
                    },
                    own,
                )?
                .0,
            ),
        };
        // SAFETY: the content and the objects of its lists are valid. Each filter and each
        // configuration is made and used on this thread.
        unsafe {
            let (width, height) = request.quality.resolution.fit(source.0, source.1);
            let configuration = picture_configuration(
                (width, height),
                content.area.as_ref().map(|(_, area)| area),
                request.quality.frame_rate,
            );
            // The stream of one window follows the size of the window (ADR 0737).
            let follow = matches!(request.picture, PictureSource::Window(_)).then(|| {
                Arc::new(Follow::new(
                    source,
                    request.quality.resolution,
                    request.quality.frame_rate,
                ))
            });
            let picture = Stream::new(
                &content.filter,
                &configuration,
                SCStreamOutputType::Screen,
                sink.clone(),
                ended.clone(),
                follow,
                life.clone(),
            )?;

            let sound = match sound_filter {
                None => None,
                Some(filter) => {
                    // The configuration that the step 0 test ran (ADR 0502).
                    let configuration = SCStreamConfiguration::new();
                    configuration.setWidth(16);
                    configuration.setHeight(16);
                    configuration.setMinimumFrameInterval(CMTime::new(1, 1));
                    configuration.setCapturesAudio(true);
                    configuration.setSampleRate(48_000);
                    configuration.setChannelCount(2);
                    configuration.setExcludesCurrentProcessAudio(true);
                    Some(Stream::new(
                        &filter,
                        &configuration,
                        SCStreamOutputType::Audio,
                        sink.clone(),
                        ended,
                        None,
                        life.clone(),
                    )?)
                }
            };
            Ok((
                Streams {
                    picture,
                    sound,
                    area,
                },
                (width, height),
            ))
        }
    }
}

/// The capture of the system.
pub struct SystemCapture {
    own: Own,
}

impl Default for SystemCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemCapture {
    pub fn new() -> Self {
        Self { own: read_own() }
    }
}

impl ScreenCapture for SystemCapture {
    fn access(&self) -> ScreenAccess {
        if CGPreflightScreenCaptureAccess() {
            ScreenAccess::Allowed
        } else {
            ScreenAccess::NotAllowed
        }
    }

    fn request_access(&self) {
        let _ = CGRequestScreenCaptureAccess();
    }

    fn open_settings(&self) {
        if let Err(error) = std::process::Command::new("open").arg(SETTINGS_URL).spawn() {
            tracing::warn!(%error, "the settings of the system were not opened");
        }
    }

    fn sources(&self) -> Pending<Result<ShareSources, CaptureError>> {
        let own = self.own.clone();
        let allowed = self.access() == ScreenAccess::Allowed;
        Box::pin(async move {
            // The list is not asked for without the permission: the question of the
            // system appears only when the person asks for it (ADR 0736).
            if !allowed {
                return Err(CaptureError::NotAllowed);
            }
            let content = answer(content()).await??;
            Ok(content.sources(&own))
        })
    }

    /// ScreenCaptureKit captures all system sound on every supported version. The answer
    /// needs no permission.
    fn system_sound(&self) -> Pending<bool> {
        Box::pin(async { true })
    }

    fn preview(
        &self,
        source: PictureSource,
        bound: (u32, u32),
    ) -> Pending<Result<PictureFrame, CaptureError>> {
        let own = self.own.clone();
        let allowed = self.access() == ScreenAccess::Allowed;
        Box::pin(async move {
            if !allowed {
                return Err(CaptureError::NotAllowed);
            }
            if !screenshots_available() {
                return Err(CaptureError::Unsupported);
            }
            let content = answer(content()).await??;
            let taken = content.screenshot(source, bound, &own)?;
            drop(content);
            answer(taken).await?
        })
    }

    fn start(
        &self,
        request: CaptureRequest,
        sink: Arc<dyn CaptureSink>,
    ) -> Pending<Result<CaptureStream, CaptureError>> {
        let own = self.own.clone();
        let allowed = self.access() == ScreenAccess::Allowed;
        Box::pin(async move {
            if !allowed {
                return Err(CaptureError::NotAllowed);
            }
            let content = answer(content()).await??;
            let shows_the_client = content.sources(&own).shows_the_client(request.picture);
            let life = Arc::new(Life::default());
            let (mut workers, stopped) = Workers::new(life.clone());
            workers.report_failures_to(sink.clone());
            let (ready, first) = oneshot::channel();
            workers.spawn("macos-share-capture", move || {
                autoreleasepool(|_| {
                    let started = (|| {
                        let (streams, size) =
                            content.streams(&request, &sink, &own, life.clone())?;
                        drop(content);
                        let mut starting = vec![streams.picture.start()];
                        if let Some(sound) = &streams.sound {
                            starting.push(sound.start());
                        }
                        let deadline = Instant::now() + Duration::from_secs(10);
                        let mut failure = None;
                        for started in starting {
                            if let Err(error) = wait_for_start(started, deadline) {
                                failure.get_or_insert(error);
                            }
                        }
                        if let Some(error) = failure {
                            return Err(error);
                        }
                        Ok::<_, CaptureError>((streams, size))
                    })();
                    match started {
                        Err(error) => {
                            let _ = ready.send(Err(error));
                        }
                        Ok((mut streams, size)) => {
                            if ready.send(Ok(size)).is_ok() {
                                while !life.stopped() {
                                    if let Some(area) = &mut streams.area {
                                        // The lists that a turn reads are released with it.
                                        autoreleasepool(|_| area.turn(&streams.picture.stream));
                                    }
                                    std::thread::park_timeout(Duration::from_millis(100));
                                }
                            }
                            drop(streams);
                        }
                    }
                })
            })?;
            let (width, height) = answer(first).await??;
            Ok(CaptureStream::new(width, height, workers)
                .with_stop_result(stopped)
                .showing_the_client(shows_the_client))
        })
    }
}

fn configure_color(configuration: &SCStreamConfiguration) {
    // SAFETY: these framework constants are immutable and setters retain their values.
    unsafe {
        configuration.setColorSpaceName(kCGColorSpaceSRGB);
        configuration.setColorMatrix(kCGDisplayStreamYCbCrMatrix_ITU_R_601_4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_color_configuration_is_independent_of_the_display_profile() {
        // Constructing a configuration opens no screen and requests no permission.
        unsafe {
            let configuration = SCStreamConfiguration::new();
            configure_color(&configuration);
            assert_eq!(&*configuration.colorSpaceName(), kCGColorSpaceSRGB);
            assert_eq!(
                &*configuration.colorMatrix(),
                kCGDisplayStreamYCbCrMatrix_ITU_R_601_4
            );
        }
    }

    fn own() -> Own {
        Own {
            process_id: 100,
            bundle_id: "chat.junto.client".to_owned(),
            name: "Junto".to_owned(),
        }
    }

    fn application(process_id: i32, bundle_id: &str) -> ApplicationId {
        ApplicationId {
            process_id,
            bundle_id: bundle_id.to_owned(),
        }
    }

    fn window(id: u32, owner: Option<(ApplicationId, &str)>) -> ListedWindow {
        ListedWindow {
            id,
            title: format!("Window {id}"),
            layer: 0,
            on_screen: true,
            origin: (0.0, 0.0),
            size: (800.0, 600.0),
            scale: 2.0,
            application: owner.map(|(id, name)| (id, name.to_owned())),
        }
    }

    #[test]
    fn the_state_of_the_permission_is_read_without_a_question_of_the_system() {
        // The call reads what the system holds for the program that runs the test: it
        // captures nothing and shows nothing.
        let capture = SystemCapture::new();
        assert!(capture.supported());
        let access = capture.access();
        assert_eq!(capture.access(), access);
        assert_eq!(capture.own.process_id, std::process::id() as i32);
        assert!(!capture.own.name.is_empty());
        assert!(capture.own.is(capture.own.process_id, "", ""));
    }

    #[test]
    fn only_ordinary_windows_are_listed_in_pixels_and_the_client_is_named() {
        let player = application(7, "example.player");
        let mut small = window(3, Some((player.clone(), "Player")));
        small.size = (800.0, 40.0);
        let mut menu = window(4, Some((player.clone(), "Player")));
        menu.layer = 25;
        let mut hidden = window(5, Some((player.clone(), "Player")));
        hidden.on_screen = false;
        let listed = vec![
            window(1, Some((player.clone(), "Player"))),
            window(2, Some((application(100, "chat.junto.client"), "Junto"))),
            small,
            menu,
            hidden,
            window(6, None),
            window(7, Some((application(200, "chat.junto.client"), "Junto"))),
        ];
        let windows = shareable_windows(listed);
        let ids: Vec<u32> = windows.iter().map(|(window, _)| window.id).collect();
        assert_eq!(ids, [1, 2, 7]);
        // The windows of the client and of a second start of it are listed and named.
        let sources: Vec<WindowSource> = windows.iter().map(|(window, _)| window.clone()).collect();
        assert_eq!(
            clients(&sources, &own()),
            [
                application(100, "chat.junto.client"),
                application(200, "chat.junto.client")
            ]
        );
        assert_eq!(
            windows[0].1,
            Bounds {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0
            }
        );
        assert_eq!(
            windows[0].0,
            WindowSource {
                id: 1,
                title: "Window 1".to_owned(),
                application: player,
                application_name: "Player".to_owned(),
                width: 1600,
                height: 1200,
            }
        );
    }

    fn description(flags: u32, channels: u32, bits: u32) -> SoundDescription {
        SoundDescription {
            format_id: LINEAR_PCM,
            flags,
            sample_rate: 48_000.0,
            channels,
            bits,
        }
    }

    fn bytes(samples: &[f32]) -> Vec<u8> {
        samples
            .iter()
            .flat_map(|sample| sample.to_ne_bytes())
            .collect()
    }

    #[test]
    fn a_buffer_per_channel_becomes_interleaved_samples() {
        // The form that the system was observed to give: 32-bit floats, one buffer per
        // channel (flags 0x29).
        let (left, right) = (bytes(&[0.1, 0.2, 0.3]), bytes(&[-0.1, -0.2, -0.3]));
        let mut out = vec![9.0];
        let format = interleave(description(0x29, 2, 32), &[&left, &right], &mut out);
        assert_eq!(
            format,
            Some(Format {
                sample_rate: 48_000,
                channels: 2
            })
        );
        assert_eq!(out, [0.1, -0.1, 0.2, -0.2, 0.3, -0.3]);
        // Buffers of unequal length give the frames that every channel has.
        let short = bytes(&[0.5]);
        interleave(description(0x29, 2, 32), &[&left, &short], &mut out);
        assert_eq!(out, [0.1, 0.5]);
    }

    #[test]
    fn one_buffer_with_every_channel_and_16_bit_samples_are_read_too() {
        let both = bytes(&[0.1, -0.1, 0.2, -0.2]);
        let mut out = Vec::new();
        let format = interleave(description(FLAG_FLOAT, 2, 32), &[&both], &mut out);
        assert_eq!(format.map(|format| format.channels), Some(2));
        assert_eq!(out, [0.1, -0.1, 0.2, -0.2]);

        let whole: Vec<u8> = [i16::MAX, i16::MIN + 1, 0]
            .iter()
            .flat_map(|sample| sample.to_ne_bytes())
            .collect();
        let format = interleave(description(0, 1, 16), &[&whole], &mut out);
        assert_eq!(format.map(|format| format.channels), Some(1));
        assert_eq!(out, [1.0, -1.0, 0.0]);
    }

    #[test]
    fn a_buffer_of_a_form_that_is_not_read_gives_nothing() {
        let plane = bytes(&[0.1, 0.2]);
        let mut out = Vec::new();
        // Another format than linear PCM.
        let mut other = description(0x29, 1, 32);
        other.format_id = u32::from_be_bytes(*b"aac ");
        assert_eq!(interleave(other, &[&plane], &mut out), None);
        // A sample width that the capture does not read.
        assert_eq!(
            interleave(description(0x29, 1, 64), &[&plane], &mut out),
            None
        );
        assert_eq!(
            interleave(description(0x20, 1, 24), &[&plane], &mut out),
            None
        );
        // The number of buffers does not match the channels.
        assert_eq!(
            interleave(description(0x29, 2, 32), &[&plane], &mut out),
            None
        );
        assert_eq!(
            interleave(description(FLAG_FLOAT, 2, 32), &[&plane, &plane], &mut out),
            None
        );
        // No channel, and a rate outside what a device has.
        assert_eq!(interleave(description(0x29, 0, 32), &[], &mut out), None);
        let mut slow = description(0x29, 1, 32);
        slow.sample_rate = 10.0;
        assert_eq!(interleave(slow, &[&plane], &mut out), None);
        assert!(out.is_empty());
    }
}
