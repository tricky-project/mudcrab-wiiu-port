//! A small reader for Skyrim Special Edition `.bsa` archives (version 105), enough to list and
//! pull out individual files such as the music tracks Mudcrab's converter leaves in the archives.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const FLAG_DIR_NAMES: u32 = 0x1;
const FLAG_FILE_NAMES: u32 = 0x2;
const FLAG_COMPRESSED: u32 = 0x4;
const FLAG_EMBED_NAMES: u32 = 0x100;
const SIZE_TOGGLE_COMPRESSION: u32 = 0x4000_0000;

pub struct Entry {
    /// Lowercase, forward slashes, e.g. `music/explore/mus_explore_day_01.xwm`.
    pub path: String,
    offset: u64,
    /// Bytes stored in the archive (compressed size when compressed).
    pub size: u32,
    compressed: bool,
}

pub struct Archive {
    path: PathBuf,
    flags: u32,
    pub entries: Vec<Entry>,
}

fn u32_le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self, String> {
        let err = |e: std::io::Error| format!("{}: {e}", path.display());
        let mut f = File::open(path).map_err(err)?;
        let mut header = [0u8; 36];
        f.read_exact(&mut header).map_err(err)?;
        if &header[..4] != b"BSA\0" {
            return Err(format!("{} is not a BSA archive", path.display()));
        }
        let version = u32_le(&header, 4);
        if version != 105 {
            return Err(format!("{} is BSA version {version}; only Special Edition (105) is supported", path.display()));
        }
        let flags = u32_le(&header, 12);
        let (folders, files) = (u32_le(&header, 16) as usize, u32_le(&header, 20) as usize);
        let file_names_len = u32_le(&header, 28) as usize;
        if flags & FLAG_DIR_NAMES == 0 || flags & FLAG_FILE_NAMES == 0 {
            return Err(format!("{} does not store file names", path.display()));
        }

        // Folder records: hash u64, count u32, pad u32, offset u64.
        let mut records = vec![0u8; folders * 24];
        f.read_exact(&mut records).map_err(err)?;
        let counts: Vec<usize> = (0..folders).map(|i| u32_le(&records, i * 24 + 8) as usize).collect();

        // Per folder: name (bstring, null-terminated), then its file records.
        let mut folder_names = Vec::with_capacity(folders);
        let mut file_records: Vec<(usize, u32, u32)> = Vec::with_capacity(files); // folder, size, offset
        for (folder, &count) in counts.iter().enumerate() {
            let mut len = [0u8; 1];
            f.read_exact(&mut len).map_err(err)?;
            let mut name = vec![0u8; len[0] as usize];
            f.read_exact(&mut name).map_err(err)?;
            let name = String::from_utf8_lossy(&name).trim_end_matches('\0').replace('\\', "/").to_ascii_lowercase();
            folder_names.push(name);
            let mut recs = vec![0u8; count * 16];
            f.read_exact(&mut recs).map_err(err)?;
            for r in recs.chunks_exact(16) {
                file_records.push((folder, u32_le(r, 8), u32_le(r, 12)));
            }
        }
        let mut names = vec![0u8; file_names_len];
        f.read_exact(&mut names).map_err(err)?;
        let names: Vec<String> = names
            .split(|&b| b == 0)
            .take(file_records.len())
            .map(|n| String::from_utf8_lossy(n).to_ascii_lowercase())
            .collect();
        if names.len() != file_records.len() {
            return Err(format!("{} has {} file names for {} files", path.display(), names.len(), file_records.len()));
        }
        let default_compressed = flags & FLAG_COMPRESSED != 0;
        let entries = file_records
            .into_iter()
            .zip(names)
            .map(|((folder, size, offset), name)| Entry {
                path: format!("{}/{}", folder_names[folder], name),
                offset: offset as u64,
                size: size & !SIZE_TOGGLE_COMPRESSION & !0x8000_0000,
                compressed: default_compressed ^ (size & SIZE_TOGGLE_COMPRESSION != 0),
            })
            .collect();
        Ok(Archive { path: path.to_path_buf(), flags, entries })
    }

    pub fn read(&self, entry: &Entry) -> Result<Vec<u8>, String> {
        let err = |e: std::io::Error| format!("{}: {e}", self.path.display());
        let mut f = File::open(&self.path).map_err(err)?;
        f.seek(SeekFrom::Start(entry.offset)).map_err(err)?;
        let mut data = vec![0u8; entry.size as usize];
        f.read_exact(&mut data).map_err(err)?;
        let mut body = &data[..];
        if self.flags & FLAG_EMBED_NAMES != 0 {
            let skip = 1 + *body.first().ok_or("empty archive entry")? as usize;
            body = body.get(skip..).ok_or("truncated archive entry")?;
        }
        if !entry.compressed {
            return Ok(body.to_vec());
        }
        if body.len() < 4 {
            return Err(format!("{} in {} is truncated", entry.path, self.path.display()));
        }
        let original = u32_le(body, 0) as usize;
        let mut out = Vec::with_capacity(original);
        lz4_flex::frame::FrameDecoder::new(&body[4..])
            .read_to_end(&mut out)
            .map_err(|e| format!("{} in {}: {e}", entry.path, self.path.display()))?;
        if out.len() != original {
            return Err(format!("{} in {} decompressed to the wrong size", entry.path, self.path.display()));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Set MCWU_BSA to a real archive to check listing and extraction.
    #[test]
    fn reads_a_real_archive() {
        let Ok(path) = std::env::var("MCWU_BSA") else { return };
        let a = Archive::open(Path::new(&path)).unwrap();
        assert!(!a.entries.is_empty());
        let mut checked = 0;
        for e in a.entries.iter() {
            let data = a.read(e).unwrap();
            assert!(!data.is_empty() || e.size == 0, "{}", e.path);
            checked += 1;
        }
        println!("{} entries, first {} read; e.g. {}", a.entries.len(), checked, a.entries[0].path);
    }
}
