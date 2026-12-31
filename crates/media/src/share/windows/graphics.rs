//! The picture of a share with Windows Graphics Capture (ADR 0706).
//!
//! The system gives each picture as a texture of the graphics card. The capture copies the
//! newest one into a texture of its own on the card, which costs no work of the processor,
//! and tells the delivery that a picture waits. The delivery reads that texture into memory
//! only for a picture that it sends, at the chosen frame rate.

use std::sync::{Arc, Mutex, PoisonError};

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{IInspectable, Interface};

use crate::share::CaptureError;
use crate::share::delivery::pixels::{Format, Frame};
use crate::share::delivery::{Latest, Life};

/// What a share shows.
#[derive(Clone, Copy)]
pub(super) enum Target {
    Monitor(HMONITOR),
    Window(HWND),
}

// SAFETY: a handle of a screen or a window is a number that any thread may pass to the
// system.
unsafe impl Send for Target {}

fn failed(error: windows::core::Error) -> CaptureError {
    CaptureError::Failed(error.message())
}

/// A texture with its size.
type SizedTexture = (ID3D11Texture2D, (u32, u32));

/// The textures of one share, used by the threads of the system that give the pictures and
/// by the delivery thread.
///
/// The system can call the handler of the pictures while it holds the lock of the device,
/// which every call of Direct3D takes. A lock that the handler takes is therefore never
/// held during a call of Direct3D, the release of a texture included (ADR 0706). The one
/// exception is the lock of `Arrival`, which only the handler takes: the system runs one
/// handler of a pool at a time.
pub(super) struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// The newest picture, copied out of the buffer of the capture. The handler takes this
    /// lock: it is held only to take or to replace the value.
    latest: Mutex<Option<SizedTexture>>,
    /// The texture from which the processor reads a picture. A reader holds this lock while
    /// it reads; the handler never takes it.
    staging: Mutex<Option<SizedTexture>>,
    /// A screen has no transparent pixels; a window has some at its rounded corners.
    format: Format,
}

// SAFETY: a Direct3D 11 device may be used from any thread. Its immediate context may be
// used from several threads because `protected_device` turned on the lock of the device
// (`SetMultithreadProtected`), which the context takes in each call.
unsafe impl Send for Gpu {}
// SAFETY: as above; the textures are reached only through their locks.
unsafe impl Sync for Gpu {}

/// A device with its immediate context, whose calls take the lock of the device.
fn protected_device(
    driver: D3D_DRIVER_TYPE,
) -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
    let mut device = None;
    let mut context = None;
    // SAFETY: the call writes the device and its immediate context into the values.
    unsafe {
        D3D11CreateDevice(
            None,
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(failed)?;
    let (Some(device), Some(context)) = (device, context) else {
        return Err(CaptureError::Failed("no Direct3D device".to_owned()));
    };
    let protected: ID3D11Multithread = context.cast().map_err(failed)?;
    // SAFETY: the call changes a setting of the device.
    let _ = unsafe { protected.SetMultithreadProtected(true) };
    Ok((device, context))
}

fn texture(
    device: &ID3D11Device,
    (width, height): (u32, u32),
    staging: bool,
) -> Result<ID3D11Texture2D, CaptureError> {
    let description = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: if staging {
            D3D11_USAGE_STAGING
        } else {
            D3D11_USAGE_DEFAULT
        },
        BindFlags: 0,
        CPUAccessFlags: if staging {
            D3D11_CPU_ACCESS_READ.0 as u32
        } else {
            0
        },
        MiscFlags: 0,
    };
    let mut texture = None;
    // SAFETY: the description is complete, and the call writes the texture into `texture`.
    unsafe { device.CreateTexture2D(&description, None, Some(&mut texture)) }.map_err(failed)?;
    texture.ok_or_else(|| CaptureError::Failed("no texture".to_owned()))
}

impl Gpu {
    fn new(device: ID3D11Device, context: ID3D11DeviceContext, format: Format) -> Self {
        Self {
            device,
            context,
            latest: Mutex::new(None),
            staging: Mutex::new(None),
            format,
        }
    }

    fn newest(&self) -> Option<SizedTexture> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Copies the visible part of a picture of the capture into the texture of the newest
    /// picture.
    fn keep(&self, source: &ID3D11Texture2D, size: (u32, u32)) -> Result<(), CaptureError> {
        let held = self.newest().filter(|(_, held)| *held == size);
        let (latest, new) = match held {
            Some((latest, _)) => (latest, false),
            None => (texture(&self.device, size, false)?, true),
        };
        let region = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: size.0,
            bottom: size.1,
            back: 1,
        };
        // SAFETY: both textures belong to the device of the context and have the same
        // format; the region lies inside both, because the size is at most the size of the
        // source and is the size of the destination.
        unsafe {
            self.context
                .CopySubresourceRegion(&latest, 0, 0, 0, 0, source, 0, Some(&region));
        }
        if new {
            let before = self
                .latest
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .replace((latest, size));
            // Released after the lock: the release calls Direct3D.
            drop(before);
        }
        Ok(())
    }

    /// Reads the newest picture into memory.
    pub(super) fn read(&self) -> Result<Option<Frame>, CaptureError> {
        #[cfg(feature = "test-support")]
        let started = std::time::Instant::now();
        let read = self.read_now();
        #[cfg(feature = "test-support")]
        crate::share::phases::add(crate::share::phases::Phase::Read, started);
        read
    }

    fn read_now(&self) -> Result<Option<Frame>, CaptureError> {
        let Some((latest, size)) = self.newest() else {
            return Ok(None);
        };
        let mut held = self.staging.lock().unwrap_or_else(PoisonError::into_inner);
        let staging = match held.as_ref().filter(|(_, held)| *held == size) {
            Some((staging, _)) => staging.clone(),
            None => {
                let staging = texture(&self.device, size, true)?;
                *held = Some((staging.clone(), size));
                staging
            }
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: both textures belong to the device of the context and have one size and
        // one format. The mapped memory holds `RowPitch` bytes for each of the `size.1` rows
        // and is read before `Unmap`.
        unsafe {
            self.context.CopyResource(&staging, &latest);
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(failed)?;
            let pitch = mapped.RowPitch as usize;
            let length = pitch * (size.1 as usize - 1) + size.0 as usize * 4;
            let bytes = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), length);
            let frame = Frame::copy(
                bytes,
                size,
                i32::try_from(pitch).unwrap_or(i32::MAX),
                None,
                self.format,
            );
            self.context.Unmap(&staging, 0);
            frame.map(Some)
        }
    }
}

/// The values that the handler of the pictures holds. The handler runs on threads of the
/// system.
struct Arrival {
    device: IDirect3DDevice,
    size: SizeInt32,
    gpu: Arc<Gpu>,
    pictures: Arc<Latest<()>>,
    life: Arc<Life>,
}

// SAFETY: the Direct3D device of Windows Runtime wraps a device that may be used from any
// thread.
unsafe impl Send for Arrival {}

impl Arrival {
    /// Takes the newest picture of the pool. The pool was made with `CreateFreeThreaded`, so
    /// its methods may be called on the thread of the handler.
    fn take(&mut self, pool: &Direct3D11CaptureFramePool) -> Result<(), CaptureError> {
        let Some(frame) = waiting(pool.TryGetNextFrame())? else {
            return Ok(());
        };
        let content = frame.ContentSize().map_err(failed)?;
        let surface = frame.Surface().map_err(failed)?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(failed)?;
        // SAFETY: the surface of a frame of the pool is a Direct3D 11 texture.
        let source: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(failed)?;
        let mut description = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: the call writes the description of the texture.
        unsafe { source.GetDesc(&mut description) };
        // A window that became smaller has its picture in the top left part of a larger
        // buffer until the pool has buffers of its new size.
        let size = (
            (content.Width.max(0) as u32).min(description.Width),
            (content.Height.max(0) as u32).min(description.Height),
        );
        if size.0 > 0 && size.1 > 0 {
            self.gpu.keep(&source, size)?;
            self.pictures.put(());
        }
        if let Err(error) = frame.Close() {
            if error.code() == windows::Win32::Foundation::RO_E_CLOSED {
                tracing::warn!(%error, "the captured frame was already closed");
            } else {
                let failure =
                    CaptureError::Failed(format!("could not close a captured frame: {error}"));
                self.life.cleanup_failed(failure.clone());
                return Err(failure);
            }
        }
        if content.Width != self.size.Width || content.Height != self.size.Height {
            pool.Recreate(
                &self.device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                content,
            )
            .map_err(failed)?;
            self.size = content;
        }
        Ok(())
    }
}

/// The picture that waits in the pool, or nothing. The system answers a request for the next
/// picture with no picture when none waits, for example for an event of the buffers that a
/// change of size replaced; the bindings give that answer as an error without a code.
fn waiting<T>(next: windows::core::Result<T>) -> Result<Option<T>, CaptureError> {
    match next {
        Ok(frame) => Ok(Some(frame)),
        Err(error) if error.code().is_ok() => Ok(None),
        Err(error) => Err(failed(error)),
    }
}

/// The objects of a running capture.
pub(super) struct Session {
    pub gpu: Arc<Gpu>,
    /// The size of the source in pixels at the start.
    pub size: (u32, u32),
    session: windows::Graphics::Capture::GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    item: GraphicsCaptureItem,
    arrived: i64,
    closed: i64,
    life: Arc<Life>,
}

impl Session {
    /// Starts the capture of a screen or a window. The calling thread runs a message loop
    /// for as long as the capture runs: the system tells the end of a window through it.
    pub(super) fn start(
        target: Target,
        life: Arc<Life>,
        pictures: Arc<Latest<()>>,
    ) -> Result<Self, CaptureError> {
        let (device, context) = protected_device(D3D_DRIVER_TYPE_HARDWARE)?;
        let dxgi: IDXGIDevice = device.cast().map_err(failed)?;
        // SAFETY: the DXGI device belongs to a Direct3D 11 device.
        let inspectable: IInspectable =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.map_err(failed)?;
        let direct3d: IDirect3DDevice = inspectable.cast().map_err(failed)?;

        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(failed)?;
        // SAFETY: the handle is a screen or a window that the lists of the system gave; a
        // handle that is not valid any more makes the call fail.
        let item: GraphicsCaptureItem = unsafe {
            match target {
                Target::Monitor(monitor) => interop.CreateForMonitor(monitor),
                Target::Window(window) => interop.CreateForWindow(window),
            }
        }
        .map_err(|_| CaptureError::SourceGone)?;
        let size = item.Size().map_err(failed)?;
        if size.Width <= 0 || size.Height <= 0 {
            return Err(CaptureError::SourceGone);
        }
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &direct3d,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )
        .map_err(failed)?;
        let session = pool.CreateCaptureSession(&item).map_err(failed)?;
        session.SetIsCursorCaptureEnabled(true).map_err(failed)?;

        let format = match target {
            Target::Monitor(_) => Format::Bgrx,
            Target::Window(_) => Format::Bgra,
        };
        let gpu = Arc::new(Gpu::new(device, context, format));
        // The stop of the life wakes the threads that wait.
        let closed = item
            .Closed(&TypedEventHandler::new({
                let life = life.clone();
                move |_, _| {
                    // A panic cannot unwind into the system that calls the handler
                    // (ADR 0757).
                    crate::callback::stop_panic(
                        "share closed",
                        || Ok(()),
                        || {
                            // The window was closed, or the screen was removed.
                            life.fail(CaptureError::SourceGone);
                            Ok(())
                        },
                    )
                }
            }))
            .map_err(failed)?;
        // The system calls the handler on one thread at a time; the lock holds the size
        // of the pool between two calls.
        // The handler holds no reference to the pool: the pool holds the handler until it is
        // closed, and a reference back would keep both alive after the share.
        let arrival = Mutex::new(Arrival {
            device: direct3d,
            size,
            gpu: gpu.clone(),
            pictures,
            life: life.clone(),
        });
        let arrived = pool
            .FrameArrived(&TypedEventHandler::new(
                move |pool: windows::core::Ref<'_, Direct3D11CaptureFramePool>, _| {
                    // A panic cannot unwind into the system that calls the handler; after
                    // one the share ends (ADR 0757).
                    crate::callback::stop_panic(
                        "share picture",
                        || {
                            crate::callback::after_a_panic("share picture end", || {
                                arrival
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .life
                                    .fail(CaptureError::Failed(
                                        "the share callback panicked".into(),
                                    ))
                            });
                            Ok(())
                        },
                        || {
                            let mut arrival =
                                arrival.lock().unwrap_or_else(PoisonError::into_inner);
                            if arrival.life.stopped() {
                                return Ok(());
                            }
                            if let Err(failure) = pool
                                .ok()
                                .map_err(failed)
                                .and_then(|pool| arrival.take(pool))
                            {
                                arrival.life.fail(failure);
                            }
                            Ok(())
                        },
                    )
                },
            ))
            .map_err(failed)?;
        let running = Self {
            gpu,
            size: (size.Width as u32, size.Height as u32),
            session,
            pool,
            item,
            arrived,
            closed,
            life,
        };
        running.session.StartCapture().map_err(failed)?;
        Ok(running)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let check = |operation: &str, result: windows::core::Result<()>| {
            if let Err(error) = result {
                if error.code() == windows::Win32::Foundation::RO_E_CLOSED {
                    tracing::warn!(%error, operation, "the capture object was already closed");
                } else {
                    self.life.cleanup_failed(CaptureError::Failed(format!(
                        "could not {operation}: {error}"
                    )));
                }
            }
        };
        check(
            "remove the capture picture handler",
            self.pool.RemoveFrameArrived(self.arrived),
        );
        check(
            "remove the captured source close handler",
            self.item.RemoveClosed(self.closed),
        );
        check("close the capture session", self.session.Close());
        check("close the capture frame pool", self.pool.Close());
    }
}

/// The graphics memory that this process uses on all graphics adapters, in bytes: the
/// memory of the adapter and the memory of the system that it uses.
#[cfg(feature = "test-support")]
pub(super) fn memory_in_use() -> Result<u64, CaptureError> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
        DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIFactory1,
    };
    // SAFETY: the calls make a factory, list its adapters and write the memory information
    // of each into the value.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(failed)?;
        let mut total = 0;
        let mut index = 0;
        while let Ok(adapter) = factory.EnumAdapters1(index) {
            index += 1;
            let adapter: IDXGIAdapter3 = adapter.cast().map_err(failed)?;
            for group in [
                DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
                DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
            ] {
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                adapter
                    .QueryVideoMemoryInfo(0, group, &mut info)
                    .map_err(failed)?;
                total += info.CurrentUsage;
            }
        }
        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

    use super::*;

    /// The capture of Windows 10 calls the handler of the pictures while it holds the lock of
    /// the device. A read that runs at that moment must not hold what the handler waits for.
    #[test]
    fn a_picture_arrives_under_the_lock_of_the_device_during_a_read() {
        const LIMIT: Duration = Duration::from_secs(20);
        const SIZE: (u32, u32) = (64, 32);
        const NEXT: (u32, u32) = (32, 16);
        let (device, context) = protected_device(D3D_DRIVER_TYPE_WARP).unwrap();
        let gpu = Arc::new(Gpu::new(device, context, Format::Bgrx));
        let source = texture(&gpu.device, SIZE, false).unwrap();
        gpu.keep(&source, SIZE).unwrap();
        drop(source);

        // The second picture has another size, so that the handler also replaces the texture.
        for size in [SIZE, NEXT] {
            let (entered, inside) = mpsc::channel();
            let (kept, arrived) = mpsc::channel();
            let (given, read) = mpsc::channel();
            let handler = gpu.clone();
            std::thread::spawn(move || {
                let device: ID3D11Multithread = handler.context.cast().unwrap();
                let source = texture(&handler.device, size, false).unwrap();
                // SAFETY: `Leave` follows on the same thread.
                unsafe { device.Enter() };
                entered.send(()).unwrap();
                // The read holds its texture and waits for the device.
                let started = std::time::Instant::now();
                let mut reads = false;
                while !reads && started.elapsed() < LIMIT {
                    std::thread::sleep(Duration::from_millis(5));
                    reads = matches!(
                        handler.staging.try_lock(),
                        Err(std::sync::TryLockError::WouldBlock)
                    );
                }
                let result = handler.keep(&source, size).map(|()| reads);
                // SAFETY: this thread entered above.
                unsafe { device.Leave() };
                let _ = kept.send(result);
            });
            inside.recv_timeout(LIMIT).unwrap();
            let reader = gpu.clone();
            std::thread::spawn(move || given.send(reader.read()));
            assert_eq!(
                arrived.recv_timeout(LIMIT * 2),
                Ok(Ok(true)),
                "the handler waits for the read"
            );
            let frame = read
                .recv_timeout(LIMIT)
                .expect("the read waits for the handler");
            assert!(matches!(frame, Ok(Some(_))));
        }
        assert_eq!(gpu.newest().map(|(_, size)| size), Some(NEXT));
        assert!(matches!(gpu.read(), Ok(Some(_))));
    }

    #[test]
    fn no_waiting_picture_is_no_failure() {
        assert_eq!(waiting::<u32>(Ok(5)), Ok(Some(5)));
        assert_eq!(waiting::<u32>(Err(windows::core::Error::empty())), Ok(None));
        let failure = windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL);
        assert!(matches!(
            waiting::<u32>(Err(failure)),
            Err(CaptureError::Failed(_))
        ));
    }
}
