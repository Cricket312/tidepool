//! The files packed into the installer.
//!
//! `tidepool-setup --pack DIR OUT` writes OUT: this program, then every file
//! of DIR compressed (deflate), then an index (JSON), then a footer: the
//! magic bytes and the payload's start, the index's start and its length
//! (little-endian u64s). The installer reads its own file back. Each file's
//! size and SHA-256 are in the index and checked as it's unpacked, so a
//! damaged download is refused rather than installed.

use serde::{Deserialize, Serialize};

use crate::verify::sha256_hex;

pub const MAGIC: &[u8; 8] = b"TPSETUP\x01";
const FOOTER: usize = 8 + 3 * 8;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// From the payload's start.
    pub offset: u64,
    pub packed: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Index {
    pub version: String,
    pub files: Vec<Entry>,
}

pub struct Payload {
    bytes: Vec<u8>,
    start: usize,
    pub index: Index,
}

/// A name a packed file may have: a plain file name, nothing that could
/// reach outside the folder it's unpacked into.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' '))
        && !name.contains("..")
}

/// The installer: `program`, then `files` (name, contents) packed.
pub fn pack(program: &[u8], files: &[(String, Vec<u8>)], version: &str) -> Result<Vec<u8>, String> {
    let mut out = program.to_vec();
    let start = out.len();
    let mut index = Index { version: version.to_string(), files: Vec::new() };
    for (name, data) in files {
        if !valid_name(name) {
            return Err(format!("can't pack \"{name}\": not a plain file name"));
        }
        let packed = miniz_oxide::deflate::compress_to_vec(data, 8);
        index.files.push(Entry {
            name: name.clone(),
            size: data.len() as u64,
            sha256: sha256_hex(data),
            offset: (out.len() - start) as u64,
            packed: packed.len() as u64,
        });
        out.extend_from_slice(&packed);
    }
    let index_at = out.len();
    let json = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
    out.extend_from_slice(&json);
    out.extend_from_slice(MAGIC);
    for n in [start as u64, index_at as u64, json.len() as u64] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    Ok(out)
}

impl Payload {
    /// The payload of an installer's bytes; None if it has none (this
    /// program as built, or the uninstaller copy).
    pub fn read(bytes: Vec<u8>) -> Result<Option<Payload>, String> {
        if bytes.len() < FOOTER || &bytes[bytes.len() - FOOTER..bytes.len() - 24] != MAGIC {
            return Ok(None);
        }
        let n = |i: usize| {
            let at = bytes.len() - 24 + 8 * i;
            u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize
        };
        let (start, index_at, index_len) = (n(0), n(1), n(2));
        let end = bytes.len() - FOOTER;
        if start > index_at || index_at.checked_add(index_len) != Some(end) {
            return Err("the installer is damaged (its index doesn't fit); download it again".into());
        }
        let index: Index = serde_json::from_slice(&bytes[index_at..end]).map_err(|_| "the installer is damaged (its index can't be read); download it again".to_string())?;
        for e in &index.files {
            let fits = (e.offset as usize).checked_add(e.packed as usize).is_some_and(|x| start + x <= index_at);
            if !valid_name(&e.name) || !fits {
                return Err(format!("the installer is damaged (\"{}\"); download it again", e.name));
            }
        }
        Ok(Some(Payload { bytes, start, index }))
    }

    /// One file, unpacked and checked.
    pub fn file(&self, e: &Entry) -> Result<Vec<u8>, String> {
        let at = self.start + e.offset as usize;
        let packed = &self.bytes[at..at + e.packed as usize];
        let data = miniz_oxide::inflate::decompress_to_vec_with_limit(packed, e.size as usize)
            .map_err(|_| format!("{} is damaged in the installer; download it again", e.name))?;
        if data.len() as u64 != e.size || sha256_hex(&data) != e.sha256 {
            return Err(format!("{} is damaged in the installer; download it again", e.name));
        }
        Ok(data)
    }

    /// The setup program alone, without the payload: the uninstaller.
    pub fn program(&self) -> &[u8] {
        &self.bytes[..self.start]
    }

    /// The files' total size once installed.
    pub fn installed_size(&self) -> u64 {
        self.index.files.iter().map(|e| e.size).sum::<u64>() + self.start as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<(String, Vec<u8>)> {
        vec![
            ("tidepool.exe".into(), (0..50_000u32).map(|i| (i % 251) as u8).collect()),
            ("LICENSE-MIT".into(), b"MIT License".to_vec()),
            ("empty.txt".into(), Vec::new()),
        ]
    }

    #[test]
    fn packed_files_come_back_the_same() {
        let program = b"MZ this stands for the setup program".to_vec();
        let exe = pack(&program, &files(), "0.1.0").unwrap();
        let p = Payload::read(exe).unwrap().expect("a payload");
        assert_eq!(p.index.version, "0.1.0");
        assert_eq!(p.program(), &program[..]);
        for ((name, data), e) in files().iter().zip(&p.index.files) {
            assert_eq!(&e.name, name);
            assert_eq!(&p.file(e).unwrap(), data);
        }
        assert!(p.index.files[0].packed < 50_000, "compressed");
        assert_eq!(p.installed_size(), 50_000 + 11 + program.len() as u64);
    }

    #[test]
    fn a_program_without_payload_has_none() {
        assert!(Payload::read(b"MZ just the program".to_vec()).unwrap().is_none());
        assert!(Payload::read(Vec::new()).unwrap().is_none());
    }

    #[test]
    fn damage_is_refused() {
        let exe = pack(b"MZ", &files(), "0.1.0").unwrap();
        // A byte changed inside the first file's packed data.
        let mut bad = exe.clone();
        bad[2 + 10] ^= 0x55;
        let p = Payload::read(bad).unwrap().unwrap();
        assert!(p.file(&p.index.files[0]).is_err());
        assert!(p.file(&p.index.files[1]).is_ok(), "the others are fine");
        // Cut short: the footer no longer matches.
        let short = exe[..exe.len() - 3].to_vec();
        assert!(Payload::read(short).unwrap().is_none());
        // The index pointing past the end.
        let mut bad = exe.clone();
        let at = bad.len() - 8;
        bad[at] = bad[at].wrapping_add(1);
        assert!(Payload::read(bad).is_err());
    }

    #[test]
    fn only_plain_names_are_packed() {
        for ok in ["tidepool.exe", "LICENSE-MIT", "tidepool-engine.exe", "README.txt"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "..\\x.exe", "a/b", "a\\b", "C:x", ".hidden", "x..y", "con:"] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(pack(b"MZ", &[("..\\evil".into(), vec![1])], "0").is_err());
    }
}
