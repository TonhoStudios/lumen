#![forbid(unsafe_code)]

//! Fail-closed TLS client configuration and handshake verification via `rustls`.

use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::{Arc, OnceLock};

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use crate::url::strip_ipv6_brackets;

static TLS_CLIENT_CONFIG: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();

/// Returns the process-wide fail-closed `rustls` client configuration.
pub(crate) fn tls_client_config() -> Result<&'static Arc<ClientConfig>, LumenError> {
    let cached = TLS_CLIENT_CONFIG.get_or_init(|| {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let root_store = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let builder = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|err| format!("failed to configure TLS protocol versions: {err}"))?;
        let config = builder
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Ok(Arc::new(config))
    });

    match cached {
        Ok(config) => Ok(config),
        Err(msg) => Err(record(
            ErrorTier::High,
            Subsystem::Net,
            "TLS_HANDSHAKE_FAILED",
            msg,
        )),
    }
}

/// Wraps an established TCP connection in a fail-closed `rustls` TLS session,
/// validating the server certificate chain and hostname against `webpki-roots`.
pub fn connect_tls(
    mut stream: TcpStream,
    host: &str,
) -> Result<StreamOwned<ClientConnection, TcpStream>, LumenError> {
    let config = tls_client_config()?;
    let normalized_host = strip_ipv6_brackets(host);
    let server_name = ServerName::try_from(normalized_host.to_string()).map_err(|err| {
        record(
            ErrorTier::High,
            Subsystem::Net,
            "TLS_HANDSHAKE_FAILED",
            format!("invalid TLS server name: {err}"),
        )
    })?;

    let mut conn = ClientConnection::new(Arc::clone(config), server_name).map_err(|err| {
        record(
            ErrorTier::High,
            Subsystem::Net,
            "TLS_HANDSHAKE_FAILED",
            format!("TLS connection initialization failed: {err}"),
        )
    })?;

    while conn.is_handshaking() {
        match conn.complete_io(&mut stream) {
            Ok((0, 0)) => {
                return Err(record(
                    ErrorTier::High,
                    Subsystem::Net,
                    "TLS_HANDSHAKE_FAILED",
                    "TLS handshake terminated unexpectedly before completion",
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(record(
                    ErrorTier::High,
                    Subsystem::Net,
                    "TLS_HANDSHAKE_FAILED",
                    format!("TLS handshake failed: {err}"),
                ));
            }
        }
    }

    Ok(StreamOwned::new(conn, stream))
}

/// Verify a signed runtime distribution using the project's existing crypto provider.
pub fn verify_distribution(
    key: &[u8; 32],
    message: &[u8],
    signature: &[u8],
) -> Result<(), LumenError> {
    let provider = rustls::crypto::ring::default_provider();
    let verified = provider
        .signature_verification_algorithms
        .mapping
        .iter()
        .any(|(scheme, algorithms)| {
            *scheme == rustls::SignatureScheme::ED25519
                && algorithms
                    .iter()
                    .any(|algorithm| algorithm.verify_signature(key, message, signature).is_ok())
        });
    if verified {
        Ok(())
    } else {
        Err(record(
            ErrorTier::High,
            Subsystem::Engine,
            "UPDATE_SIGNATURE",
            "distribution signature rejected",
        ))
    }
}
