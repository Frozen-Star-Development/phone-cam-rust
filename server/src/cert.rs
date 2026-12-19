// Самоподписанный сертификат для HTTPS-порта (порт ensure_cert из server.py).
use std::fs;
use std::net::IpAddr;
use std::path::Path;

use rcgen::{CertificateParams, KeyPair, SanType};

pub struct CertPair {
    pub cert_pem: String,
    pub key_pem: String,
}

pub fn ensure_cert(base: &Path, lan_ip: Option<&str>) -> Result<CertPair, String> {
    let cert_path = base.join("cert.pem");
    let key_path = base.join("key.pem");
    if let (Ok(c), Ok(k)) = (fs::read_to_string(&cert_path), fs::read_to_string(&key_path)) {
        if !c.is_empty() && !k.is_empty() {
            return Ok(CertPair {
                cert_pem: c,
                key_pem: k,
            });
        }
    }

    let key = KeyPair::generate().map_err(|e| e.to_string())?;
    let mut params =
        CertificateParams::new(vec!["localhost".to_string()]).map_err(|e| e.to_string())?;

    let mut sans: Vec<SanType> = Vec::new();
    sans.push(SanType::DnsName("localhost".try_into().map_err(|e| format!("{:?}", e))?));
    if let Ok(hostname) = std::env::var("COMPUTERNAME") {
        if !hostname.is_empty() {
            if let Ok(d) = format!("{}.local", hostname).try_into() {
                sans.push(SanType::DnsName(d));
            }
        }
    }
    if let Some(ip) = lan_ip {
        if let Ok(a) = ip.parse::<IpAddr>() {
            sans.push(SanType::IpAddress(a));
        }
    }
    sans.push(SanType::IpAddress(
        "127.0.0.1".parse::<IpAddr>().unwrap(),
    ));
    params.subject_alt_names = sans;

    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    let cert_pem = cert.pem();
    let key_pem = key.serialize_pem();

    fs::write(&cert_path, &cert_pem).map_err(|e| e.to_string())?;
    fs::write(&key_path, &key_pem).map_err(|e| e.to_string())?;
    Ok(CertPair { cert_pem, key_pem })
}

/// TLS-конфигурация сервера из PEM-сертификата и ключа.
pub fn server_config(pair: &CertPair) -> Result<std::sync::Arc<rustls::ServerConfig>, String> {
    use rustls::pki_types::CertificateDer;

    let mut reader = std::io::Cursor::new(pair.cert_pem.as_bytes());
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if certs.is_empty() {
        return Err("сертификат пуст".to_string());
    }
    let mut key_reader = std::io::Cursor::new(pair.key_pem.as_bytes());
    let key = rustls_pemfile::private_key(&mut key_reader)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "ключ пуст".to_string())?
        .clone_key();

    let cfg = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| e.to_string())?
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .map_err(|e| e.to_string())?;
    Ok(std::sync::Arc::new(cfg))
}