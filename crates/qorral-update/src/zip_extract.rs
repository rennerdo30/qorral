//! Minimal, audited ZIP extractor for Qorral's verified QEMU runtime bundle.
//!
//! Supports Stored (0) and Deflate (8) entries, ZIP32 and ZIP64 sizes/offsets,
//! verifies CRC-32 for every extracted file, and rejects path traversal (`..`,
//! absolute paths, drive letters, NUL bytes). Uses only `flate2` and `crc32fast`,
//! which are already in the workspace dependency graph.

use crate::{Error, err};
use flate2::read::DeflateDecoder;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

const SIG_EOCD: u32 = 0x0605_4b50;
const SIG_CD: u32 = 0x0201_4b50;
const SIG_LFH: u32 = 0x0403_4b50;
const MAX_ENTRIES: usize = 10_000;
const MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB uncompressed guard

#[derive(Debug)]
struct CdEntry {
    name: String,
    method: u16,
    crc32: u32,
    comp_size: u64,
    uncomp_size: u64,
    local_offset: u64,
}

fn u16_le(b: &[u8], o: usize) -> Result<u16, Error> {
    let s = b.get(o..o + 2).ok_or_else(|| err("truncated zip archive"))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn u32_le(b: &[u8], o: usize) -> Result<u32, Error> {
    let s = b.get(o..o + 4).ok_or_else(|| err("truncated zip archive"))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn u64_le(b: &[u8], o: usize) -> Result<u64, Error> {
    let s = b.get(o..o + 8).ok_or_else(|| err("truncated zip archive"))?;
    Ok(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

/// Validates and joins a ZIP entry name onto `dest`, refusing any traversal.
pub fn safe_join(dest: &Path, name: &str) -> Result<PathBuf, Error> {
    if name.is_empty() || name.contains('\0') || name.starts_with('/') || name.starts_with('\\') {
        return Err(err(format!("refusing unsafe zip path `{name}`")));
    }
    let normalized = name.replace('\\', "/");
    let mut out = dest.to_path_buf();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return Err(err(format!("refusing unsafe zip path `{name}`")));
        }
        out.push(part);
    }
    // Double-check every component after dest is a normal segment.
    let rel = out.strip_prefix(dest).map_err(|_| err(format!("refusing unsafe zip path `{name}`")))?;
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(err(format!("refusing unsafe zip path `{name}`")));
    }
    Ok(out)
}

fn parse_central_directory(data: &[u8]) -> Result<Vec<CdEntry>, Error> {
    if data.len() < 22 {
        return Err(err("zip archive is too small"));
    }
    // Search backwards for End of Central Directory (max comment is 65535 bytes).
    let start = data.len().saturating_sub(22 + 65535);
    let mut eocd = None;
    for i in (start..=data.len() - 22).rev() {
        if u32_le(data, i)? == SIG_EOCD {
            let comment_len = u16_le(data, i + 20)? as usize;
            if i + 22 + comment_len == data.len() {
                eocd = Some(i);
                break;
            }
        }
    }
    let eocd = eocd.ok_or_else(|| err("zip end-of-central-directory record not found"))?;
    let total_entries = u16_le(data, eocd + 10)? as usize;
    let cd_size = u32_le(data, eocd + 12)? as usize;
    let cd_offset = u32_le(data, eocd + 16)? as usize;
    if total_entries > MAX_ENTRIES {
        return Err(err("zip archive has too many entries"));
    }
    let cd_end = cd_offset.checked_add(cd_size).ok_or_else(|| err("zip central directory overflow"))?;
    if cd_end > data.len() {
        return Err(err("zip central directory exceeds archive size"));
    }
    let mut entries = Vec::with_capacity(total_entries);
    let mut pos = cd_offset;
    for _ in 0..total_entries {
        if pos + 46 > cd_end || u32_le(data, pos)? != SIG_CD {
            return Err(err("corrupt zip central directory header"));
        }
        let method = u16_le(data, pos + 10)?;
        let crc32 = u32_le(data, pos + 16)?;
        let mut comp_size = u32_le(data, pos + 20)? as u64;
        let mut uncomp_size = u32_le(data, pos + 24)? as u64;
        let name_len = u16_le(data, pos + 28)? as usize;
        let extra_len = u16_le(data, pos + 30)? as usize;
        let comment_len = u16_le(data, pos + 32)? as usize;
        let mut local_offset = u32_le(data, pos + 42)? as u64;
        let name_start = pos + 46;
        let name_end = name_start + name_len;
        let extra_end = name_end + extra_len;
        let next_pos = extra_end + comment_len;
        if next_pos > cd_end {
            return Err(err("truncated zip central directory entry"));
        }
        let name = std::str::from_utf8(&data[name_start..name_end])
            .map_err(|_| err("zip entry name is not valid UTF-8"))?
            .to_string();
        // Parse ZIP64 extra field (header id 0x0001) if any 32-bit field is 0xFFFFFFFF.
        if comp_size == 0xFFFF_FFFF || uncomp_size == 0xFFFF_FFFF || local_offset == 0xFFFF_FFFF {
            let extra = &data[name_end..extra_end];
            let mut ep = 0;
            while ep + 4 <= extra.len() {
                let id = u16_le(extra, ep)?;
                let sz = u16_le(extra, ep + 2)? as usize;
                let body = extra.get(ep + 4..ep + 4 + sz).ok_or_else(|| err("truncated zip64 extra"))?;
                if id == 0x0001 {
                    let mut bp = 0;
                    if uncomp_size == 0xFFFF_FFFF {
                        uncomp_size = u64_le(body, bp)?;
                        bp += 8;
                    }
                    if comp_size == 0xFFFF_FFFF {
                        comp_size = u64_le(body, bp)?;
                        bp += 8;
                    }
                    if local_offset == 0xFFFF_FFFF {
                        local_offset = u64_le(body, bp)?;
                    }
                    break;
                }
                ep += 4 + sz;
            }
        }
        entries.push(CdEntry { name, method, crc32, comp_size, uncomp_size, local_offset });
        pos = next_pos;
    }
    Ok(entries)
}

/// Extracts `data` (a complete ZIP archive) into `dest`, calling `on_file(done, total)`
/// after each file. Returns the number of extracted files.
pub fn extract(data: &[u8], dest: &Path, mut on_file: impl FnMut(usize, usize)) -> Result<usize, Error> {
    let entries = parse_central_directory(data)?;
    let total_files = entries.iter().filter(|e| !e.name.ends_with('/') && !e.name.ends_with('\\')).count();
    let mut total_bytes: u64 = 0;
    let mut done_files = 0usize;

    std::fs::create_dir_all(dest).map_err(|e| err(format!("cannot create {}: {e}", dest.display())))?;

    for entry in &entries {
        if entry.name.ends_with('/') || entry.name.ends_with('\\') {
            let dir = safe_join(dest, &entry.name)?;
            std::fs::create_dir_all(&dir).map_err(|e| err(format!("cannot create {}: {e}", dir.display())))?;
            continue;
        }
        total_bytes = total_bytes.saturating_add(entry.uncomp_size);
        if total_bytes > MAX_TOTAL_BYTES {
            return Err(err("zip archive exceeds maximum uncompressed size (1 GiB)"));
        }
        let target = safe_join(dest, &entry.name)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| err(format!("cannot create {}: {e}", parent.display())))?;
        }
        let lfh = usize::try_from(entry.local_offset).map_err(|_| err("zip offset overflow"))?;
        if lfh + 30 > data.len() || u32_le(data, lfh)? != SIG_LFH {
            return Err(err(format!("corrupt local file header for `{}`", entry.name)));
        }
        let lfh_name_len = u16_le(data, lfh + 26)? as usize;
        let lfh_extra_len = u16_le(data, lfh + 28)? as usize;
        let payload_start = lfh + 30 + lfh_name_len + lfh_extra_len;
        let comp_len = usize::try_from(entry.comp_size).map_err(|_| err("zip size overflow"))?;
        let payload_end = payload_start.checked_add(comp_len).ok_or_else(|| err("zip payload overflow"))?;
        let compressed = data
            .get(payload_start..payload_end)
            .ok_or_else(|| err(format!("truncated payload for `{}`", entry.name)))?;

        let uncompressed = match entry.method {
            0 => compressed.to_vec(),
            8 => {
                let mut dec = DeflateDecoder::new(compressed);
                let cap = usize::try_from(entry.uncomp_size).unwrap_or(0).min(64 * 1024 * 1024);
                let mut buf = Vec::with_capacity(cap);
                dec.read_to_end(&mut buf).map_err(|e| err(format!("failed to inflate `{}`: {e}", entry.name)))?;
                buf
            }
            m => return Err(err(format!("unsupported zip compression method {m} for `{}`", entry.name))),
        };
        if uncompressed.len() as u64 != entry.uncomp_size {
            return Err(err(format!("size mismatch extracting `{}`", entry.name)));
        }
        let actual_crc = crc32fast::hash(&uncompressed);
        if actual_crc != entry.crc32 {
            return Err(err(format!("CRC-32 mismatch extracting `{}`", entry.name)));
        }
        std::fs::write(&target, &uncompressed).map_err(|e| err(format!("cannot write {}: {e}", target.display())))?;
        done_files += 1;
        on_file(done_files, total_files);
    }
    Ok(done_files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    /// Builds a minimal valid ZIP archive in memory (stored or deflated entries).
    fn make_zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, content, deflate) in files {
            let offset = out.len() as u32;
            let crc = crc32fast::hash(content);
            let (method, payload) = if deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(content).unwrap();
                (8u16, enc.finish().unwrap())
            } else {
                (0u16, content.to_vec())
            };
            // Local file header
            out.extend_from_slice(&SIG_LFH.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(content.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&payload);
            // Central directory header
            cd.extend_from_slice(&SIG_CD.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(content.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        // EOCD
        out.extend_from_slice(&SIG_EOCD.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn extracts_stored_and_deflated_files_and_rejects_traversal() {
        let dir = std::env::temp_dir().join(format!("qorral-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let z = make_zip(&[("hello.txt", b"hello world", false), ("share/fw.fd", &vec![0xABu8; 4096], true)]);
        let mut seen = Vec::new();
        let n = extract(&z, &dir, |d, t| seen.push((d, t))).unwrap();
        assert_eq!(n, 2);
        assert_eq!(seen, [(1, 2), (2, 2)]);
        assert_eq!(std::fs::read(dir.join("hello.txt")).unwrap(), b"hello world");
        assert_eq!(std::fs::read(dir.join("share/fw.fd")).unwrap(), vec![0xABu8; 4096]);
        let _ = std::fs::remove_dir_all(&dir);

        // Path traversal is refused.
        for bad in ["../evil.exe", "/etc/passwd", r"\windows\system32", "C:evil.dll", "a/../../b"] {
            assert!(safe_join(&dir, bad).is_err(), "{bad}");
        }
        // Corrupt CRC is refused.
        let mut corrupt = make_zip(&[("a.txt", b"abcdef", false)]);
        let pos = corrupt.windows(6).position(|w| w == b"abcdef").unwrap();
        corrupt[pos] ^= 0xFF;
        assert!(extract(&corrupt, &dir, |_, _| {}).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
