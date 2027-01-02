//! Reading files whose path a project names: it can name a pipe or a device, whose read never ends.

use std::io::{Error, ErrorKind, Read as _, Result};
use std::path::Path;

/// The text of the regular file `path`, which fails above `max` bytes.
pub fn read_regular(path: &Path, max: u64) -> Result<String> {
    // Opening a pipe waits for its other end, so the kind is known first.
    if !std::fs::metadata(path)?.is_file() {
        return Err(Error::new(ErrorKind::InvalidInput, "not a regular file"));
    }
    let mut text = Vec::new();
    std::fs::File::open(path)?.take(max.saturating_add(1)).read_to_end(&mut text)?;
    if text.len() as u64 > max {
        return Err(Error::new(ErrorKind::FileTooLarge, format!("larger than {max} bytes")));
    }
    String::from_utf8(text).map_err(|e| Error::new(ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_regular_file_up_to_the_limit_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("words.txt");
        std::fs::write(&file, "four").unwrap();
        assert_eq!(read_regular(&file, 4).unwrap(), "four");
        assert_eq!(read_regular(&file, 3).unwrap_err().kind(), ErrorKind::FileTooLarge);
        assert_eq!(read_regular(dir.path(), 4).unwrap_err().kind(), ErrorKind::InvalidInput);
        assert_eq!(read_regular(&dir.path().join("none"), 4).unwrap_err().kind(), ErrorKind::NotFound);
        std::fs::write(&file, [0xff]).unwrap();
        assert_eq!(read_regular(&file, 4).unwrap_err().kind(), ErrorKind::InvalidData);
        #[cfg(unix)]
        {
            let pipe = dir.path().join("pipe");
            assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
            assert_eq!(read_regular(&pipe, 4).unwrap_err().kind(), ErrorKind::InvalidInput);
        }
    }
}
