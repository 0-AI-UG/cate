//! The private, signed macOS browser broker and its owned native resources.
#![allow(unsafe_code)]

use super::macos_page::page_error;
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use std::{
    ffi::{CString, c_char, c_int, c_void},
    io,
    os::fd::{FromRawFd, OwnedFd},
    path::Path,
    ptr::{self, NonNull},
    sync::Arc,
};
use tokio::{
    net::unix::pipe::{Receiver, Sender},
    sync::{oneshot, watch},
};

#[repr(C)]
struct NativeLaunch {
    pid: c_int,
    input_fd: c_int,
    output_fd: c_int,
    diagnostics_fd: c_int,
    events_fd: c_int,
}

#[repr(C)]
struct NativeExit {
    exit_code: c_int,
    signal: c_int,
}

#[repr(C)]
struct NativeFrame {
    surface: *mut c_void,
    sequence: u64,
    width: u32,
    height: u32,
    bytes_per_row: u32,
    pixel_format: u32,
}

unsafe extern "C" {
    fn cate_browser_broker_client_create(client: *mut *mut c_void) -> c_int;
    fn cate_browser_broker_client_destroy(client: *mut c_void);
    fn cate_browser_broker_launch(
        client: *mut c_void,
        profile: *const c_char,
        pdf_assets: *const c_char,
        diagram_assets: *const c_char,
        surface_mode: bool,
        direct_network: bool,
        dial_port: u16,
        dial_token: *const u8,
        callback: extern "C" fn(*mut c_void, c_int, NativeLaunch),
        context: *mut c_void,
    );
    fn cate_browser_broker_wait(
        client: *mut c_void,
        callback: extern "C" fn(*mut c_void, c_int, NativeExit),
        context: *mut c_void,
    );
    fn cate_browser_broker_terminate(
        client: *mut c_void,
        callback: extern "C" fn(*mut c_void, c_int),
        context: *mut c_void,
    );
    fn cate_browser_broker_receive_frame(
        client: *mut c_void,
        sequence: u64,
        width: u32,
        height: u32,
        callback: extern "C" fn(*mut c_void, c_int, NativeFrame),
        context: *mut c_void,
    );
    fn CFRelease(object: *const c_void);
    fn IOSurfaceDecrementUseCount(surface: *mut c_void);
    fn CVPixelBufferCreateWithIOSurface(
        allocator: *const c_void,
        surface: *mut c_void,
        attributes: *const c_void,
        output: *mut *mut c_void,
    ) -> c_int;
}

struct NativeClient(NonNull<c_void>);

// SAFETY: The C client serializes all operations on its dispatch queue.
// The Rust references keep its owning handle alive across every native call.
unsafe impl Send for NativeClient {}
// SAFETY: The C entry points copy the caller's arguments and only enqueue
// work. The last owner destroys the client after all initiating calls return.
unsafe impl Sync for NativeClient {}

impl NativeClient {
    fn create() -> io::Result<Self> {
        let mut client = ptr::null_mut();
        // SAFETY: The out pointer is writable. Success transfers one owned handle.
        status(unsafe { cate_browser_broker_client_create(&mut client) })?;
        NonNull::new(client)
            .map(Self)
            .ok_or_else(|| invalid("browser broker did not create a client"))
    }
}

impl Drop for NativeClient {
    fn drop(&mut self) {
        // SAFETY: This is the unique owner of the native handle.
        unsafe { cate_browser_broker_client_destroy(self.0.as_ptr()) };
    }
}

struct Surface(NonNull<c_void>);

// SAFETY: This owns one IOSurface retain and one use of it. Custody moves between threads
// without exposing the pointer or mutating the shared pixels.
unsafe impl Send for Surface {}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: The native frame callback transferred this use and retain.
        unsafe {
            IOSurfaceDecrementUseCount(self.0.as_ptr());
            CFRelease(self.0.as_ptr());
        }
    }
}

pub(crate) struct BrokerFrame {
    pub(crate) sequence: u64,
    surface: Surface,
}

impl BrokerFrame {
    pub(crate) fn into_pixel_buffer(self) -> io::Result<CFRetained<CVPixelBuffer>> {
        let mut buffer = ptr::null_mut();
        // SAFETY: The IOSurface stays live through this call, optional
        // allocator and attributes are absent and the out pointer is writable.
        let result = unsafe {
            CVPixelBufferCreateWithIOSurface(
                ptr::null(),
                self.surface.0.as_ptr(),
                ptr::null(),
                &mut buffer,
            )
        };
        if result != 0 {
            return Err(io::Error::other(format!(
                "CoreVideo could not wrap a browser IOSurface ({result})"
            )));
        }
        let buffer = NonNull::new(buffer)
            .map(NonNull::cast::<CVPixelBuffer>)
            .ok_or_else(|| invalid("CoreVideo did not return a browser pixel buffer"))?;
        // SAFETY: A successful Create call transfers an owned CVPixelBuffer.
        // The buffer retains and uses the IOSurface after this frame is dropped.
        Ok(unsafe { CFRetained::from_raw(buffer) })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BrokerExit {
    pub(crate) exit_code: Option<i32>,
    pub(crate) signal: Option<i32>,
}

pub(crate) struct BrokerLaunch {
    pub(crate) broker: MacOsBrowserBroker,
    pub(crate) input: Sender,
    pub(crate) output: Receiver,
    /// The slot of each page that has something new.
    pub(crate) events: Receiver,
}

#[derive(Clone)]
pub(crate) struct MacOsBrowserBroker {
    client: Arc<NativeClient>,
    pid: u32,
    exit: watch::Receiver<Option<Result<BrokerExit, c_int>>>,
}

impl MacOsBrowserBroker {
    pub(crate) async fn launch(
        profile: &Path,
        pdf_assets: Option<&Path>,
        diagram_assets: Option<&Path>,
        direct_network: bool,
        dial_port: u16,
        dial_token: &[u8; 32],
    ) -> io::Result<BrokerLaunch> {
        if dial_port == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser page dial port must be nonzero",
            ));
        }
        let path = |value| launch_path(value).map_err(|error| page_error("broker-path", error));
        let profile = path(profile)?;
        let pdf_assets = pdf_assets.map(path).transpose()?;
        let diagram_assets = diagram_assets.map(path).transpose()?;
        let client = Arc::new(
            tokio::task::spawn_blocking(NativeClient::create)
                .await
                .map_err(io::Error::other)
                .flatten()
                .map_err(|error| page_error("broker-client", error))?,
        );
        let (sender, reply) = oneshot::channel();
        // SAFETY: The client stays alive through the call. C copies paths and token
        // before returning and invokes this completion exactly once.
        unsafe {
            cate_browser_broker_launch(
                client.0.as_ptr(),
                profile.as_ptr(),
                optional_path(pdf_assets.as_ref()),
                optional_path(diagram_assets.as_ref()),
                true,
                direct_network,
                dial_port,
                dial_token.as_ptr(),
                launched,
                context(sender),
            );
        }
        let (pid, input, output, diagnostics, events) = completion(reply)
            .await
            .map_err(|error| page_error("broker-xpc", error))?;
        // Its error output takes the same bounded path as a resource host's.
        super::sandbox::forward_diagnostics(diagnostics);
        let input =
            Sender::from_owned_fd(input).map_err(|error| page_error("broker-pipes", error))?;
        let output =
            Receiver::from_owned_fd(output).map_err(|error| page_error("broker-pipes", error))?;
        let events =
            Receiver::from_owned_fd(events).map_err(|error| page_error("broker-pipes", error))?;
        let (exit_sender, exit) = watch::channel(None);
        // SAFETY: C returns the heap-owned sender to this callback exactly
        // once, including when dropping the client cancels the wait.
        unsafe { cate_browser_broker_wait(client.0.as_ptr(), exited, context(exit_sender)) };
        Ok(BrokerLaunch {
            broker: Self { client, pid, exit },
            input,
            output,
            events,
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(super) fn has_exited(&self) -> bool {
        self.exit.borrow().is_some()
    }

    pub(crate) async fn wait(&self) -> io::Result<BrokerExit> {
        let mut exit = self.exit.clone();
        let captured = *exit
            .wait_for(Option::is_some)
            .await
            .map_err(|_| disconnected())?;
        captured
            .ok_or_else(disconnected)?
            .map_err(io::Error::from_raw_os_error)
    }

    pub(crate) async fn terminate(&self) -> io::Result<()> {
        let (sender, reply) = oneshot::channel();
        // SAFETY: The client is live and C owns the sender until one completion.
        unsafe {
            cate_browser_broker_terminate(self.client.0.as_ptr(), terminated, context(sender))
        };
        completion(reply).await
    }

    pub(crate) async fn receive_frame(
        &self,
        sequence: u64,
        width: u32,
        height: u32,
    ) -> io::Result<BrokerFrame> {
        let (sender, reply) = oneshot::channel();
        // SAFETY: The native client owns the private receive endpoint. The
        // callback returns the context once, and transfers at most one retain.
        unsafe {
            cate_browser_broker_receive_frame(
                self.client.0.as_ptr(),
                sequence,
                width,
                height,
                frame_received,
                context(sender),
            );
        }
        completion(reply).await
    }
}

type LaunchResult = io::Result<(u32, OwnedFd, OwnedFd, OwnedFd, OwnedFd)>;

extern "C" fn launched(context: *mut c_void, error: c_int, reply: NativeLaunch) {
    let result = status(error).map(|()| {
        // SAFETY: A successful reply transfers four distinct, direction-checked
        // descriptors. They each have exactly one owner after this conversion.
        let (input, output, diagnostics, events) = unsafe {
            (
                OwnedFd::from_raw_fd(reply.input_fd),
                OwnedFd::from_raw_fd(reply.output_fd),
                OwnedFd::from_raw_fd(reply.diagnostics_fd),
                OwnedFd::from_raw_fd(reply.events_fd),
            )
        };
        (reply.pid as u32, input, output, diagnostics, events)
    });
    // SAFETY: The launch registered this exact oneshot sender for this callback.
    let sender = unsafe { take_context::<oneshot::Sender<LaunchResult>>(context) };
    let _ = sender.send(result);
}

extern "C" fn exited(context: *mut c_void, error: c_int, reply: NativeExit) {
    let result = if error == 0 {
        Ok(BrokerExit {
            exit_code: (reply.exit_code >= 0).then_some(reply.exit_code),
            signal: (reply.signal > 0).then_some(reply.signal),
        })
    } else {
        Err(error)
    };
    // SAFETY: The launch registered this exact watch sender for the sole wait.
    let sender =
        unsafe { take_context::<watch::Sender<Option<Result<BrokerExit, c_int>>>>(context) };
    sender.send_replace(Some(result));
}

extern "C" fn terminated(context: *mut c_void, error: c_int) {
    // SAFETY: The termination request registered this exact oneshot sender.
    let sender = unsafe { take_context::<oneshot::Sender<io::Result<()>>>(context) };
    let _ = sender.send(status(error));
}

extern "C" fn frame_received(context: *mut c_void, error: c_int, reply: NativeFrame) {
    let result = status(error).and_then(|()| {
        let surface = NonNull::new(reply.surface)
            .ok_or_else(|| invalid("browser broker did not pass a retained IOSurface"))?;
        Ok(BrokerFrame {
            sequence: reply.sequence,
            surface: Surface(surface),
        })
    });
    // SAFETY: The receive request registered this exact oneshot sender.
    let sender = unsafe { take_context::<oneshot::Sender<io::Result<BrokerFrame>>>(context) };
    let _ = sender.send(result);
}

fn context<T>(sender: T) -> *mut c_void {
    Box::into_raw(Box::new(sender)).cast()
}

unsafe fn take_context<T>(context: *mut c_void) -> Box<T> {
    // SAFETY: The caller matches the original boxed type and consumes it once.
    unsafe { Box::from_raw(context.cast()) }
}

async fn completion<T>(reply: oneshot::Receiver<io::Result<T>>) -> io::Result<T> {
    reply.await.map_err(|_| disconnected())?
}

fn launch_path(path: &Path) -> io::Result<CString> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "browser broker paths must be absolute",
        ));
    }
    path.to_str()
        .and_then(|path| CString::new(path).ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "browser broker paths must be UTF-8 without NUL",
            )
        })
}

fn optional_path(path: Option<&CString>) -> *const c_char {
    path.map_or(ptr::null(), |path| path.as_ptr())
}

fn status(error: c_int) -> io::Result<()> {
    if error == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(error))
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn disconnected() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "browser broker completion closed",
    )
}
