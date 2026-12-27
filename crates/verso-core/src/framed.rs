//! Messages in JSON with their length before them, as language servers and
//! debug adapters send them.

use serde_json::Value;
use std::io::{self, BufRead, Read, Write};

/// Larger messages are taken as a sign that the stream is corrupt.
const MAX_MESSAGE: u64 = 1 << 30;

/// Reads one message, or `None` at a clean end of the stream.
pub fn read(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return match length {
                None => Ok(None),
                Some(_) => Err(io::ErrorKind::UnexpectedEof.into()),
            };
        }
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse::<u64>().ok();
        }
    }
    let length = length
        .filter(|&length| length <= MAX_MESSAGE)
        .ok_or_else(|| invalid("missing or invalid Content-Length"))?;
    let mut body = Vec::new();
    if input.take(length).read_to_end(&mut body)? as u64 != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    serde_json::from_slice(&body).map(Some).map_err(invalid)
}

pub fn write(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    write!(output, "Content-Length: {}\r\n\r\n", body.len())?;
    output.write_all(&body)?;
    output.flush()
}

fn invalid(problem: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, problem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_what_it_writes() {
        let mut stream = Vec::new();
        write(&mut stream, &json!({"text": "ñ"})).unwrap();
        write(&mut stream, &json!(2)).unwrap();
        let mut input = stream.as_slice();
        assert_eq!(read(&mut input).unwrap(), Some(json!({"text": "ñ"})));
        assert_eq!(read(&mut input).unwrap(), Some(json!(2)));
        assert_eq!(read(&mut input).unwrap(), None);
    }

    #[test]
    fn rejects_broken_streams() {
        for stream in [
            "Content-Length: 9\r\n\r\n{}",
            "Content-Length: 2\r\n",
            "Content-Length: x\r\n\r\n{}",
            "Content-Length: 99999999999\r\n\r\n",
            "\r\n",
            "Content-Length: 1\r\n\r\n{",
        ] {
            assert!(read(&mut stream.as_bytes()).is_err(), "{stream:?}");
        }
    }
}
