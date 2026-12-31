//! The device socket of docs/DEVICES.md: this device's screen for its owner's other devices and agents, and other
//! devices' screens here.
mod hosting;
mod outbox;
pub(crate) mod protocol;
pub(crate) mod socket;
mod stop;
mod viewing;

use std::sync::Arc;
use std::thread::JoinHandle;

use tokio::sync::oneshot;
use url::Url;

pub use socket::AgentStopper;
pub use viewing::RemoteScreen;

use crate::config::DeviceInfo;
use crate::error::{Error, Result};
use crate::event::Event;
use crate::host::DeviceHost;
use crate::net::credentials::Credentials;
use crate::secret::SecretStore;
use crate::sync::lock;

/// Blocking threads for the host's calls and the screen encoder.
const LINK_BLOCKING_THREADS: usize = 4;

/// Only the device socket and the screen encoder, on one small thread: for a process with little memory, such as
/// the iPhone's screen broadcast extension. It uses the login of the app (the same `secrets`) and the same device
/// id, so the server hands the device over to it (the app's connection is closed with 4409).
pub struct DeviceLink {
    socket: socket::DeviceSocket,
    stop: std::sync::Mutex<Option<oneshot::Sender<()>>>,
    thread: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl DeviceLink {
    pub fn start(
        server: Url,
        device: DeviceInfo,
        secrets: Arc<dyn SecretStore>,
        host: Arc<dyn DeviceHost>,
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self> {
        let credentials = Arc::new(Credentials::load(secrets)?);
        if !credentials.is_signed_in() {
            return Err(Error::SignedOut);
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(LINK_BLOCKING_THREADS)
            .thread_name("agenthub-link")
            .build()?;
        let socket = socket::DeviceSocket::start(
            server,
            device,
            credentials,
            Arc::new(events),
            runtime.handle().clone(),
        );
        socket.set_host(Some(host));
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("agenthub-link".into())
            .spawn(move || {
                let _ = runtime.block_on(stopped);
                runtime.shutdown_background();
            })?;
        Ok(Self {
            socket,
            stop: std::sync::Mutex::new(Some(stop)),
            thread: std::sync::Mutex::new(Some(thread)),
        })
    }

    /// Stops the agents on this device (`agents.stop`), as [`crate::Client::stop_agents`].
    pub fn stop_agents(&self) {
        self.socket.stop_agents();
    }

    /// Ends every session and the connection, and waits for the thread to finish.
    pub fn close(&self) {
        self.socket.set_host(None);
        self.socket.set_enabled(false);
        if let Some(stop) = lock(&self.stop).take() {
            let _ = stop.send(());
        }
        if let Some(thread) = lock(&self.thread).take() {
            let _ = thread.join();
        }
    }
}

impl Drop for DeviceLink {
    fn drop(&mut self) {
        self.close();
    }
}
