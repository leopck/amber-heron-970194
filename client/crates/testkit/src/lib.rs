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
    /// The repository whose server runs (this one, or a released tree from [`released_tree`]).
    root: PathBuf,
    child: Option<Child>,
    log: Arc<Mutex<String>>,
    extra_env: Vec<(String, String)>,
}

impl Server {
    pub fn start() -> Server {
        Self::start_with_env(&[])
    }

    /// A server with `extra` environment variables, applied after the defaults (so they override them).
    pub fn start_with_env(extra: &[(&str, &str)]) -> Server {
        Self::start_in(&repo_root(), extra)
    }

    /// The server of another tree (see [`released_tree`]), with `extra` environment variables.
    pub fn start_in(root: &Path, extra: &[(&str, &str)]) -> Server {
        let dir = std::env::temp_dir().join(format!("agenthub-core-test-{}-{}", std::process::id(), free_port()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let claude = dir.join("bin/claude");
        std::fs::write(&claude, FAKE_CLAUDE).unwrap();
        std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let extra_env = extra.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let mut server = Server { dir, port: free_port(), root: root.to_path_buf(), child: None, log: Arc::default(), extra_env };
        server.start_again();
        server
    }

    /// Stops the server at once, as a crash would; its data and port stay for [`Server::start_again`].
    pub fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Starts the server (again) with the same data, port and environment, and waits until it is healthy.
    pub fn start_again(&mut self) {
        assert!(self.child.is_none(), "the server is running");
        let root = self.root.clone();
        let data = self.dir.join("data");
        let path = format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap_or_default());
        let mut command = Command::new(node());
        command
            .arg(root.join("tests/e2e/mock/server.mjs"))
            .current_dir(root.join("server"))
            .env("PATH", path)
            .env("DATA_DIR", &data)
            .env("ATTACHMENTS_DIR", data.join("uploads"))
            .env("PORT", self.port.to_string())
            .env("WEB_DIR", root.join("web/dist"))
            .env("SKILLS_DIR", root.join("agent-skills"))
            .env("PLUGINS_DIR", self.dir.join("no-plugins"))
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
            .envs(self.extra_env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("node starts");
        for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)]
            .into_iter()
            .flatten()
        {
            let log = self.log.clone();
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
        self.child = Some(child);
        self.wait_healthy();
    }

    /// The server's SQLite database (open it read-only to check what the server stored).
    pub fn database(&self) -> PathBuf {
        self.dir.join("data/agenthub.db")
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
        let child = self.child.as_ref().expect("the server is running");
        let status = Command::new("kill").arg("-USR2").arg(child.id().to_string()).status().unwrap();
        assert!(status.success());
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.kill();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// HMAC-SHA256, as server/src/tokens.js signs run tokens.
fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut block = [0u8; 64];
    block[..key.len()].copy_from_slice(key);
    let pad = |byte: u8| block.iter().map(|b| b ^ byte).collect::<Vec<u8>>();
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(message).finalize();
    Sha256::new().chain_update(pad(0x5c)).chain_update(inner).finalize().to_vec()
}

/// The token an agent run gets in its environment (`runToken` of server/src/tokens.js).
pub fn run_token(project: &str, response: &str) -> String {
    let signature = hmac_sha256(SESSION_SECRET.as_bytes(), format!("project-run:{project}:{response}").as_bytes());
    let hex: String = signature.iter().map(|b| format!("{b:02x}")).collect();
    format!("pt_{project}.{response}.{}", &hex[..40])
}

/// Events of one client, in order.
pub struct Events {
    receiver: Mutex<Receiver<Event>>,
}

impl Events {
    /// Fails when an event `pick` accepts arrives within `quiet`.
    pub fn wait_for_none(&self, what: &str, quiet: Duration, mut pick: impl FnMut(&Event) -> Option<()>) {
        let deadline = Instant::now() + quiet;
        let receiver = self.receiver.lock().unwrap();
        loop {
            match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(event) => assert!(pick(&event).is_none(), "{what} arrived: {event:?}"),
                Err(_) => return,
            }
        }
    }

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

/// A client of the test server reached through `address` (a proxy in front of it), with its own data directory.
pub fn client_with_server(server: &Server, address: &url::Url, name: &str, device_info: DeviceInfo) -> (Client, Arc<Events>, PathBuf) {
    let data_dir = server.dir.join(format!("client-{name}"));
    let (sender, receiver): (Sender<Event>, Receiver<Event>) = channel();
    let sender = Mutex::new(sender);
    let config = ClientConfig::new(address.clone(), data_dir.clone(), device_info);
    let client = Client::new(config, move |event| {
        let _ = sender.lock().unwrap().send(event);
    })
    .unwrap();
    (client, Arc::new(Events { receiver: Mutex::new(receiver) }), data_dir)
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

/// The server as released at git revision `rev` (e.g. the user's `main`), extracted once into the cache:
/// `server/` (with this checkout's `node_modules`), `agent-skills/`, `apps/` and `tests/e2e/mock/`, whose scripted
/// agent is replaced by this checkout's (so the same directives work). For [`Server::start_in`].
pub fn released_tree(rev: &str) -> PathBuf {
    let root = repo_root();
    let home = std::env::var_os("HOME").expect("HOME is set");
    let tree = PathBuf::from(home).join(".cache/agenthub-client").join(format!("server-{rev}"));
    let marker = tree.join(".extracted");
    if !marker.exists() {
        let _ = std::fs::remove_dir_all(&tree);
        std::fs::create_dir_all(&tree).unwrap();
        let archive = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["archive", "--format=tar", rev, "server", "agent-skills", "apps", "tests/e2e/mock"])
            .output()
            .expect("git runs");
        assert!(archive.status.success(), "git archive {rev}: {}", String::from_utf8_lossy(&archive.stderr));
        let mut tar = Command::new("tar").arg("-x").arg("-C").arg(&tree).stdin(Stdio::piped()).spawn().expect("tar runs");
        std::io::Write::write_all(tar.stdin.as_mut().unwrap(), &archive.stdout).unwrap();
        drop(tar.stdin.take());
        assert!(tar.wait().unwrap().success(), "tar -x");
        std::os::unix::fs::symlink(root.join("server/node_modules"), tree.join("server/node_modules")).unwrap();
        std::fs::write(&marker, rev).unwrap();
    }
    std::fs::copy(root.join("tests/e2e/mock/runner.mjs"), tree.join("tests/e2e/mock/runner.mjs")).unwrap();
    tree
}

/// A proxy in front of the server that counts the requests whose start line begins with `prefix`
/// (e.g. "GET /api/notifications"). Plain HTTP/1.1 only, as the test server speaks.
pub struct CountingProxy {
    pub port: u16,
    count: Arc<std::sync::atomic::AtomicUsize>,
}

impl CountingProxy {
    pub async fn start(server_port: u16, prefix: &'static str) -> CountingProxy {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let count: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
        let counted = count.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                tokio::spawn(forward(client, server_port, prefix, counted.clone()));
            }
        });
        CountingProxy { port, count }
    }

    pub fn url(&self) -> url::Url {
        format!("http://127.0.0.1:{}/", self.port).parse().unwrap()
    }

    pub fn count(&self) -> usize {
        self.count.load(std::sync::atomic::Ordering::SeqCst)
    }
}

async fn forward(client: tokio::net::TcpStream, server_port: u16, prefix: &'static str, count: Arc<std::sync::atomic::AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Ok(server) = tokio::net::TcpStream::connect(("127.0.0.1", server_port)).await else { return };
    let (mut client_read, mut client_write) = client.into_split();
    let (mut server_read, mut server_write) = server.into_split();
    let upstream = async {
        // A request follows the previous one's headers or body directly, so the start line is looked for anywhere.
        let pattern = prefix.as_bytes();
        let mut carry = Vec::new();
        let mut buffer = [0u8; 16384];
        loop {
            let n = match client_read.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            carry.extend_from_slice(&buffer[..n]);
            let found = carry.windows(pattern.len()).filter(|w| *w == pattern).count();
            count.fetch_add(found, std::sync::atomic::Ordering::SeqCst);
            carry.drain(..carry.len().saturating_sub(pattern.len() - 1));
            if server_write.write_all(&buffer[..n]).await.is_err() {
                break;
            }
        }
        let _ = server_write.shutdown().await;
    };
    let downstream = async {
        let _ = tokio::io::copy(&mut server_read, &mut client_write).await;
        let _ = client_write.shutdown().await;
    };
    tokio::join!(upstream, downstream);
}

/// A client of the test server reached through `address`, with its own data directory and settings.
pub fn client_with_config(server: &Server, name: &str, change: impl FnOnce(&mut ClientConfig), address: &url::Url, device_info: DeviceInfo) -> (Client, Arc<Events>, PathBuf) {
    let data_dir = server.dir.join(format!("client-{name}"));
    let (sender, receiver): (Sender<Event>, Receiver<Event>) = channel();
    let sender = Mutex::new(sender);
    let mut config = ClientConfig::new(address.clone(), data_dir.clone(), device_info);
    change(&mut config);
    let client = Client::new(config, move |event| {
        let _ = sender.lock().unwrap().send(event);
    })
    .unwrap();
    (client, Arc::new(Events { receiver: Mutex::new(receiver) }), data_dir)
}
