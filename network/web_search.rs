//! Authenticated outbound HTTPS access to the public GitHub repository search.
use alloc::{format, string::{String, ToString}, vec, vec::Vec};
use embedded_io::{ErrorKind, ErrorType, Read, Write};
use embedded_tls::{
    blocking::TlsConnection, Aes128GcmSha256, CertificateEntryRef,
    CertificateRef, CertificateVerifyRef, CryptoProvider, Sha256, SignatureScheme, TlsConfig,
    TlsContext, TlsError, TlsVerifier,
};
use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use rand_chacha::ChaCha20Rng;
use rand_core::SeedableRng;
use rsa::{pkcs1::DecodeRsaPublicKey, RsaPublicKey};
use x509_cert::der::{Decode, Encode};

use crate::{arch::timer, filesystem::vfs, scheduler, security::{csprng, sha256::sha256}};
use super::tcp::TcpState;

const HOST: &str = "api.github.com";
const MAX_RESPONSE: usize = 96 * 1024;
static SEARCH: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

#[derive(Debug)]
pub enum SearchError {
    Query,
    Pin,
    Connection,
    Tls,
    Response,
    RateLimit,
}

struct Socket {
    id: usize,
    deadline: u64,
}

impl Drop for Socket {
    fn drop(&mut self) {
        super::tcp_close(self.id);
    }
}

impl ErrorType for Socket {
    type Error = ErrorKind;
}

impl Read for Socket {
    fn read(&mut self, out: &mut [u8]) -> Result<usize, ErrorKind> {
        if out.is_empty() {
            return Ok(0);
        }
        while timer::uptime_ms() < self.deadline {
            let count = super::tcp_recv(self.id, out);
            if count > 0 {
                return Ok(count);
            }
            if matches!(super::tcp_state(self.id), None | Some(TcpState::Closed | TcpState::CloseWait)) {
                return Ok(0);
            }
            scheduler::sleep_ms(5);
        }
        Err(ErrorKind::TimedOut)
    }
}

impl Write for Socket {
    fn write(&mut self, data: &[u8]) -> Result<usize, ErrorKind> {
        if timer::uptime_ms() >= self.deadline {
            return Err(ErrorKind::TimedOut);
        }
        if super::tcp_state(self.id) != Some(TcpState::Established) {
            return Err(ErrorKind::BrokenPipe);
        }
        super::tcp_send(self.id, data);
        Ok(data.len())
    }

    fn flush(&mut self) -> Result<(), ErrorKind> {
        Ok(())
    }
}

struct PinnedVerifier {
    pin: [u8; 32],
    key: Vec<u8>,
    transcript: Option<Sha256>,
}

impl TlsVerifier<Aes128GcmSha256> for PinnedVerifier {
    fn set_hostname_verification(&mut self, hostname: &str) -> Result<(), TlsError> {
        if hostname == HOST { Ok(()) } else { Err(TlsError::InvalidCertificate) }
    }

    fn verify_certificate(
        &mut self,
        transcript: &Sha256,
        cert: CertificateRef<'_>,
    ) -> Result<(), TlsError> {
        let Some(CertificateEntryRef::X509(leaf)) = cert.entries.first() else {
            return Err(TlsError::InvalidCertificate);
        };
        let parsed = x509_cert::Certificate::from_der(leaf).map_err(|_| TlsError::InvalidCertificate)?;
        let spki = &parsed.tbs_certificate.subject_public_key_info;
        let der = spki.to_der().map_err(|_| TlsError::InvalidCertificate)?;
        if sha256(&der) != self.pin {
            return Err(TlsError::InvalidCertificate);
        }
        self.key = spki.subject_public_key.as_bytes().ok_or(TlsError::InvalidCertificate)?.to_vec();
        self.transcript = Some(transcript.clone());
        Ok(())
    }

    fn verify_signature(&mut self, proof: CertificateVerifyRef<'_>) -> Result<(), TlsError> {
        use rsa::sha2::Digest;
        let hash = self.transcript.take().ok_or(TlsError::InvalidSignature)?.finalize();
        let mut message = vec![b' '; 64];
        message.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
        message.extend_from_slice(&hash);
        let invalid = |_| TlsError::InvalidSignature;
        match proof.signature_scheme {
            SignatureScheme::EcdsaSecp256r1Sha256 => {
                let key = VerifyingKey::from_sec1_bytes(&self.key).map_err(invalid)?;
                let sig = Signature::from_der(proof.signature).map_err(invalid)?;
                key.verify(&message, &sig).map_err(invalid)
            }
            SignatureScheme::RsaPssRsaeSha256 => {
                let key = RsaPublicKey::from_pkcs1_der(&self.key).map_err(|_| TlsError::InvalidSignature)?;
                let sig = rsa::pss::Signature::try_from(proof.signature).map_err(|_| TlsError::InvalidSignature)?;
                rsa::pss::VerifyingKey::<Sha256>::new(key).verify(&message, &sig).map_err(invalid)
            }
            _ => Err(TlsError::InvalidSignatureScheme),
        }
    }
}

struct Provider {
    rng: ChaCha20Rng,
    verifier: PinnedVerifier,
}

impl CryptoProvider for Provider {
    type CipherSuite = Aes128GcmSha256;
    type Signature = p256::ecdsa::DerSignature;
    fn rng(&mut self) -> impl embedded_tls::CryptoRngCore {
        &mut self.rng
    }
    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Self::CipherSuite>, TlsError> {
        Ok(&mut self.verifier)
    }
}

fn public_query(query: &str) -> Result<String, SearchError> {
    let query = query.trim();
    if query.is_empty() || query.len() > 80 || !query.bytes().all(|byte|
        byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'.' | b'-' | b'_' | b'+'))
    {
        return Err(SearchError::Query);
    }
    Ok(query.replace('+', "%2B").replace(' ', "+"))
}

fn pinned_key() -> Result<[u8; 32], SearchError> {
    let file = vfs::read_disk_file_with_limit("/disk/GITHUB.PIN", 66).map_err(|_| SearchError::Pin)?;
    let hex = core::str::from_utf8(&file).map_err(|_| SearchError::Pin)?.trim();
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(SearchError::Pin);
    }
    let mut pin = [0; 32];
    for (index, value) in pin.iter_mut().enumerate() {
        *value = u8::from_str_radix(&hex[2 * index..2 * index + 2], 16).map_err(|_| SearchError::Pin)?;
    }
    Ok(pin)
}

fn response_body(raw: &[u8]) -> Result<Vec<u8>, SearchError> {
    let end = raw.windows(4).position(|part| part == b"\r\n\r\n").ok_or(SearchError::Response)?;
    let headers = core::str::from_utf8(&raw[..end]).map_err(|_| SearchError::Response)?;
    let mut lines = headers.split("\r\n");
    match lines.next().and_then(|line| line.split_ascii_whitespace().nth(1)) {
        Some("200") => {}
        Some("403" | "429") => return Err(SearchError::RateLimit),
        _ => return Err(SearchError::Response),
    }
    let mut body = &raw[end + 4..];
    let mut content_length = None;
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("transfer-encoding") {
                if !value.trim().eq_ignore_ascii_case("chunked") {
                    return Err(SearchError::Response);
                }
                chunked = true;
            } else if name.eq_ignore_ascii_case("content-length") {
                content_length = Some(value.trim().parse::<usize>().map_err(|_| SearchError::Response)?);
            }
        }
    }
    if !chunked {
        if content_length.is_some_and(|length| length != body.len()) {
            return Err(SearchError::Response);
        }
        return Ok(body.to_vec());
    }
    let mut decoded = Vec::new();
    loop {
        let line = body.windows(2).position(|part| part == b"\r\n").ok_or(SearchError::Response)?;
        let header = core::str::from_utf8(&body[..line]).map_err(|_| SearchError::Response)?;
        let length = usize::from_str_radix(header.split(';').next().unwrap_or(""), 16)
            .map_err(|_| SearchError::Response)?;
        body = &body[line + 2..];
        if length == 0 {
            return Ok(decoded);
        }
        if length > MAX_RESPONSE || body.get(length..length + 2) != Some(b"\r\n") {
            return Err(SearchError::Response);
        }
        decoded.extend_from_slice(&body[..length]);
        body = &body[length + 2..];
    }
}

pub fn search(query: &str) -> Result<String, SearchError> {
    let query = public_query(query)?;
    let pin = pinned_key()?;
    let _search = SEARCH.lock();
    let address = super::dns_resolve(HOST, 2000).ok_or(SearchError::Connection)?;
    let id = super::tcp_connect(address, 443).ok_or(SearchError::Connection)?;
    let socket = Socket { id, deadline: timer::uptime_ms() + 7000 };
    while super::tcp_state(id) == Some(TcpState::SynSent) && timer::uptime_ms() < socket.deadline {
        scheduler::sleep_ms(10);
    }
    if super::tcp_state(id) != Some(TcpState::Established) {
        return Err(SearchError::Connection);
    }
    let mut seed = [0; 32];
    csprng::fill_bytes(&mut seed).map_err(|_| SearchError::Tls)?;
    let provider = Provider {
        rng: ChaCha20Rng::from_seed(seed),
        verifier: PinnedVerifier { pin, key: Vec::new(), transcript: None },
    };
    csprng::zeroize_bytes(&mut seed);
    let mut rx = vec![0; 16640];
    let mut tx = vec![0; 4096];
    let mut tls = TlsConnection::new(socket, &mut rx, &mut tx);
    let config = TlsConfig::new().with_server_name(HOST).enable_rsa_signatures();
    tls.open(TlsContext::new(&config, provider)).map_err(|_| SearchError::Tls)?;
    let request = format!(
        "GET /search/repositories?q={}+in%3Aname%2Cdescription+is%3Apublic&per_page=3 HTTP/1.1\r\nHost: {}\r\nUser-Agent: NexOS-Control/1.0\r\nAccept: application/vnd.github+json\r\nConnection: close\r\n\r\n",
        query, HOST
    );
    tls.write_all(request.as_bytes()).map_err(|_| SearchError::Connection)?;
    tls.flush().map_err(|_| SearchError::Connection)?;
    let mut raw = Vec::new();
    let mut chunk = [0; 2048];
    loop {
        match tls.read(&mut chunk) {
            Ok(0) | Err(TlsError::ConnectionClosed) => break,
            Ok(count) if raw.len() + count <= MAX_RESPONSE => raw.extend_from_slice(&chunk[..count]),
            _ => return Err(SearchError::Response),
        }
    }
    let body = response_body(&raw)?;
    let decoded: serde_json::Value = serde_json::from_slice(&body).map_err(|_| SearchError::Response)?;
    let items = decoded["items"].as_array().ok_or(SearchError::Response)?;
    let results: Vec<_> = items.iter().filter_map(|item| {
        let name = item["full_name"].as_str()?;
        let (owner, repo) = name.split_once('/')?;
        let safe = |part: &str| !part.is_empty() && part != "." && part != ".." &&
            part.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
        (name.len() <= 150 && safe(owner) && safe(repo)).then(|| serde_json::json!({
            "name": name, "url": format!("https://github.com/{}", name),
            "description": item["description"].as_str().unwrap_or("").chars().take(240).collect::<String>()
        }))
    }).take(3).collect();
    Ok(serde_json::json!({"results": results}).to_string())
}
