//! TLS for HTTP and the device socket: rustls with ring and Mozilla's roots, the same on every platform.
use std::sync::{Arc, LazyLock};

use rustls::{ClientConfig, RootCertStore};

fn build(alpn: &[&[u8]]) -> ClientConfig {
    // ring rather than aws-lc-rs, which rustls now prefers for its post-quantum key exchange: ring builds for all
    // four platforms without a C toolchain per target. The classical key exchanges it offers are the same as before.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let mut config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    config
}

/// For reqwest (HTTP/2 or HTTP/1.1).
pub(crate) fn http_config() -> ClientConfig {
    build(&[b"h2", b"http/1.1"])
}

/// For the WebSocket, which needs HTTP/1.1.
pub(crate) fn websocket_config() -> Arc<ClientConfig> {
    static CONFIG: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| Arc::new(build(&[b"http/1.1"])));
    CONFIG.clone()
}
