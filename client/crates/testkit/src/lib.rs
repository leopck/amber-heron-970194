//! A real AgentHub server for the clients' tests: `tests/e2e/mock/server.mjs` of the repository (the server with a
//! scripted agent instead of a model), on a free port with its own data directory, as `tests/e2e/fixtures.mjs` boots
//! it. Only a dev-dependency; Unix only, since the server's fake agent CLI is a shell script.
#![cfg(unix)]

use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agenthub_core::{Capability, Client, ClientConfig, DeviceInfo, Event, Platform, PushRegistration};

pub const ADMIN: &str = "admin";
pub const TEMP_PASSWORD: &str = "temp-pass-1";
pub const PASSWORD: &str = "core-test-password";
pub const SESSION_SECRET: &str = "core-test-session-secret";

fn repo_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let root = root.canonicalize().expect("the repository is three levels above crates/testkit");
    assert!(root.join("server/src/index.js").exists(), "these tests need the AgentHub repository around client/ (server/src/index.js)");
    root
}

fn node() -> PathBuf {
    if let Some(node) = std::env::var_os("AGENTHUB_NODE") {
        return node.into();
    }
    let home = std::env::var_os("HOME").expect("HOME is set");
    PathBuf::from(home).join(".cache/agenthub-client/node24/bin/node")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

const FAKE_CLAUDE: &str = r#"#!/bin/sh
case "$*" in
  *"auth status"*) echo '{"loggedIn":true,"authMethod":"mock","email":"e2e@example.invalid"}'; exit 0 ;;
  *--input-format*) echo '{"type":"control_response","response":{"response":{"models":[]}}}'; exit 0 ;;
esac
echo "fake claude: no real runs in tests" >&2; exit 1
"#;

pub struct Server {
    pub dir: PathBuf,
    pub port: u16,
    child: Child,
    log: Arc<Mutex<String>>,
}

impl Server {
    pub fn start() -> Server {
        let root = repo_root();
        let dir = std::env::temp_dir().join(format!("agenthub-core-test-{}-{}", std::process::id(), free_port()));
        let (data, bin) = (dir.join("data"), dir.join("bin"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let claude = bin.join("claude");
        std::fs::write(&claude, FAKE_CLAUDE).unwrap();
        std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let port = free_port();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
        let mut child = Command::new(node())
            .arg(root.join("tests/e2e/mock/server.mjs"))
            .current_dir(root.join("server"))
            .env("PATH", path)
            .env("DATA_DIR", &data)
            .env("ATTACHMENTS_DIR", data.join("uploads"))
            .env("PORT", port.to_string())
            .env("WEB_DIR", root.join("web/dist"))
            .env("SKILLS_DIR", root.join("agent-skills"))
            .env("PLUGINS_DIR", dir.join("no-plugins"))
            .env("APPS_DIR", root.join("apps"))
            .env("SESSION_SECRET", SESSION_SECRET)
            .env("N8N_INTERNAL_URL", "http://127.0.0.1:1")
            .env("CLAUDE_ACCOUNTS", "e2e")
            .env("CLAUDE_E2E_LABEL", "Mock Claude")
            .env("CODEX_ACCOUNTS", "")
            .env("DEEPINFRA_ACCOUNTS", "")
            .env("GEMINI_ACCOUNTS", "")
            .env("AUTO_ROUTING", "off")
            .env("DEVICE_CONTROL", "on")
            .env("ADMIN_USERNAME", ADMIN)
            .env("ADMIN_PASSWORD", TEMP_PASSWORD)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("node starts");
        let log = Arc::new(Mutex::new(String::new()));
        for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)]
            .into_iter()
            .flatten()
        {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut pipe = pipe;
                let mut buffer = [0u8; 4096];
                while let Ok(n) = pipe.read(&mut buffer) {
                    if n == 0 {
                        break;
                    }
                    log.lock().unwrap().push_str(&String::from_utf8_lossy(&buffer[..n]));
                }
            });
        }
        let server = Server { dir, port, child, log };
        server.wait_healthy();
        server
    }

    fn wait_healthy(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", self.port)) {
                use std::io::Write;
                let _ = write!(stream, "GET /api/health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n");
                let mut answer = String::new();
                let _ = stream.read_to_string(&mut answer);
                if answer.starts_with("HTTP/1.1 200") || answer.starts_with("HTTP/1.0 200") {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the server did not become healthy:\n{}", self.log());
    }

    pub fn url(&self) -> url::Url {
        format!("http://127.0.0.1:{}/", self.port).parse().unwrap()
    }

    pub fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    /// Cuts every open live-turn stream at the socket (tests/e2e/mock/server.mjs handles SIGUSR2).
    pub fn drop_streams(&self) {
        let status = Command::new("kill").arg("-USR2").arg(self.child.id().to_string()).status().unwrap();
        assert!(status.success());
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Events of one client, in order.
pub struct Events {
    receiver: Mutex<Receiver<Event>>,
}

impl Events {
    /// Waits for an event `pick` accepts, skipping others.
    pub fn wait_for<T>(&self, what: &str, timeout: Duration, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
        let deadline = Instant::now() + timeout;
        let receiver = self.receiver.lock().unwrap();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(left) {
                Ok(event) => {
                    if let Some(found) = pick(&event) {
                        return found;
                    }
                }
                Err(RecvTimeoutError::Timeout) => panic!("timed out waiting for {what}"),
                Err(RecvTimeoutError::Disconnected) => panic!("the client went away while waiting for {what}"),
            }
        }
    }
}

pub fn device(id: &str, name: &str) -> DeviceInfo {
    DeviceInfo {
        id: id.into(),
        name: name.into(),
        platform: Platform::Mac,
        caps: vec![Capability::Screen, Capability::Input, Capability::Elements],
        allow_control: true,
        allow_agents: true,
        push: PushRegistration::Keep,
    }
}

/// A client with its own data directory under the server's.
pub fn client(server: &Server, name: &str, device_info: DeviceInfo) -> (Client, Arc<Events>, PathBuf) {
    let data_dir = server.dir.join(format!("client-{name}"));
    let (client, events) = client_in(server, &data_dir, device_info);
    (client, events, data_dir)
}

pub fn client_in(server: &Server, data_dir: &Path, device_info: DeviceInfo) -> (Client, Arc<Events>) {
    let (sender, receiver): (Sender<Event>, Receiver<Event>) = channel();
    let sender = Mutex::new(sender);
    let config = ClientConfig::new(server.url(), data_dir.to_path_buf(), device_info);
    let client = Client::new(config, move |event| {
        let _ = sender.lock().unwrap().send(event);
    })
    .unwrap();
    (client, Arc::new(Events { receiver: Mutex::new(receiver) }))
}

/// Signs in as the admin, changing the temporary password the first time.
pub async fn sign_in(client: &Client) {
    match client.login(ADMIN, PASSWORD).await {
        Ok(_) => {}
        Err(_) => {
            let user = client.login(ADMIN, TEMP_PASSWORD).await.expect("the temporary password works");
            assert!(user.must_change_password);
            client.change_password(None, PASSWORD).await.expect("the password can be changed");
        }
    }
}

pub fn words(n: usize) -> String {
    (1..=n).map(|i| format!("w{i:03}")).collect::<Vec<_>>().join(" ")
}
