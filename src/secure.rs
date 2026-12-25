//! Encryption between Laci and Laci, and with the app on a phone. TLS from rustls, with a
//! certificate that every laptop makes for itself. Nobody signs it, so the other side
//! remembers its print. The code on the screen proves that print the first time.

use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ring::{digest, hmac};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, ring as crypto, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, ServerConfig, ServerConnection, SignatureScheme, StreamOwned};

use crate::phone::random;
use crate::task::Outcome;

/// How many numbers a code has. Each is proven on its own.
pub const DIGITS: usize = 6;

/// Who this laptop is.
#[derive(Clone)]
pub struct Identity {
    pub config: Arc<ServerConfig>,
    /// SHA-256 of the certificate.
    pub print: String,
}

impl Identity {
    /// From these two files, or a new one that is written there. A new one means that every
    /// phone and laptop needs a code again.
    pub fn load(certificate: &Path, key: &Path) -> Outcome<Self> {
        if let (Ok(certificate), Ok(key)) = (fs::read(certificate), fs::read(key))
            && let Ok(old) = Self::of(certificate, key)
        {
            return Ok(old);
        }
        let (made_certificate, made_key) = Self::make()?;
        let failed = |e: io::Error| format!("Kunci laptop ini tidak bisa disimpan. ({e})");
        fs::write(key, &made_key).map_err(failed)?;
        fs::write(certificate, &made_certificate).map_err(failed)?;
        Self::of(made_certificate, made_key)
    }

    fn make() -> Outcome<(Vec<u8>, Vec<u8>)> {
        let made = rcgen::generate_simple_self_signed(vec!["laci".to_owned()]).map_err(no_key)?;
        Ok((made.cert.der().to_vec(), made.signing_key.serialize_der()))
    }

    fn of(certificate: Vec<u8>, key: Vec<u8>) -> Outcome<Self> {
        let print = print(&certificate);
        let key = PrivateKeyDer::try_from(key).map_err(no_key)?;
        let config = ServerConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().map_err(no_key)?;
        let config = config.with_no_client_auth().with_single_cert(vec![CertificateDer::from(certificate)], key).map_err(no_key)?;
        Ok(Self { config: Arc::new(config), print })
    }

    #[cfg(test)]
    pub fn new() -> Self {
        let (certificate, key) = Self::make().unwrap();
        Self::of(certificate, key).unwrap()
    }
}

fn no_key(error: impl std::fmt::Display) -> String {
    format!("Kunci laptop ini tidak bisa dibuat. ({error})")
}

/// Deprecated for having nothing against quantum computers. Neither has Android 12, and the
/// provider that does needs a C toolchain and CMake to build.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(crypto::default_provider())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn print(certificate: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, certificate).as_ref())
}

pub fn is_print(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub type SafeServer = StreamOwned<ServerConnection, TcpStream>;

/// Looks at the certificate of the other side.
#[derive(Debug)]
struct Look {
    provider: Arc<CryptoProvider>,
    wanted: Option<String>,
    seen: Mutex<String>,
}

impl ServerCertVerifier for Look {
    fn verify_server_cert(
        &self, certificate: &CertificateDer, _: &[CertificateDer], _: &ServerName, _: &[u8], _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let print = print(certificate);
        if self.wanted.as_ref().is_some_and(|wanted| *wanted != print) {
            return Err(rustls::Error::General("another laptop".into()));
        }
        *self.seen.lock().unwrap() = print;
        Ok(ServerCertVerified::assertion())
    }

    // That it also has the key of the certificate.
    fn verify_tls12_signature(&self, message: &[u8], certificate: &CertificateDer, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, certificate, signed, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], certificate: &CertificateDer, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, certificate, signed, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// Calls the laptop with this print, or whoever is there. Gives the print too.
pub fn call(mut stream: TcpStream, wanted: Option<&str>) -> io::Result<(impl Read + Write, String)> {
    let look = Arc::new(Look { provider: provider(), wanted: wanted.map(Into::into), seen: Mutex::default() });
    let config = ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().map_err(io::Error::other)?;
    let config = config.dangerous().with_custom_certificate_verifier(look.clone()).with_no_client_auth();
    let name = ServerName::try_from("laci").map_err(io::Error::other)?;
    let mut connection = ClientConnection::new(Arc::new(config), name).map_err(io::Error::other)?;
    while connection.is_handshaking() {
        connection.complete_io(&mut stream)?;
    }
    let print = look.seen.lock().unwrap().clone();
    Ok((StreamOwned::new(connection, stream), print))
}

/// Closes one number of the code in an envelope that `nonce` opens. Both sides hand over
/// their envelope before they open one, for one number after the other. Someone in between
/// has another print and can only guess, and the first wrong guess ends the code.
/// Bluetooth does the same with a typed code ("passkey entry").
pub fn seal(nonce: &str, side: &str, round: usize, digit: char, print: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, nonce.as_bytes());
    hex(hmac::sign(&key, format!("laci {side} {round} {digit} {print}").as_bytes()).as_ref())
}

pub fn nonce() -> Outcome<String> {
    let mut bytes = [0; 32];
    random(&mut bytes)?;
    Ok(hex(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_its_identity() {
        let folder = std::env::temp_dir().join(format!("laci-kunci-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (certificate, key) = (folder.join("a.der"), folder.join("b.der"));
        let first = Identity::load(&certificate, &key).unwrap().print;
        assert!(is_print(&first));
        assert_eq!(Identity::load(&certificate, &key).unwrap().print, first);
        fs::write(&key, "rusak").unwrap();
        assert_ne!(Identity::load(&certificate, &key).unwrap().print, first);
        fs::remove_dir_all(folder).unwrap();
        // Laptop.java has the same line, so both make the same envelopes.
        assert_eq!(seal("ab", "hp", 0, '1', "cd"), "c24016106801935c0f86040432a879bce8ba78ce8272207871770ff2bc91e38c");
    }
}
