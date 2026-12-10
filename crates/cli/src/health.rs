//! Minimal `GET /health` probe over a plain loopback TCP socket.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::Duration;

/// What a healthy daemon reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Health {
    pub daemon_id: String,
    /// Missing on daemons built before the launcher.
    pub pid: Option<u32>,
}

/// Returns the daemon's health when it answers `200 {"status":"ok",...}`
/// within `timeout`; any other outcome is `None`.
pub fn probe(host: IpAddr, port: u16, timeout: Duration) -> Option<Health> {
    let addr = SocketAddr::new(host, port);
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    let request = format!("GET /health HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut response = Vec::new();
    stream.take(64 * 1024).read_to_end(&mut response).ok()?;
    parse(&response)
}

fn parse(response: &[u8]) -> Option<Health> {
    let text = std::str::from_utf8(response).ok()?;
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status = head.lines().next()?;
    if status.split_whitespace().nth(1)? != "200" {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    if value.get("status")?.as_str()? != "ok" {
        return None;
    }
    Some(Health {
        daemon_id: value.get("daemon_id")?.as_str()?.to_string(),
        pid: value
            .get("pid")
            .and_then(serde_json::Value::as_u64)
            .and_then(|p| u32::try_from(p).ok()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, TcpListener};

    #[test]
    fn parses_a_healthy_response() {
        let raw = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"status\":\"ok\",\"version\":\"1\",\"daemon_id\":\"d1\",\"pid\":42}";
        assert_eq!(
            parse(raw),
            Some(Health {
                daemon_id: "d1".into(),
                pid: Some(42)
            })
        );
    }

    #[test]
    fn rejects_other_statuses_and_foreign_bodies() {
        assert_eq!(parse(b"HTTP/1.1 404 Not Found\r\n\r\n{}"), None);
        assert_eq!(parse(b"HTTP/1.1 200 OK\r\n\r\n<html>"), None);
        assert_eq!(parse(b"HTTP/1.1 200 OK\r\n\r\n{\"status\":\"ok\"}"), None);
        assert_eq!(parse(b"garbage"), None);
    }

    #[test]
    fn a_silent_listener_times_out_quickly() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let started = std::time::Instant::now();
        assert_eq!(
            probe(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                port,
                Duration::from_millis(200)
            ),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(listener);
        assert_eq!(
            probe(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                port,
                Duration::from_millis(200)
            ),
            None
        );
    }
}
