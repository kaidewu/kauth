use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const MAX_SECRET_FILE_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretFileError {
    #[error("file_unreadable")]
    Unreadable,
    #[error("file_too_large")]
    TooLarge,
    #[error("file_not_utf8")]
    NotUtf8,
    #[error("file_empty")]
    Empty,
}

impl SecretFileError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreadable => "file_unreadable",
            Self::TooLarge => "file_too_large",
            Self::NotUtf8 => "file_not_utf8",
            Self::Empty => "file_empty",
        }
    }
}

pub fn read_secret_file(path: &Path) -> Result<String, SecretFileError> {
    let file = File::open(path).map_err(|_| SecretFileError::Unreadable)?;
    let mut bytes = Vec::new();
    file.take(MAX_SECRET_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| SecretFileError::Unreadable)?;
    if bytes.len() > MAX_SECRET_FILE_BYTES {
        return Err(SecretFileError::TooLarge);
    }
    let text = String::from_utf8(bytes).map_err(|_| SecretFileError::NotUtf8)?;
    let trimmed = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(&text);
    if trimmed.is_empty() {
        return Err(SecretFileError::Empty);
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn write(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kauth-secret-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn trims_exactly_one_trailing_newline() {
        assert_eq!(read_secret_file(&write("a", b"value\n")).unwrap(), "value");
        assert_eq!(
            read_secret_file(&write("b", b"value\r\n")).unwrap(),
            "value"
        );
        assert_eq!(
            read_secret_file(&write("c", b"value\n\n")).unwrap(),
            "value\n"
        );
        assert_eq!(read_secret_file(&write("d", b"value")).unwrap(), "value");
    }

    #[test]
    fn rejects_missing_empty_oversized_and_non_utf8() {
        let missing = std::env::temp_dir().join("kauth-secret-does-not-exist");
        assert_eq!(read_secret_file(&missing), Err(SecretFileError::Unreadable));
        assert_eq!(
            read_secret_file(&write("e", b"")),
            Err(SecretFileError::Empty)
        );
        assert_eq!(
            read_secret_file(&write("f", b"\n")),
            Err(SecretFileError::Empty)
        );
        let exact = vec![b'a'; MAX_SECRET_FILE_BYTES];
        assert!(read_secret_file(&write("g", &exact)).is_ok());
        let over = vec![b'a'; MAX_SECRET_FILE_BYTES + 1];
        assert_eq!(
            read_secret_file(&write("h", &over)),
            Err(SecretFileError::TooLarge)
        );
        assert_eq!(
            read_secret_file(&write("i", &[0xff, 0xfe])),
            Err(SecretFileError::NotUtf8)
        );
    }
}
