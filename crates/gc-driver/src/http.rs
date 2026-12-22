//! Minimal HTTP/1.1 GET for Chrome's DevTools endpoints (`/json/version`, `/json/list`);
//! avoids pulling in a full HTTP client for two localhost calls.
//!
//! Chrome's DevTools server may keep the socket open after replying, so the body is read by
//! `Content-Length` (or chunked framing) rather than until EOF, under an overall timeout.

use gc_utils::{Error, Result};
use serde_json::Value;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

async fn fetch(host: &str, port: u16, path: &str) -> Result<Vec<u8>> {
    let mut s = TcpStream::connect((host, port)).await?;
    s.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .await?;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(h_end) = find(&buf, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..h_end]).to_ascii_lowercase();
            if !head.starts_with("http/1.1 200") && !head.starts_with("http/1.0 200") {
                return Err(Error::Driver(format!(
                    "Chrome answered {}",
                    head.lines().next().unwrap_or("")
                )));
            }
            let body = &buf[h_end + 4..];
            if head.contains("transfer-encoding: chunked") {
                if body.ends_with(b"0\r\n\r\n") {
                    return Ok(dechunk(body));
                }
            } else if let Some(len) = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
            {
                if body.len() >= len {
                    return Ok(body[..len].to_vec());
                }
            }
        }
        let n = s.read(&mut chunk).await?;
        if n == 0 {
            // EOF: whatever arrived is the body.
            return match find(&buf, b"\r\n\r\n") {
                Some(h) => Ok(buf[h + 4..].to_vec()),
                None => Err(Error::Driver("malformed HTTP response from Chrome".into())),
            };
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// GET `path` from `host:port` and parse the body as JSON.
pub async fn get_json(host: &str, port: u16, path: &str) -> Result<Value> {
    let body = tokio::time::timeout(Duration::from_secs(5), fetch(host, port, path))
        .await
        .map_err(|_| Error::Timeout(format!("GET {path} timed out")))??;
    Ok(serde_json::from_slice(&body)?)
}

fn dechunk(mut s: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(i) = find(s, b"\r\n") {
        let n = usize::from_str_radix(String::from_utf8_lossy(&s[..i]).trim(), 16).unwrap_or(0);
        let rest = &s[i + 2..];
        if n == 0 || rest.len() < n {
            break;
        }
        out.extend_from_slice(&rest[..n]);
        s = rest[n..].strip_prefix(b"\r\n").unwrap_or(&rest[n..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dechunk_works() {
        assert_eq!(
            dechunk(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"),
            b"hello world"
        );
    }
}
