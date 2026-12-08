//! Messages to and from a language server, as they travel: each a JSON
//! value after a header saying how many bytes it is.

use std::io::{self, BufRead, Write};

use serde_json::Value;

/// Messages bigger than this are a broken stream, not a message.
const MAX_BYTES: usize = 256 * 1024 * 1024;

pub fn write(out: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    write!(out, "Content-Length: {}\r\n\r\n", body.len())?;
    out.write_all(&body)?;
    out.flush()
}

/// The next message; `None` once the server has closed its end.
pub fn read(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length.filter(|n| *n <= MAX_BYTES).ok_or_else(|| invalid("a message without its length"))?;
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    serde_json::from_slice(&body).map(Some).map_err(|e| invalid(&e.to_string()))
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn messages_are_written_and_read_back() {
        let mut stream = Vec::new();
        let first = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "text": "é\n" } });
        let second = json!({ "jsonrpc": "2.0", "method": "exit" });
        write(&mut stream, &first).unwrap();
        write(&mut stream, &second).unwrap();
        assert!(stream.starts_with(b"Content-Length: "));
        let mut input = io::BufReader::new(&stream[..]);
        assert_eq!(read(&mut input).unwrap(), Some(first));
        assert_eq!(read(&mut input).unwrap(), Some(second));
        assert_eq!(read(&mut input).unwrap(), None, "the end");
    }

    #[test]
    fn other_headers_are_passed_over() {
        let stream = b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: 2\r\n\r\n{}";
        assert_eq!(read(&mut io::BufReader::new(&stream[..])).unwrap(), Some(json!({})));
    }

    #[test]
    fn a_broken_stream_is_an_error() {
        let no_length = b"Content-Type: x\r\n\r\n{}";
        assert!(read(&mut io::BufReader::new(&no_length[..])).is_err());
        let cut_short = b"Content-Length: 10\r\n\r\n{}";
        assert!(read(&mut io::BufReader::new(&cut_short[..])).is_err());
        let not_json = b"Content-Length: 3\r\n\r\nabc";
        assert!(read(&mut io::BufReader::new(&not_json[..])).is_err());
    }
}
