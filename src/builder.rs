//! Schickt LaTeX an den Service latex-builder und bekommt das PDF zurück. Ein kleiner
//! HTTP/1.1-Client genügt: eine Anfrage je Verbindung im internen Netz.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

/// Bauen dauert bei mehreren LaTeX-Läufen ein paar Sekunden, der Builder bricht nach 60 ab
const TIMEOUT: Duration = Duration::from_secs(90);
const MAX_RESPONSE: usize = 32 * 1024 * 1024;

pub enum BuildError {
    /// LaTeX-Fehler mit Auszug aus dem Log
    Latex(String),
    Other(anyhow::Error),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Latex(log) => write!(f, "LaTeX-Fehler:\n{log}"),
            Self::Other(error) => write!(f, "LaTeX-Builder nicht erreichbar: {error:#}"),
        }
    }
}

pub struct Builder {
    host: String,
    port: u16,
}

impl Builder {
    /// "http://latex-builder:8080"
    pub fn new(url: &str) -> Result<Self> {
        let rest = url
            .strip_prefix("http://")
            .ok_or_else(|| anyhow!("LATEX_BUILDER_URL muss mit http:// beginnen"))?;
        let authority = rest.trim_end_matches('/');
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, port.parse().context("LATEX_BUILDER_URL: Port")?),
            None => (authority, 80),
        };
        if host.is_empty() || host.contains('/') {
            bail!("LATEX_BUILDER_URL ist ungültig");
        }
        Ok(Self {
            host: host.to_owned(),
            port,
        })
    }

    /// Baut `main.tex` zu einem PDF
    pub async fn build(&self, tex: &str) -> Result<Vec<u8>, BuildError> {
        let (status, body) = timeout(TIMEOUT, self.post(tex))
            .await
            .map_err(|_| BuildError::Other(anyhow!("keine Antwort nach {TIMEOUT:?}")))?
            .map_err(BuildError::Other)?;
        match status {
            200 => Ok(body),
            422 => Err(BuildError::Latex(
                String::from_utf8_lossy(&body).into_owned(),
            )),
            _ => Err(BuildError::Other(anyhow!(
                "Antwort {status}: {}",
                String::from_utf8_lossy(&body)
            ))),
        }
    }

    async fn post(&self, tex: &str) -> Result<(u16, Vec<u8>)> {
        let boundary = "----rent-letters-7d1f0c2b9a";
        let mut body = Vec::with_capacity(tex.len() + 256);
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"main.tex\"; filename=\"main.tex\"\r\n\
                 Content-Type: text/x-tex\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(tex.as_bytes());
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let head = format!(
            "POST /build HTTP/1.1\r\nHost: {}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            self.host,
            body.len()
        );

        let mut stream = TcpStream::connect((self.host.as_str(), self.port))
            .await
            .with_context(|| format!("{}:{}", self.host, self.port))?;
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&body).await?;
        let mut response = Vec::new();
        (&mut stream)
            .take(MAX_RESPONSE as u64 + 1)
            .read_to_end(&mut response)
            .await?;
        if response.len() > MAX_RESPONSE {
            bail!("Antwort zu groß");
        }
        parse_response(&response)
    }
}

/// Statuscode und Inhalt einer HTTP/1.1-Antwort, auch mit Transfer-Encoding: chunked
fn parse_response(response: &[u8]) -> Result<(u16, Vec<u8>)> {
    let end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| anyhow!("unvollständige Antwort"))?;
    let head = std::str::from_utf8(&response[..end]).context("Kopf der Antwort")?;
    let body = &response[end + 4..];
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| anyhow!("Statuszeile fehlt"))?;
    let mut chunked = false;
    let mut length = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.eq_ignore_ascii_case("chunked");
        } else if name.eq_ignore_ascii_case("content-length") {
            length = value.parse::<usize>().ok();
        }
    }
    let body = if chunked {
        dechunk(body)?
    } else if let Some(length) = length {
        body.get(..length)
            .ok_or_else(|| anyhow!("Antwort abgeschnitten"))?
            .to_vec()
    } else {
        body.to_vec()
    };
    Ok((status, body))
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_end = data
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| anyhow!("Chunk unvollständig"))?;
        let size_text = std::str::from_utf8(&data[..line_end])?;
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).context("Chunk-Größe")?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(body);
        }
        let chunk = data
            .get(..size)
            .ok_or_else(|| anyhow!("Chunk abgeschnitten"))?;
        body.extend_from_slice(chunk);
        data = data.get(size + 2..).unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_responses() {
        let plain = b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\nPDFxyz";
        assert_eq!(parse_response(plain).unwrap(), (200, b"PDF".to_vec()));
        let chunked =
            b"HTTP/1.1 422 Unprocessable\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nFehl\r\n2\r\ner\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked).unwrap(), (422, b"Fehler".to_vec()));
        assert!(Builder::new("http://latex-builder:8080").is_ok());
        assert!(Builder::new("https://x").is_err());
    }
}
