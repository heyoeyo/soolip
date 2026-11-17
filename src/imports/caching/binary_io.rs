//! Small helpers shared by the cache files: where they live, writing/removing them, and reading/writing the
//! (little-endian) numbers and strings that they're made of.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::imports;
use imports::config::shared as sconf;
use imports::xdg_pathing::cache_home;

const NO_STRING_LEN: u32 = u32::MAX; // Written in place of a string's length, to say that there's no string at all

/// Helper used for providing user feedback about pathing
pub fn get_cache_folder_path() -> String {
    cache_home()
        .map(|dir_path| dir_path.join(sconf::DIR_SAVE_NAME))
        .unwrap_or(PathBuf::from_str("No cache folder").unwrap())
        .to_str()
        .unwrap_or("No cache folder")
        .to_string()
}

/// Where the cache file called `file_name` is stored (None if there's no cache directory to put it in)
pub fn get_cache_file_path(file_name: &str) -> Option<PathBuf> {
    cache_home().map(|dir_path| dir_path.join(sconf::DIR_SAVE_NAME).join(file_name))
}

/// Writes `file_bytes` to `file_path`, replacing any previous file. The new version is written to a side file first
/// and then renamed over the real one, so a reader never sees a half-written file.
pub fn write_file_atomic(file_path: &Path, file_bytes: &[u8]) -> io::Result<()> {
    if let Some(dir_path) = file_path.parent() {
        fs::create_dir_all(dir_path)?;
    }
    let temp_path = file_path.with_extension("tmp");
    fs::write(&temp_path, file_bytes)?;
    fs::rename(&temp_path, file_path)
}

/// Removes the file at `file_path`. Returns true if there was a file to remove (not having one isn't an error)
pub fn remove_file_if_exists(file_path: &Path) -> io::Result<bool> {
    match fs::remove_file(file_path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

pub fn write_u32(out_bytes: &mut Vec<u8>, value: u32) {
    out_bytes.extend_from_slice(&value.to_le_bytes());
}

/// Writes the string's length (u32) followed by its bytes
pub fn write_str(out_bytes: &mut Vec<u8>, text: &str) {
    write_u32(out_bytes, text.len() as u32);
    out_bytes.extend_from_slice(text.as_bytes());
}

/// Like `write_str`, but also allows for no string (which is not the same as an empty string)
pub fn write_opt_str(out_bytes: &mut Vec<u8>, text: Option<&str>) {
    match text {
        Some(text) => write_str(out_bytes, text),
        None => write_u32(out_bytes, NO_STRING_LEN),
    }
}

/// Reads values one after another from a block of bytes. Every read is bounds-checked and gives None if the bytes
/// run out (or are invalid), so damaged data can't cause a panic or an enormous allocation.
pub struct ByteReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub fn get_remaining_len(&self) -> usize {
        self.bytes.len() - self.pos
    }

    pub fn read_bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let end_pos = self.pos.checked_add(len)?;
        let field_bytes = self.bytes.get(self.pos..end_pos)?;
        self.pos = end_pos;
        Some(field_bytes)
    }

    pub fn read_u8(&mut self) -> Option<u8> {
        Some(self.read_bytes(1)?[0])
    }

    pub fn read_u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.read_bytes(4)?.try_into().ok()?))
    }

    /// Reads a string written by `write_str` (None if it's cut off or isn't valid text)
    pub fn read_str(&mut self) -> Option<&'a str> {
        let len = self.read_u32()? as usize;
        std::str::from_utf8(self.read_bytes(len)?).ok()
    }

    /// Reads a string written by `write_opt_str`. The outer `None` means the data is damaged, whereas `Some(None)` is
    /// a (valid) missing string
    pub fn read_opt_str(&mut self) -> Option<Option<&'a str>> {
        let len = self.read_u32()?;
        if len == NO_STRING_LEN {
            return Some(None);
        }
        Some(Some(std::str::from_utf8(self.read_bytes(len as usize)?).ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::{ByteReader, write_opt_str, write_str, write_u32};

    #[test]
    fn values_round_trip() {
        let mut bytes = Vec::new();
        write_u32(&mut bytes, 7);
        write_str(&mut bytes, "héllo");
        write_opt_str(&mut bytes, None);
        write_opt_str(&mut bytes, Some(""));
        write_opt_str(&mut bytes, Some("x"));
        bytes.push(1);

        let mut reader = ByteReader::new(&bytes);
        assert_eq!(reader.read_u32(), Some(7));
        assert_eq!(reader.read_str(), Some("héllo"));
        assert_eq!(reader.read_opt_str(), Some(None));
        assert_eq!(reader.read_opt_str(), Some(Some("")));
        assert_eq!(reader.read_opt_str(), Some(Some("x")));
        assert_eq!(reader.read_u8(), Some(1));
        assert_eq!(reader.get_remaining_len(), 0);
        assert_eq!(reader.read_u8(), None);
    }

    #[test]
    fn damaged_data_gives_none() {
        // A length that runs past the end
        let mut bytes = Vec::new();
        write_u32(&mut bytes, 1000);
        bytes.extend_from_slice(b"short");
        assert_eq!(ByteReader::new(&bytes).read_str(), None);
        assert_eq!(ByteReader::new(&bytes).read_opt_str(), None);

        // Invalid utf8
        let mut bytes = Vec::new();
        write_u32(&mut bytes, 2);
        bytes.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(ByteReader::new(&bytes).read_str(), None);

        // Cut off in the middle of a number
        assert_eq!(ByteReader::new(&[1, 2, 3]).read_u32(), None);
    }
}
