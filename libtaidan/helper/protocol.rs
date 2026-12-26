//! One JSON request line followed by optional binary input.

use std::io::{BufRead, Read};

use super::Verb;

const MAX_REQUEST_BYTES: u64 = 1 << 20;
const MAX_INPUT_BYTES: u64 = 32 << 20;

/// Request sent on stdin because `pkexec` clears the environment and logs argv.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub(super) verb: Verb,
    #[serde(default)]
    pub(super) proxy: Option<crate::proxy::Proxy>,
}

/// Read a bounded JSON line, or infer a parameterless verb from an empty line.
pub(super) fn read_request<R: BufRead>(reader: &mut R, name: &str) -> Result<Request, String> {
    let mut line = String::new();
    reader
        .take(MAX_REQUEST_BYTES + 1)
        .read_line(&mut line)
        .map_err(|e| format!("cannot read the request: {e}"))?;
    if line.len() as u64 > MAX_REQUEST_BYTES {
        return Err(format!("the request is over {MAX_REQUEST_BYTES} bytes"));
    }
    let request: Request = if line.trim().is_empty() {
        let verb = serde_json::from_value(serde_json::json!({ "verb": name }))
            .map_err(|e| format!("`{name}` needs a request on stdin: {e}"))?;
        Request { verb, proxy: None }
    } else {
        serde_json::from_str(&line).map_err(|e| format!("invalid request: {e}"))?
    };
    if request.verb.name() != name {
        return Err(format!("the request is for `{}`, not `{name}`", request.verb.name()));
    }
    Ok(request)
}

/// Read the remaining bytes, rejecting input over the global limit.
pub(super) fn read_input<R: Read>(reader: &mut R) -> Result<Vec<u8>, String> {
    let mut input = vec![];
    reader
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut input)
        .map_err(|e| format!("cannot read the input: {e}"))?;
    if input.len() as u64 > MAX_INPUT_BYTES {
        return Err(format!("the input is over {MAX_INPUT_BYTES} bytes"));
    }
    Ok(input)
}

/// Encode the request line and append input bytes without interpreting them.
pub(super) fn encode(
    verb: &Verb,
    input: &[u8],
    proxy: Option<&crate::proxy::Proxy>,
) -> Result<Vec<u8>, serde_json::Error> {
    let request = Request { verb: verb.clone(), proxy: proxy.cloned() };
    let mut out = serde_json::to_vec(&request)?;
    out.push(b'\n');
    out.extend_from_slice(input);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_preserves_binary_input_and_proxy() {
        let verb = crate::helper::SetAvatar { user: "cypress".to_owned() }.into();
        let proxy = crate::proxy::Proxy::new("http://localhost:8080", "localhost").unwrap();
        let bytes = encode(&verb, b"\0\n\xff", Some(&proxy)).unwrap();
        let mut reader = std::io::Cursor::new(bytes);
        let request = read_request(&mut reader, "set-avatar").unwrap();
        assert_eq!(request.verb, verb);
        let found = request.proxy.unwrap();
        assert_eq!(found.url, proxy.url);
        assert_eq!(found.no_proxy, proxy.no_proxy);
        assert_eq!(read_input(&mut reader).unwrap(), b"\0\n\xff");
    }

    #[test]
    fn empty_requests_need_a_parameterless_verb() {
        for bytes in [b"".as_slice(), b"\n", b" \t\n"] {
            let mut reader = std::io::Cursor::new(bytes);
            assert_eq!(read_request(&mut reader, "reboot").unwrap().verb.name(), "reboot");
            let mut reader = std::io::Cursor::new(bytes);
            assert!(read_request(&mut reader, "set-avatar").is_err());
        }
    }

    #[test]
    fn malformed_and_mismatched_requests_are_rejected() {
        for bytes in [
            b"not json\n".as_slice(),
            br#"{"verb":{"verb":"power-off"}}"#,
            br#"{"verb":{"verb":"unknown"}}"#,
            b"\xff\n",
        ] {
            let mut reader = std::io::Cursor::new(bytes);
            assert!(read_request(&mut reader, "reboot").is_err());
        }
    }

    #[test]
    fn request_reading_is_bounded() {
        let mut reader = std::io::Cursor::new(vec![b'x'; MAX_REQUEST_BYTES as usize + 1]);
        assert!(read_request(&mut reader, "reboot").is_err());
        assert_eq!(reader.position(), MAX_REQUEST_BYTES + 1);
    }

    #[test]
    fn oversized_whitespace_cannot_become_a_parameterless_request() {
        let mut reader = std::io::Cursor::new(vec![b' '; MAX_REQUEST_BYTES as usize + 1]);
        assert_eq!(
            read_request(&mut reader, "reboot").unwrap_err(),
            format!("the request is over {MAX_REQUEST_BYTES} bytes"),
        );
    }

    #[test]
    fn request_limit_is_inclusive_and_preserves_following_input() {
        let mut bytes = br#"{"verb":{"verb":"reboot"}}"#.to_vec();
        bytes.resize(MAX_REQUEST_BYTES as usize - 1, b' ');
        bytes.extend_from_slice(b"\n\0\xff");
        let mut reader = std::io::Cursor::new(bytes);
        assert_eq!(read_request(&mut reader, "reboot").unwrap().verb.name(), "reboot");
        assert_eq!(read_input(&mut reader).unwrap(), b"\0\xff");
    }

    #[test]
    fn input_limit_is_inclusive() {
        let mut reader = std::io::Cursor::new(vec![0; MAX_INPUT_BYTES as usize]);
        assert_eq!(read_input(&mut reader).unwrap().len() as u64, MAX_INPUT_BYTES);
        let mut reader = std::io::Cursor::new(vec![0; MAX_INPUT_BYTES as usize + 1]);
        assert!(read_input(&mut reader).is_err());
    }
}
