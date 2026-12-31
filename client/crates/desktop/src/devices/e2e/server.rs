//! A real AgentHub for the end-to-end tests: `tests/e2e/mock/server.mjs` of the repository (the server with a scripted
//! chat agent), on a free port with its own data directory, device control on, a short approval timeout, and one
//! OpenAI-compatible account that points at [`super::fake_agent`].
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const ADMIN: &str = "admin";
const TEMP_PASSWORD: &str = "temp-pass-1";
const PASSWORD: &str = "desktop-test-password";
pub const SESSION_SECRET: &str = "desktop-test-session-secret";
/// How long the server waits for a person to approve an agent run, shortened from two minutes.
pub const APPROVE_TIMEOUT: Duration = Duration::from_millis(1500);
/// The account of the live assistant in these tests.
pub const AGENT_ACCOUNT: &str = "deepinfra:chat";

const FAKE_CLAUDE: &str = "#!/bin/sh\necho 'no Claude in these tests' >&2\nexit 1\n";

pub struct Server {
    pub dir: PathBuf,
    port: u16,
    child: Child,
    log: Arc<Mutex<String>>,
}

fn repo_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let root = root.canonicalize().expect("the repository is three levels above crates/desktop");
    assert!(root.join("server/src/index.js").exists(), "these tests need the AgentHub repository around client/");
    root
}

fn node() -> PathBuf {
    if let Some(node) = std::env::var_os("AGENTHUB_NODE") {
        return node.into();
    }
    let home = std::env::var_os("HOME").expect("HOME is set");
    PathBuf::from(home).join(".cache/agenthub-client/node24/bin/node")
}

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

impl Server {
    /// Starts the server; the live assistant's account talks to `agent_port`.
    pub fn start(agent_port: u16) -> Server {
        let root = repo_root();
        let dir = std::env::temp_dir().join(format!("agenthub-desktop-test-{}-{}", std::process::id(), free_port()));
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
            .env("CLAUDE_ACCOUNTS", "")
            .env("CODEX_ACCOUNTS", "")
            .env("GEMINI_ACCOUNTS", "")
            .env("DEEPINFRA_ACCOUNTS", "chat")
            .env("DEEPINFRA_CHAT_BASE_URL", format!("http://127.0.0.1:{agent_port}/v1"))
            .env("DEEPINFRA_CHAT_API_KEY", "chat-key")
            .env("DEEPINFRA_CHAT_MODEL", "fake-model")
            .env("AUTO_ROUTING", "off")
            .env("DEVICE_CONTROL", "on")
            .env("DEVICE_APPROVE_TIMEOUT_MS", APPROVE_TIMEOUT.as_millis().to_string())
            .env("ADMIN_USERNAME", ADMIN)
            .env("ADMIN_PASSWORD", TEMP_PASSWORD)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove("DEEPINFRA_API_KEY")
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
            if let Ok((200, _)) = self.request("GET", "/api/health", &[], "") {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the server did not become healthy:\n{}", self.log());
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }

    pub fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    /// A plain HTTP/1.0 request; returns the status and the body.
    pub fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> std::io::Result<(u16, String)> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port))?;
        write!(stream, "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n", body.len())?;
        for (name, value) in headers {
            write!(stream, "{name}: {value}\r\n")?;
        }
        write!(stream, "\r\n{body}")?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        let status = answer.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        let body = answer.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default();
        Ok((status, body))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub async fn sign_in(client: &agenthub_core::Client) {
    if client.login(ADMIN, PASSWORD).await.is_ok() {
        return;
    }
    let user = client.login(ADMIN, TEMP_PASSWORD).await.expect("the temporary password works");
    assert!(user.must_change_password);
    client.change_password(None, PASSWORD).await.expect("the password can be changed");
}

/// The token an agent run gets in its environment (`runToken` of server/src/tokens.js).
pub fn run_token(project: &str, response: &str) -> String {
    let signature = hmac_sha256(SESSION_SECRET.as_bytes(), format!("project-run:{project}:{response}").as_bytes());
    let hex: String = signature.iter().map(|b| format!("{b:02x}")).collect();
    format!("pt_{project}.{response}.{}", &hex[..40])
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut block = [0u8; 64];
    block[..key.len()].copy_from_slice(key);
    let pad = |byte: u8| block.iter().map(|b| b ^ byte).collect::<Vec<u8>>();
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(message).finalize();
    Sha256::new().chain_update(pad(0x5c)).chain_update(inner).finalize().to_vec()
}
