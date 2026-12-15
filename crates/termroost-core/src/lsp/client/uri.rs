//! Files as language servers name them (`file:///C:/work/a%20b.rs`), and
//! back.

use std::path::{Path, PathBuf};

/// The URI of file or folder `path`, which must be absolute.
pub fn from_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    // `\\?\C:\x` is `C:\x` to everything but Windows itself.
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/");
    let mut uri = String::from("file://");
    let rest = match text.strip_prefix("//") {
        // A share: `//server/share/x`, the server in the URI's own place for one.
        Some(share) => share,
        None => {
            if !text.starts_with('/') {
                uri.push('/');
            }
            &text[..]
        }
    };
    for byte in rest.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => uri.push(byte as char),
            other => uri.push_str(&format!("%{other:02X}")),
        }
    }
    uri
}

/// The file a `file:` URI names; `None` for any other kind, or one that
/// names no file.
pub fn to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = decode(rest)?;
    let (host, path) = match decoded.strip_prefix('/') {
        Some(path) => ("", path),
        None => decoded.split_once('/')?,
    };
    if cfg!(windows) {
        let path = path.replace('/', "\\");
        if !host.is_empty() && host != "localhost" {
            return Some(PathBuf::from(format!(r"\\{host}\{path}")));
        }
        // Servers write the drive's letter small; Windows shows it capital.
        let mut chars = path.chars();
        return match (chars.next(), chars.next()) {
            (Some(drive), Some(':')) if drive.is_ascii_alphabetic() => {
                Some(PathBuf::from(format!("{}{}", drive.to_ascii_uppercase(), &path[1..])))
            }
            _ => None,
        };
    }
    Some(PathBuf::from(format!("/{path}")))
}

/// `text` with each `%41` as the byte it stands for.
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        if byte == b'%' {
            let hex = std::str::from_utf8(after.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &after[2..];
        } else {
            bytes.push(byte);
            rest = after;
        }
    }
    String::from_utf8(bytes).ok()
}

/// What tells whether two paths are the same file, however they are
/// spelled: Windows doesn't tell capitals from small letters, nor `/` from
/// `\`.
pub fn key(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    if cfg!(windows) { text.replace('/', "\\").to_lowercase() } else { text.to_owned() }
}

/// Whether the path with key `path` is `folder`, or in it ([`key`]s both):
/// `C:\app-2` is not in `C:\app`.
pub fn is_within(path: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches(std::path::MAIN_SEPARATOR);
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with(std::path::MAIN_SEPARATOR))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_become_uris_and_back() {
        let cases: &[(&str, &str)] = if cfg!(windows) {
            &[
                (r"C:\work\main.rs", "file:///C:/work/main.rs"),
                (r"D:\my project\a#b.rs", "file:///D:/my%20project/a%23b.rs"),
                (r"C:\é\ü.txt", "file:///C:/%C3%A9/%C3%BC.txt"),
                (r"\\server\share\x.rs", "file://server/share/x.rs"),
            ]
        } else {
            &[("/home/me/main.rs", "file:///home/me/main.rs"), ("/tmp/a b/é.rs", "file:///tmp/a%20b/%C3%A9.rs")]
        };
        for (path, uri) in cases {
            assert_eq!(from_path(Path::new(path)), *uri);
            assert_eq!(to_path(uri), Some(PathBuf::from(path)), "{uri}");
        }
    }

    #[test]
    fn a_folder_beside_one_is_not_in_it() {
        let within = |path: &str, folder: &str| is_within(&key(Path::new(path)), &key(Path::new(folder)));
        assert!(within("/work/app", "/work/app") && within("/work/app/src/a.rs", "/work/app/"));
        assert!(!within("/work/app-2/src/a.rs", "/work/app") && !within("/work", "/work/app"));
    }

    #[test]
    fn uris_as_servers_write_them_are_read() {
        if cfg!(windows) {
            // rust-analyzer's small drive letter, VS Code's encoded colon.
            assert_eq!(to_path("file:///d:/projects/x.rs"), Some(PathBuf::from(r"D:\projects\x.rs")));
            assert_eq!(to_path("file:///c%3A/Users/me/x.rs"), Some(PathBuf::from(r"C:\Users\me\x.rs")));
            assert_eq!(from_path(Path::new(r"\\?\C:\x.rs")), "file:///C:/x.rs");
            assert_eq!(key(Path::new(r"C:\Work/Main.rs")), key(Path::new(r"c:\work\main.rs")));
        } else {
            assert_eq!(to_path("file://localhost/etc/hosts"), Some(PathBuf::from("/etc/hosts")));
            assert_ne!(key(Path::new("/a/B")), key(Path::new("/a/b")));
        }
        assert_eq!(to_path("untitled:Untitled-1"), None);
        assert_eq!(to_path("https://example.com/x.rs"), None);
        assert_eq!(to_path("file:///x/%zz"), None, "not a byte");
    }
}
