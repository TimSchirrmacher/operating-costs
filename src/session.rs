//! Prüft das Sitzungs-Cookie, das der Service auth nach der Anmeldung über den Identity
//! Provider setzt. Inhalt base64url-kodiert, dahinter ein HMAC-SHA256 mit SESSION_SECRET.

use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

const SESSION_COOKIE: &str = "__Host-immobilien_session";

fn mac(secret: &[u8], purpose: &str, payload: &str) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret).expect("HMAC akzeptiert Schlüssel jeder Länge");
    mac.update(purpose.as_bytes());
    mac.update(b".");
    mac.update(payload.as_bytes());
    mac
}

/// Inhalt eines Cookies, wenn die Signatur stimmt. Der Vergleich dauert immer gleich lang.
fn verify(secret: &[u8], purpose: &str, value: &str) -> Option<String> {
    let (payload, tag) = value.split_once('.')?;
    let tag = URL_SAFE_NO_PAD.decode(tag).ok()?;
    mac(secret, purpose, payload).verify_slice(&tag).ok()?;
    String::from_utf8(URL_SAFE_NO_PAD.decode(payload).ok()?).ok()
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

/// Gültige, nicht abgelaufene Sitzung. Inhalt: "Ablauf\nBenutzer-ID\nName"
pub fn is_valid(secret: &[u8], headers: &HeaderMap) -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    cookie(headers, SESSION_COOKIE)
        .and_then(|value| verify(secret, "session", value))
        .and_then(|content| content.split('\n').next()?.parse::<u64>().ok())
        .is_some_and(|expires| expires > now)
}

/// Prozentkodierung für Adressen: alles außer A-Z a-z 0-9 - . _ ~ /
pub fn encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef";

    fn headers(content: &str, purpose: &str, secret: &[u8]) -> HeaderMap {
        let payload = URL_SAFE_NO_PAD.encode(content);
        let tag = URL_SAFE_NO_PAD.encode(mac(secret, purpose, &payload).finalize().into_bytes());
        let mut headers = HeaderMap::new();
        let value = format!("x=1; {SESSION_COOKIE}={payload}.{tag}");
        headers.insert(header::COOKIE, value.parse().unwrap());
        headers
    }

    #[test]
    fn checks_signature_purpose_and_expiry() {
        assert!(is_valid(
            SECRET,
            &headers("99999999999\nu\nTim", "session", SECRET)
        ));
        assert!(!is_valid(SECRET, &headers("1\nu\nTim", "session", SECRET)));
        assert!(!is_valid(
            SECRET,
            &headers("99999999999\nu", "login", SECRET)
        ));
        let other = b"another secret with at least 32 bytes";
        assert!(!is_valid(
            SECRET,
            &headers("99999999999\nu\nTim", "session", other)
        ));
        assert!(!is_valid(SECRET, &HeaderMap::new()));
    }

    #[test]
    fn encodes_paths() {
        assert_eq!(
            encode("/umsaetze/?suche=a b&von=1"),
            "/umsaetze/%3Fsuche%3Da%20b%26von%3D1"
        );
    }
}
