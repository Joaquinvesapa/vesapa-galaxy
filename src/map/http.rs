use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub trait DeadlineRead: Read {
    fn set_remaining_timeout(&mut self, remaining: Duration) -> io::Result<()>;
}

impl DeadlineRead for TcpStream {
    fn set_remaining_timeout(&mut self, remaining: Duration) -> io::Result<()> {
        self.set_read_timeout(Some(remaining))
    }
}

/// The name of the auth cookie of the server on `port`. Cookies are not kept apart by port, so a
/// fixed name would let a second server (another `--port`, or a restart) overwrite the first one's.
pub fn cookie_name(port: u16) -> String {
    format!("vesapa_galaxy_map_{port}")
}
pub const MAX_HEADER_BYTES: usize = 8192;
pub const MAX_HEADERS: usize = 64;
pub const MAX_TARGET_BYTES: usize = 2048;
pub const MAX_BODY_BYTES: usize = 4096;
/// `POST /design` carries a comment of up to 2000 characters.
pub const MAX_DESIGN_BODY_BYTES: usize = 12 * 1024;

pub const CSP_HEADER: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
/// What an artboard gets instead of [`CSP_HEADER`]: HTML of an agent, in a sandbox without scripts
/// and without network, that only the map can frame.
pub const ARTBOARD_CSP_HEADER: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; form-action 'none'; base-uri 'none'; frame-ancestors 'self'";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    Empty,
    Timeout,
    HeadersTooLarge,
    UriTooLong,
    BodyTooLarge,
    Malformed(&'static str),
    Io(io::ErrorKind),
}

impl HttpRequest {
    pub fn header_values<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a str> {
        self.headers
            .iter()
            .filter(move |(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn single_header(&self, name: &str) -> Option<&str> {
        let mut iter = self.header_values(name);
        let first = iter.next()?;
        if iter.next().is_some() {
            return None;
        }
        Some(first)
    }
}

/// Reads and strictly validates a single HTTP/1.x request from `reader` within size caps.
pub fn read_request<R: Read>(reader: &mut R) -> Result<HttpRequest, ParseError> {
    read_request_inner(reader, None, |_, _| {})
}

/// Reads and strictly validates a single HTTP/1.x request enforcing a TOTAL deadline across
/// the entire request (headers and body combined) so a byte-at-a-time slow client cannot hold
/// a connection open indefinitely.
pub fn read_request_with_timeout<R: DeadlineRead>(
    reader: &mut R,
    total_timeout: Duration,
) -> Result<HttpRequest, ParseError> {
    let deadline = Instant::now() + total_timeout;
    read_request_inner(reader, Some(deadline), |r, rem| {
        let _ = r.set_remaining_timeout(rem);
    })
}

fn read_request_inner<R: Read>(
    reader: &mut R,
    deadline: Option<Instant>,
    mut set_timeout: impl FnMut(&mut R, Duration),
) -> Result<HttpRequest, ParseError> {
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];

    let header_end = loop {
        if let Some(pos) = find_crlf_crlf(&buf) {
            break pos;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(ParseError::HeadersTooLarge);
        }
        if let Some(dl) = deadline {
            let Some(remaining) = dl.checked_duration_since(Instant::now()) else {
                return Err(ParseError::Timeout);
            };
            if remaining.is_zero() {
                return Err(ParseError::Timeout);
            }
            set_timeout(reader, remaining);
        }
        let max_read = (MAX_HEADER_BYTES - buf.len() + 4).min(chunk.len());
        match reader.read(&mut chunk[..max_read]) {
            Ok(0) => {
                if buf.is_empty() {
                    return Err(ParseError::Empty);
                }
                return Err(ParseError::Malformed(
                    "unexpected EOF before end of headers",
                ));
            }
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if find_crlf_crlf(&buf).is_none() && buf.len() > MAX_HEADER_BYTES {
                    return Err(ParseError::HeadersTooLarge);
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(ParseError::Timeout);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(ParseError::Io(err.kind())),
        }
    };

    if header_end > MAX_HEADER_BYTES {
        return Err(ParseError::HeadersTooLarge);
    }

    let header_bytes = &buf[..header_end];
    if header_bytes.contains(&0) {
        return Err(ParseError::Malformed("NUL byte in headers"));
    }

    let header_str = std::str::from_utf8(header_bytes)
        .map_err(|_| ParseError::Malformed("non-UTF-8 headers"))?;

    let mut lines = header_str.split("\r\n");
    let request_line = lines
        .next()
        .ok_or(ParseError::Malformed("missing request line"))?;
    if request_line.contains('\r') || request_line.contains('\n') {
        return Err(ParseError::Malformed("bare CR/LF in request line"));
    }

    let mut parts = request_line.split(' ');
    let method = parts
        .next()
        .ok_or(ParseError::Malformed("missing method"))?;
    let target = parts
        .next()
        .ok_or(ParseError::Malformed("missing target"))?;
    let version = parts
        .next()
        .ok_or(ParseError::Malformed("missing HTTP version"))?;
    if parts.next().is_some() {
        return Err(ParseError::Malformed("extra tokens in request line"));
    }

    if method.is_empty() || method.len() > 16 || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(ParseError::Malformed("invalid HTTP method"));
    }
    if target.len() > MAX_TARGET_BYTES {
        return Err(ParseError::UriTooLong);
    }
    if !target.starts_with('/') || target.bytes().any(|b| !(0x21..0x7f).contains(&b)) {
        return Err(ParseError::Malformed("invalid request target"));
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(ParseError::Malformed("unsupported HTTP version"));
    }

    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (target.to_string(), None),
    };

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut host_count = 0usize;
    let mut origin_count = 0usize;
    let mut content_length: Option<usize> = None;

    for line in lines {
        if line.is_empty() {
            continue;
        }
        if line.contains('\r') || line.contains('\n') {
            return Err(ParseError::Malformed("bare CR/LF in header"));
        }
        if headers.len() >= MAX_HEADERS {
            return Err(ParseError::HeadersTooLarge);
        }
        let Some((raw_name, raw_val)) = line.split_once(':') else {
            return Err(ParseError::Malformed("header missing colon"));
        };
        if raw_name.is_empty() || !raw_name.bytes().all(is_http_tchar) {
            return Err(ParseError::Malformed("invalid header name"));
        }
        let val = raw_val.trim_matches(|c| c == ' ' || c == '\t');
        if val.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err(ParseError::Malformed("control character in header value"));
        }

        let name = raw_name.to_ascii_lowercase();
        if name == "host" {
            host_count += 1;
            if host_count > 1 {
                return Err(ParseError::Malformed("duplicate Host header"));
            }
        } else if name == "origin" {
            origin_count += 1;
            if origin_count > 1 {
                return Err(ParseError::Malformed("duplicate Origin header"));
            }
        } else if name == "transfer-encoding" {
            return Err(ParseError::Malformed("Transfer-Encoding is not supported"));
        } else if name == "content-length" {
            if content_length.is_some() {
                return Err(ParseError::Malformed("duplicate Content-Length header"));
            }
            if val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ParseError::Malformed("invalid Content-Length"));
            }
            let parsed = val.parse::<usize>().map_err(|_| ParseError::BodyTooLarge)?;
            let limit = match path.as_str() {
                "/design" => MAX_DESIGN_BODY_BYTES,
                _ => MAX_BODY_BYTES,
            };
            if parsed > limit {
                return Err(ParseError::BodyTooLarge);
            }
            content_length = Some(parsed);
        }

        headers.push((name, val.to_string()));
    }

    let expected_body = content_length.unwrap_or(0);
    if matches!(method, "GET" | "HEAD") && expected_body > 0 {
        return Err(ParseError::Malformed("GET/HEAD request with body"));
    }

    let body_start = header_end + 4;
    let already_read = &buf[body_start..];
    let mut body = Vec::with_capacity(expected_body);
    if expected_body > 0 {
        let take = already_read.len().min(expected_body);
        body.extend_from_slice(&already_read[..take]);
        while body.len() < expected_body {
            if let Some(dl) = deadline {
                let Some(remaining) = dl.checked_duration_since(Instant::now()) else {
                    return Err(ParseError::Timeout);
                };
                if remaining.is_zero() {
                    return Err(ParseError::Timeout);
                }
                set_timeout(reader, remaining);
            }
            let need = (expected_body - body.len()).min(chunk.len());
            match reader.read(&mut chunk[..need]) {
                Ok(0) => {
                    return Err(ParseError::Malformed("unexpected EOF in request body"));
                }
                Ok(n) => body.extend_from_slice(&chunk[..n]),
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(ParseError::Timeout);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(ParseError::Io(err.kind())),
            }
        }
    }

    Ok(HttpRequest {
        method: method.to_string(),
        path,
        query,
        headers,
        body,
    })
}

pub fn validate_host(req: &HttpRequest, port: u16) -> bool {
    let Some(host) = req.single_header("host") else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    lower == format!("127.0.0.1:{port}") || lower == format!("localhost:{port}")
}

pub fn validate_origin(req: &HttpRequest, port: u16) -> bool {
    let Some(origin) = req.single_header("origin") else {
        return false;
    };
    let lower = origin.to_ascii_lowercase();
    lower == format!("http://127.0.0.1:{port}") || lower == format!("http://localhost:{port}")
}

pub fn is_json_content_type(req: &HttpRequest) -> bool {
    let Some(ct) = req.single_header("content-type") else {
        return false;
    };
    let media_type = ct.split(';').next().unwrap_or("").trim();
    media_type.eq_ignore_ascii_case("application/json")
}

/// Whether the body is a JSON object. A derived `Deserialize` also reads a struct from an array,
/// and no route takes one.
pub fn is_json_object(body: &[u8]) -> bool {
    body.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{')
}

/// Extracts `k=<token>` only when the query string is strictly `k=<value>` with no extra params.
pub fn query_token(req: &HttpRequest) -> Option<&str> {
    let q = req.query.as_deref()?;
    let val = q.strip_prefix("k=")?;
    if val.is_empty() || val.contains('&') || val.contains('=') {
        return None;
    }
    Some(val)
}

pub fn has_valid_cookie(req: &HttpRequest, cookie_name: &str, expected_token: &str) -> bool {
    for raw_header in req.header_values("cookie") {
        for pair in raw_header.split(';') {
            let pair = pair.trim();
            if let Some((name, val)) = pair.split_once('=')
                && name.trim() == cookie_name
                && constant_time_eq(val.trim().as_bytes(), expected_token.as_bytes())
            {
                return true;
            }
        }
    }
    false
}

/// Constant-time equality for secret tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let len_diff = a.len() ^ b.len();
    let max_len = a.len().max(b.len());
    let mut diff = len_diff;
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

pub fn write_response<W: Write>(
    writer: &mut W,
    status_code: u16,
    reason: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<()> {
    write_response_with_csp(
        writer,
        status_code,
        reason,
        content_type,
        CSP_HEADER,
        extra_headers,
        body,
    )
}

/// [`write_response`] with another content policy in place of the one of the map.
pub fn write_response_with_csp<W: Write>(
    writer: &mut W,
    status_code: u16,
    reason: &str,
    content_type: &str,
    csp: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status_code} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Content-Security-Policy: {csp}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes())?;
    if !body.is_empty() {
        writer.write_all(body)?;
    }
    writer.flush()
}

pub fn write_sse_headers<W: Write>(writer: &mut W) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/event-stream; charset=utf-8\r\n\
         Content-Security-Policy: {CSP_HEADER}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Cache-Control: no-store\r\n\
         X-Accel-Buffering: no\r\n\
         Connection: keep-alive\r\n\r\n"
    );
    writer.write_all(head.as_bytes())?;
    writer.flush()
}

pub fn write_json<W: Write>(
    writer: &mut W,
    status_code: u16,
    reason: &str,
    body: &str,
) -> io::Result<()> {
    write_response(
        writer,
        status_code,
        reason,
        "application/json; charset=utf-8",
        &[],
        body.as_bytes(),
    )
}

pub fn write_plain_error<W: Write>(
    writer: &mut W,
    status_code: u16,
    reason: &str,
    extra_headers: &[(&str, &str)],
    msg: &str,
) -> io::Result<()> {
    write_response(
        writer,
        status_code,
        reason,
        "text/plain; charset=utf-8",
        extra_headers,
        msg.as_bytes(),
    )
}

fn find_crlf_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn is_http_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn test_read_request_valid_get_and_post() {
        let raw = b"GET /?k=abc123 HTTP/1.1\r\nHost: 127.0.0.1:4747\r\nCookie: a=1; vesapa_galaxy_map=old; vesapa_galaxy_map_4747=abc123\r\n\r\n";
        let req = read_request(&mut Cursor::new(&raw[..])).unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/");
        assert_eq!(query_token(&req), Some("abc123"));
        assert!(validate_host(&req, 4747));
        assert!(has_valid_cookie(&req, &cookie_name(4747), "abc123"));
        assert!(!has_valid_cookie(&req, &cookie_name(4747), "wrong"));
        assert!(!has_valid_cookie(&req, &cookie_name(4748), "abc123"));
        assert!(!has_valid_cookie(&req, "vesapa_galaxy_map", "abc123"));

        let post = b"POST /open HTTP/1.1\r\nHost: localhost:4747\r\nOrigin: http://localhost:4747\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 15\r\n\r\n{\"slug\":\"demo\"}";
        let req2 = read_request(&mut Cursor::new(&post[..])).unwrap();
        assert_eq!(req2.method, "POST");
        assert_eq!(req2.path, "/open");
        assert!(validate_host(&req2, 4747));
        assert!(validate_origin(&req2, 4747));
        assert!(is_json_content_type(&req2));
        assert_eq!(req2.body, br#"{"slug":"demo"}"#);
    }

    #[test]
    fn test_read_request_rejects_oversized_and_malformed_and_smuggled() {
        // Oversized headers
        let huge_hdr = format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:4747\r\nX-Pad: {}\r\n\r\n",
            "a".repeat(MAX_HEADER_BYTES + 10)
        );
        assert_eq!(
            read_request(&mut Cursor::new(huge_hdr.as_bytes())),
            Err(ParseError::HeadersTooLarge)
        );

        // Oversized body (> 4 KiB)
        let huge_body = format!(
            "POST /open HTTP/1.1\r\nHost: 127.0.0.1:4747\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        assert_eq!(
            read_request(&mut Cursor::new(huge_body.as_bytes())),
            Err(ParseError::BodyTooLarge)
        );

        // Duplicate Host header
        let dup_host = b"GET / HTTP/1.1\r\nHost: 127.0.0.1:4747\r\nHost: evil.com\r\n\r\n";
        assert!(matches!(
            read_request(&mut Cursor::new(&dup_host[..])),
            Err(ParseError::Malformed(_))
        ));

        // Transfer-Encoding smuggling rejected
        let te = b"POST /open HTTP/1.1\r\nHost: 127.0.0.1:4747\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
        assert!(matches!(
            read_request(&mut Cursor::new(&te[..])),
            Err(ParseError::Malformed(_))
        ));

        // Space in header name rejected
        let bad_name = b"GET / HTTP/1.1\r\nHost : 127.0.0.1:4747\r\n\r\n";
        assert!(matches!(
            read_request(&mut Cursor::new(&bad_name[..])),
            Err(ParseError::Malformed(_))
        ));

        // Absolute URL target rejected
        let abs_uri = b"GET http://127.0.0.1:4747/ HTTP/1.1\r\nHost: 127.0.0.1:4747\r\n\r\n";
        assert!(matches!(
            read_request(&mut Cursor::new(&abs_uri[..])),
            Err(ParseError::Malformed(_))
        ));

        // NUL byte rejected
        let nul = b"GET /\0 HTTP/1.1\r\nHost: 127.0.0.1:4747\r\n\r\n";
        assert!(matches!(
            read_request(&mut Cursor::new(&nul[..])),
            Err(ParseError::Malformed(_))
        ));
    }

    #[test]
    fn test_host_and_origin_validation() {
        let make_req = |host: &str, origin: Option<&str>| {
            let mut headers = vec![("host".to_string(), host.to_string())];
            if let Some(o) = origin {
                headers.push(("origin".to_string(), o.to_string()));
            }
            HttpRequest {
                method: "POST".to_string(),
                path: "/open".to_string(),
                query: None,
                headers,
                body: Vec::new(),
            }
        };

        assert!(validate_host(&make_req("127.0.0.1:4747", None), 4747));
        assert!(validate_host(&make_req("localhost:4747", None), 4747));
        assert!(validate_host(&make_req("LOCALHOST:4747", None), 4747));
        assert!(!validate_host(&make_req("127.0.0.1:9999", None), 4747));
        assert!(!validate_host(&make_req("evil.com:4747", None), 4747));
        assert!(!validate_host(&make_req("localhost", None), 4747));

        assert!(validate_origin(
            &make_req("127.0.0.1:4747", Some("http://127.0.0.1:4747")),
            4747
        ));
        assert!(validate_origin(
            &make_req("127.0.0.1:4747", Some("http://localhost:4747")),
            4747
        ));
        assert!(!validate_origin(&make_req("127.0.0.1:4747", None), 4747));
        assert!(!validate_origin(
            &make_req("127.0.0.1:4747", Some("https://127.0.0.1:4747")),
            4747
        ));
        assert!(!validate_origin(
            &make_req("127.0.0.1:4747", Some("http://127.0.0.1:4747.evil.com")),
            4747
        ));
        assert!(!validate_origin(
            &make_req("127.0.0.1:4747", Some("null")),
            4747
        ));
    }

    #[test]
    fn test_constant_time_eq() {
        assert!(constant_time_eq(b"abcdef", b"abcdef"));
        assert!(!constant_time_eq(b"abcdef", b"abcdeg"));
        assert!(!constant_time_eq(b"abcdef", b"abcde"));
        assert!(!constant_time_eq(b"", b"a"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn test_read_request_total_deadline_stops_slow_byte_trickle() {
        struct TrickleReader {
            data: Vec<u8>,
            pos: usize,
            per_byte_delay: Duration,
            last_timeout: Option<Duration>,
        }
        impl Read for TrickleReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.pos >= self.data.len() {
                    return Ok(0);
                }
                std::thread::sleep(self.per_byte_delay);
                buf[0] = self.data[self.pos];
                self.pos += 1;
                Ok(1)
            }
        }
        impl DeadlineRead for TrickleReader {
            fn set_remaining_timeout(&mut self, remaining: Duration) -> io::Result<()> {
                self.last_timeout = Some(remaining);
                Ok(())
            }
        }

        // 1 byte every 25ms across a ~60-byte request would take ~1.5s, well past a 120ms total deadline,
        // even though each individual read takes only 25ms.
        let raw =
            b"POST /open HTTP/1.1\r\nHost: 127.0.0.1:4747\r\nContent-Length: 10\r\n\r\n{\"slug\":1}"
                .to_vec();
        let mut reader = TrickleReader {
            data: raw,
            pos: 0,
            per_byte_delay: Duration::from_millis(25),
            last_timeout: None,
        };
        let start = Instant::now();
        let err = read_request_with_timeout(&mut reader, Duration::from_millis(120)).unwrap_err();
        assert_eq!(err, ParseError::Timeout);
        assert!(start.elapsed() < Duration::from_millis(500));
        assert!(reader.last_timeout.is_some());
    }
}
