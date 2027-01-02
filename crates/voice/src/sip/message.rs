//! Bounded SIP/2.0 message parser, framing helper, and serializer (RFC 3261).

/// Maximum accepted SIP message size in bytes.
pub const MAX_SIP_BYTES: usize = 16 * 1024;
/// Maximum number of header lines parsed per message.
pub const MAX_HEADERS: usize = 64;

/// Parsed SIP/2.0 message (request or response).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SipMessage {
    pub start: StartLine,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// First line of a SIP/2.0 message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartLine {
    Request { method: String, uri: String },
    Response { code: u16, reason: String },
}

impl SipMessage {
    /// Returns the first header value matching `name` (case-insensitive, supports compact names).
    pub fn header(&self, name: &str) -> Option<&str> {
        let target = canonical_name(name);
        self.headers.iter().find(|(k, _)| canonical_name(k) == target).map(|(_, v)| v.as_str())
    }

    /// Returns all header values matching `name` (case-insensitive, supports compact names).
    pub fn headers(&self, name: &str) -> Vec<&str> {
        let target = canonical_name(name);
        self.headers.iter().filter(|(k, _)| canonical_name(k) == target).map(|(_, v)| v.as_str()).collect()
    }

    /// Parses the `CSeq` header into `(sequence_number, method)`.
    pub fn cseq(&self) -> Option<(u32, &str)> {
        let raw = self.header("CSeq")?;
        let mut parts = raw.split_whitespace();
        let num: u32 = parts.next()?.parse().ok()?;
        let method = parts.next()?;
        Some((num, method))
    }

    /// Parses `received` and `rport` parameters from the top-most `Via` header.
    pub fn top_via_nat(&self) -> (Option<String>, Option<u16>) {
        let Some(via) = self.header("Via") else { return (None, None) };
        let first = via.split(',').next().unwrap_or(via);
        let mut received = None;
        let mut rport = None;
        for part in first.split(';').skip(1) {
            let part = part.trim();
            if let Some((k, v)) = part.split_once('=') {
                if k.eq_ignore_ascii_case("received") {
                    let v = v.trim();
                    if !v.is_empty() && !has_crlf(v) {
                        received = Some(v.to_string());
                    }
                } else if k.eq_ignore_ascii_case("rport")
                    && let Ok(p) = v.trim().parse::<u16>()
                    && p > 0
                {
                    rport = Some(p);
                }
            }
        }
        (received, rport)
    }

    /// Extracts the effective expires value from `Contact` `;expires=` or `Expires` header.
    pub fn expires(&self) -> Option<u32> {
        for c in self.headers("Contact") {
            for part in c.split(';').skip(1) {
                let part = part.trim();
                if let Some((k, v)) = part.split_once('=')
                    && k.eq_ignore_ascii_case("expires")
                    && let Ok(sec) = v.trim().parse::<u32>()
                {
                    return Some(sec);
                }
            }
        }
        self.header("Expires").and_then(|v| v.trim().parse::<u32>().ok())
    }

    /// Extracts `Min-Expires` or `Retry-After` seconds if present.
    pub fn header_u32(&self, name: &str) -> Option<u32> {
        let raw = self.header(name)?;
        raw.split([';', ' ']).next().and_then(|s| s.trim().parse::<u32>().ok())
    }

    /// Extracts the `branch` parameter from the top-most `Via` header.
    pub fn top_via_branch(&self) -> Option<&str> {
        let via = self.header("Via")?;
        let first = via.split(',').next().unwrap_or(via);
        for part in first.split(';').skip(1) {
            let part = part.trim();
            if let Some((k, v)) = part.split_once('=')
                && k.eq_ignore_ascii_case("branch")
            {
                return Some(v.trim());
            }
        }
        None
    }

    /// Serializes a request or response, rejecting CR/LF injection inside header values.
    pub fn encode(&self) -> Result<Vec<u8>, &'static str> {
        let mut out = Vec::with_capacity(512 + self.body.len());
        match &self.start {
            StartLine::Request { method, uri } => {
                if has_crlf(method) || has_crlf(uri) || method.is_empty() || uri.is_empty() {
                    return Err("invalid SIP request start line");
                }
                out.extend_from_slice(method.as_bytes());
                out.push(b' ');
                out.extend_from_slice(uri.as_bytes());
                out.extend_from_slice(b" SIP/2.0\r\n");
            }
            StartLine::Response { code, reason } => {
                if !(100..=699).contains(code) || has_crlf(reason) {
                    return Err("invalid SIP response start line");
                }
                out.extend_from_slice(b"SIP/2.0 ");
                out.extend_from_slice(code.to_string().as_bytes());
                out.push(b' ');
                out.extend_from_slice(reason.as_bytes());
                out.extend_from_slice(b"\r\n");
            }
        }
        let mut has_content_length = false;
        for (name, val) in &self.headers {
            if name.is_empty() || has_crlf(name) || name.contains(':') || has_crlf(val) {
                return Err("invalid SIP header");
            }
            if canonical_name(name).eq_ignore_ascii_case("content-length") {
                has_content_length = true;
            }
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(val.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        if !has_content_length {
            out.extend_from_slice(b"Content-Length: ");
            out.extend_from_slice(self.body.len().to_string().as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&self.body);
        Ok(out)
    }
}

/// Checks if a stream buffer holds one complete SIP message.
///
/// Returns `Ok(Some(len))` when a complete message of `len` bytes is ready,
/// `Ok(None)` when more bytes are needed, or `Err` on oversized/malformed framing.
pub fn frame_len(buf: &[u8]) -> Result<Option<usize>, &'static str> {
    if buf.is_empty() {
        return Ok(None);
    }
    let Some((hdr_end, sep_len)) = find_header_end(buf) else {
        if buf.len() > MAX_SIP_BYTES {
            return Err("SIP headers exceed maximum size");
        }
        return Ok(None);
    };
    if hdr_end + sep_len > MAX_SIP_BYTES {
        return Err("SIP headers exceed maximum size");
    }
    let hdr_bytes = &buf[..hdr_end];
    let text = std::str::from_utf8(hdr_bytes).map_err(|_| "non-UTF8 SIP headers")?;
    let mut content_len: usize = 0;
    for line in text.lines().skip(1) {
        let line = line.trim_end_matches('\r');
        if let Some((k, v)) = line.split_once(':')
            && canonical_name(k.trim()).eq_ignore_ascii_case("content-length")
        {
            content_len = v.trim().parse::<usize>().map_err(|_| "invalid Content-Length")?;
        }
    }
    let total = hdr_end.checked_add(sep_len).and_then(|n| n.checked_add(content_len)).ok_or("SIP length overflow")?;
    if total > MAX_SIP_BYTES {
        return Err("SIP message exceeds maximum size");
    }
    if buf.len() < total { Ok(None) } else { Ok(Some(total)) }
}

/// Parses one bounded SIP/2.0 message from `bytes`.
pub fn parse_message(bytes: &[u8]) -> Result<SipMessage, &'static str> {
    if bytes.is_empty() || bytes.len() > MAX_SIP_BYTES {
        return Err("SIP message size out of bounds");
    }
    let (hdr_end, sep_len) = find_header_end(bytes).ok_or("missing SIP header terminator")?;
    let hdr_text = std::str::from_utf8(&bytes[..hdr_end]).map_err(|_| "non-UTF8 SIP headers")?;
    let mut lines = hdr_text.lines();
    let first = lines.next().ok_or("empty SIP start line")?.trim_end_matches('\r');
    let start = parse_start_line(first)?;

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_len: Option<usize> = None;
    for raw_line in lines {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        // RFC 3261 line folding: append continuation line to the previous header.
        if (line.starts_with(' ') || line.starts_with('\t'))
            && let Some((_, prev)) = headers.last_mut()
        {
            prev.push(' ');
            prev.push_str(line.trim());
            continue;
        }
        if headers.len() >= MAX_HEADERS {
            return Err("too many SIP headers");
        }
        let (name, val) = line.split_once(':').ok_or("malformed SIP header line")?;
        let name = name.trim();
        let val = val.trim();
        if name.is_empty() {
            return Err("empty SIP header name");
        }
        if canonical_name(name).eq_ignore_ascii_case("content-length") {
            let parsed = val.parse::<usize>().map_err(|_| "invalid Content-Length")?;
            content_len = Some(parsed);
        }
        headers.push((name.to_string(), val.to_string()));
    }

    let body_start = hdr_end + sep_len;
    let body_slice = &bytes[body_start..];
    let body = if let Some(len) = content_len {
        if body_slice.len() < len {
            return Err("truncated SIP body");
        }
        body_slice[..len].to_vec()
    } else {
        body_slice.to_vec()
    };

    Ok(SipMessage { start, headers, body })
}

fn parse_start_line(line: &str) -> Result<StartLine, &'static str> {
    if let Some(rest) = line.strip_prefix("SIP/2.0 ") {
        let (code_s, reason) = match rest.split_once(' ') {
            Some((c, r)) => (c, r.trim()),
            None => (rest, ""),
        };
        let code: u16 = code_s.parse().map_err(|_| "invalid SIP status code")?;
        if !(100..=699).contains(&code) {
            return Err("SIP status code out of range");
        }
        return Ok(StartLine::Response { code, reason: reason.to_string() });
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().ok_or("missing SIP method")?;
    let uri = parts.next().ok_or("missing SIP request URI")?;
    let ver = parts.next().ok_or("missing SIP version")?;
    if ver != "SIP/2.0" || parts.next().is_some() {
        return Err("unsupported SIP version");
    }
    Ok(StartLine::Request { method: method.to_string(), uri: uri.to_string() })
}

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < buf.len() {
        if i + 4 <= buf.len() && &buf[i..i + 4] == b"\r\n\r\n" {
            return Some((i, 4));
        }
        if i + 2 <= buf.len() && &buf[i..i + 2] == b"\n\n" {
            return Some((i, 2));
        }
        i += 1;
    }
    None
}

fn canonical_name(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "v" => "via".to_string(),
        "f" => "from".to_string(),
        "t" => "to".to_string(),
        "i" => "call-id".to_string(),
        "m" => "contact".to_string(),
        "l" => "content-length".to_string(),
        "c" => "content-type".to_string(),
        other => other.to_string(),
    }
}

pub fn has_crlf(s: &str) -> bool {
    s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compact_headers_via_nat_and_contact_expires() {
        let raw = b"SIP/2.0 200 OK\r\n\
            v: SIP/2.0/UDP 192.0.2.10:5060;branch=z9hG4bK1;received=198.51.100.2;rport=61000\r\n\
            f: <sip:1001@example.net>;tag=a1\r\n\
            t: <sip:1001@example.net>;tag=b2\r\n\
            i: call-1@example.net\r\n\
            CSeq: 2 REGISTER\r\n\
            m: <sip:1001@198.51.100.2:61000>;expires=120\r\n\
            l: 0\r\n\r\n";
        let msg = parse_message(raw).unwrap();
        assert_eq!(msg.start, StartLine::Response { code: 200, reason: "OK".into() });
        assert_eq!(msg.cseq(), Some((2, "REGISTER")));
        assert_eq!(msg.header("Call-ID"), Some("call-1@example.net"));
        assert_eq!(msg.top_via_branch(), Some("z9hG4bK1"));
        assert_eq!(msg.top_via_nat(), (Some("198.51.100.2".into()), Some(61000)));
        assert_eq!(msg.expires(), Some(120));
    }

    #[test]
    fn rejects_crlf_injection_and_bad_framing() {
        let msg = SipMessage {
            start: StartLine::Request { method: "REGISTER".into(), uri: "sip:example.net".into() },
            headers: vec![("Call-ID".into(), "abc\r\nX-Evil: 1".into())],
            body: Vec::new(),
        };
        assert!(msg.encode().is_err());
        assert!(parse_message(b"GET / HTTP/1.1\r\n\r\n").is_err());
        assert!(parse_message(b"SIP/2.0 999 Bad\r\n\r\n").is_err());
        assert!(parse_message(b"").is_err());
        assert_eq!(frame_len(b"SIP/2.0 200 OK\r\nContent-Length: 5\r\n\r\nab"), Ok(None));
        assert_eq!(frame_len(b"SIP/2.0 200 OK\r\nContent-Length: 5\r\n\r\nabcde"), Ok(Some(42)));
    }
}
