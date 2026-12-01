//! Small helpers shared by the cache files: where they live, writing/removing them, and reading/writing the
//! (little-endian) numbers and bytes that they're made of.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::imports;
use imports::config::shared as sconf;
use imports::packed_string::PackedString;
use imports::xdg_pathing::cache_home;

/// The last-modified time of the given file path, as <seconds.nanoseconds> or 'absent' if it can't be checked
pub fn describe_modified_time(file_path: &Path) -> String {
    match fs::metadata(file_path) {
        Ok(metadata) => format!("{}.{:09}", metadata.mtime(), metadata.mtime_nsec()),
        Err(_) => "absent".to_string(),
    }
}

/// Writes a packed string as it is in memory: its offsets (u32s), then its text
pub fn write_column(out_bytes: &mut Vec<u8>, column: &PackedString) {
    let (offsets, text) = column.get_parts();
    for &offset in offsets {
        write_u32(out_bytes, offset);
    }
    out_bytes.extend_from_slice(text.as_bytes());
}

/// Reads a packed string (written by 'write_column'), holding `num_items` strings and `text_len` bytes of text.
/// Returns None if the bytes run out or don't make a valid column
pub fn read_column(reader: &mut ByteReader<'_>, num_items: usize, text_len: usize) -> Option<PackedString> {
    let offset_bytes = reader.read_bytes(num_items.checked_add(1)?.checked_mul(size_of::<u32>())?)?;
    // Note: the file is little-endian, so this straight copy is only correct on little-endian targets
    #[cfg(target_endian = "little")]
    let offsets: Vec<u32> = bytemuck::pod_collect_to_vec::<u8, u32>(offset_bytes);
    #[cfg(not(target_endian = "little"))]
    let offsets: Vec<u32> = offset_bytes
        .chunks_exact(size_of::<u32>())
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect();
    let text = std::str::from_utf8(reader.read_bytes(text_len)?).ok()?.to_string();
    PackedString::from_parts(offsets, text)
}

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

/// Reads a whole file, or None if it can't be read. Unlike `fs::read`, this knows the length up front (from the open
/// file) so it asks for exactly that many bytes, and doesn't need an extra read call to find the end of the file.
pub fn read_file_bytes(file_path: &Path) -> Option<Vec<u8>> {
    let file = File::open(file_path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let mut file_bytes = Vec::with_capacity(usize::try_from(file_len).ok()?);

    // Note: `take` stops at the expected length, so the read ends without asking the file for more
    file.take(file_len).read_to_end(&mut file_bytes).ok()?;
    (file_bytes.len() as u64 == file_len).then_some(file_bytes)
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

pub fn write_u64(out_bytes: &mut Vec<u8>, value: u64) {
    out_bytes.extend_from_slice(&value.to_le_bytes());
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

    pub fn read_u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.read_bytes(4)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::{ByteReader, read_file_bytes, write_u32};

    #[test]
    fn whole_files_are_read() {
        let dir_path = std::env::temp_dir().join(format!("loip_binary_io_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir_path).unwrap();
        let file_path = dir_path.join("bytes.bin");

        std::fs::write(&file_path, [1u8, 2, 3, 4, 5]).unwrap();
        assert_eq!(read_file_bytes(&file_path), Some(vec![1, 2, 3, 4, 5]));
        std::fs::write(&file_path, []).unwrap();
        assert_eq!(read_file_bytes(&file_path), Some(Vec::new()));
        assert_eq!(read_file_bytes(&dir_path.join("missing.bin")), None);
        let _ = std::fs::remove_dir_all(&dir_path);
    }

    #[test]
    fn values_round_trip() {
        let mut bytes = Vec::new();
        write_u32(&mut bytes, 7);
        write_u32(&mut bytes, u32::MAX);
        bytes.extend_from_slice(b"abc");

        let mut reader = ByteReader::new(&bytes);
        assert_eq!(reader.read_u32(), Some(7));
        assert_eq!(reader.read_u32(), Some(u32::MAX));
        assert_eq!(reader.read_bytes(3), Some(&b"abc"[..]));
        assert_eq!(reader.get_remaining_len(), 0);
        assert_eq!(reader.read_bytes(1), None);
    }

    #[test]
    fn damaged_data_gives_none() {
        // A length that runs past the end (and one that would overflow the position)
        let mut reader = ByteReader::new(b"short");
        assert_eq!(reader.read_bytes(1000), None);
        assert_eq!(reader.read_bytes(usize::MAX), None);

        // Failed reads don't use up any bytes
        assert_eq!(reader.get_remaining_len(), 5);

        // Cut off in the middle of a number
        assert_eq!(ByteReader::new(&[1, 2, 3]).read_u32(), None);
    }
}
