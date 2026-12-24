//! An Office file as a zip whose untouched parts are never repacked.
//!
//! A part that nobody changes keeps its packed bytes, so pictures, fonts,
//! masters, charts and macros leave exactly as they came in.

use super::Fail;
use std::collections::BTreeMap;

pub const MAX_FILE: usize = 50 * 1024 * 1024;
const MAX_PART: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 5_000;

#[derive(Clone, PartialEq, Eq)]
struct Entry {
    name: String,
    method: u16,
    crc: u32,
    size: u32,
    packed: Vec<u8>,
}

#[derive(Clone)]
pub struct Package {
    entries: Vec<Entry>,
}

fn broken(what: &str) -> Fail {
    Fail::new(
        "FILE_UNREADABLE",
        format!("Not a readable Office file: {what}"),
    )
}

fn u16at(b: &[u8], o: usize) -> Result<usize, Fail> {
    let s = b.get(o..o + 2).ok_or_else(|| broken("cut short"))?;
    Ok(usize::from(u16::from_le_bytes([s[0], s[1]])))
}

fn u32at(b: &[u8], o: usize) -> Result<u32, Fail> {
    let s = b.get(o..o + 4).ok_or_else(|| broken("cut short"))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

impl Package {
    pub fn read(bytes: &[u8]) -> Result<Self, Fail> {
        if bytes.len() > MAX_FILE {
            return Err(Fail::new("FILE_TOO_BIG", "The file is larger than 50 MB"));
        }
        if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
            return Err(Fail::new(
                "FILE_UNREADABLE",
                "An old .doc/.xls/.ppt file, or one with a password: save it as .docx, .xlsx or .pptx first",
            ));
        }
        let floor = bytes.len().saturating_sub(65_557);
        let end = (floor..bytes.len().saturating_sub(21))
            .rev()
            .find(|&i| bytes[i..].starts_with(b"PK\x05\x06"))
            .ok_or_else(|| broken("no directory"))?;
        let count = u16at(bytes, end + 10)?;
        if count > MAX_ENTRIES {
            return Err(broken("too many parts"));
        }
        let mut pos = u32at(bytes, end + 16)? as usize;
        let mut entries: Vec<Entry> = Vec::with_capacity(count);
        for _ in 0..count {
            if bytes.get(pos..pos + 4) != Some(b"PK\x01\x02") {
                return Err(broken("bad directory"));
            }
            if u16at(bytes, pos + 8)? & 1 != 0 {
                return Err(Fail::new("FILE_UNREADABLE", "The file has a password"));
            }
            let method = u16at(bytes, pos + 10)? as u16;
            let crc = u32at(bytes, pos + 16)?;
            let packed_len = u32at(bytes, pos + 20)? as usize;
            let size = u32at(bytes, pos + 24)?;
            let name_len = u16at(bytes, pos + 28)?;
            let extra = u16at(bytes, pos + 30)?;
            let comment = u16at(bytes, pos + 32)?;
            let local = u32at(bytes, pos + 42)? as usize;
            let name = bytes
                .get(pos + 46..pos + 46 + name_len)
                .and_then(|n| std::str::from_utf8(n).ok())
                .ok_or_else(|| broken("bad part name"))?
                .to_string();
            if bytes.get(local..local.saturating_add(4)) != Some(b"PK\x03\x04") {
                return Err(broken("bad part"));
            }
            let data = local + 30 + u16at(bytes, local + 26)? + u16at(bytes, local + 28)?;
            let packed = bytes
                .get(data..data.saturating_add(packed_len))
                .ok_or_else(|| broken("part cut short"))?
                .to_vec();
            if entries.iter().any(|e| e.name == name) {
                return Err(broken("the same part twice"));
            }
            entries.push(Entry {
                name,
                method,
                crc,
                size,
                packed,
            });
            pos += 46 + name_len + extra + comment;
        }
        Ok(Self { entries })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.name.as_str())
    }

    pub fn has(&self, name: &str) -> bool {
        self.names().any(|n| n == name)
    }

    pub fn text(&self, name: &str) -> Result<String, Fail> {
        let e = self
            .entries
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| broken("a needed part is missing"))?;
        if e.size as usize > MAX_PART {
            return Err(Fail::new(
                "FILE_TOO_BIG",
                "One part of the file is too large",
            ));
        }
        let data = match e.method {
            0 => e.packed.clone(),
            8 => {
                crate::template::inflate_max(&e.packed, MAX_PART).map_err(|_| broken("bad data"))?
            }
            _ => return Err(broken("unknown packing")),
        };
        if data.len() != e.size as usize || crate::docgen::crc32(&data) != e.crc {
            return Err(broken("checksum"));
        }
        String::from_utf8(data).map_err(|_| broken("text is not UTF-8"))
    }

    /// Same parts in the same order; only `changed` ones get new bytes.
    pub fn with(&self, changed: &BTreeMap<String, String>) -> Self {
        let mut next = self.clone();
        for e in &mut next.entries {
            if let Some(text) = changed.get(&e.name) {
                e.method = 0;
                e.crc = crate::docgen::crc32(text.as_bytes());
                e.size = text.len() as u32;
                e.packed = text.as_bytes().to_vec();
            }
        }
        next
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut dir = Vec::new();
        for e in &self.entries {
            let at = out.len() as u32;
            let mut head = Vec::with_capacity(26);
            head.extend_from_slice(&20u16.to_le_bytes());
            head.extend_from_slice(&0x0800u16.to_le_bytes());
            head.extend_from_slice(&e.method.to_le_bytes());
            head.extend_from_slice(&[0, 0, 0x21, 0]); // 1980-01-01: same input, same file
            head.extend_from_slice(&e.crc.to_le_bytes());
            head.extend_from_slice(&(e.packed.len() as u32).to_le_bytes());
            head.extend_from_slice(&e.size.to_le_bytes());
            head.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&head);
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(e.name.as_bytes());
            out.extend_from_slice(&e.packed);
            dir.extend_from_slice(b"PK\x01\x02");
            dir.extend_from_slice(&20u16.to_le_bytes());
            dir.extend_from_slice(&head);
            dir.extend_from_slice(&[0; 12]);
            dir.extend_from_slice(&at.to_le_bytes());
            dir.extend_from_slice(e.name.as_bytes());
        }
        let at = out.len() as u32;
        let count = (self.entries.len() as u16).to_le_bytes();
        out.extend_from_slice(&dir);
        out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
        out.extend_from_slice(&count);
        out.extend_from_slice(&count);
        out.extend_from_slice(&(dir.len() as u32).to_le_bytes());
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }

    /// The names of the parts whose stored bytes differ, or `None` when the
    /// list of parts itself differs.
    pub fn changed_parts(&self, other: &Self) -> Option<Vec<String>> {
        if !self.names().eq(other.names()) {
            return None;
        }
        Some(
            self.entries
                .iter()
                .zip(&other.entries)
                .filter(|(a, b)| a != b)
                .map(|(a, _)| a.name.clone())
                .collect(),
        )
    }

    /// `rId -> part` for a part, from its .rels file.
    pub fn rels(&self, part: &str) -> Result<BTreeMap<String, Rel>, Fail> {
        let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
        let rels = format!("{dir}/_rels/{file}.rels");
        let mut out = BTreeMap::new();
        if !self.has(&rels) {
            return Ok(out);
        }
        let xml = self.text(&rels)?;
        for tok in super::xml::scan(&xml)? {
            if let super::xml::Tok::Open {
                name, start, end, ..
            } = tok
            {
                if name.rsplit(':').next() != Some("Relationship") {
                    continue;
                }
                let tag = &xml[start..end];
                let get = |a| super::xml::attr(tag, a).unwrap_or_default();
                let target = get("Target");
                let mut path: Vec<&str> = if target.starts_with('/') {
                    Vec::new()
                } else {
                    dir.split('/').filter(|s| !s.is_empty()).collect()
                };
                for seg in target.split('/') {
                    match seg {
                        "" | "." => {}
                        ".." => {
                            path.pop();
                        }
                        s => path.push(s),
                    }
                }
                let kind = get("Type");
                out.insert(
                    get("Id"),
                    Rel {
                        kind: kind.rsplit('/').next().unwrap_or("").to_string(),
                        part: path.join("/"),
                    },
                );
            }
        }
        Ok(out)
    }
}

pub struct Rel {
    pub kind: String,
    pub part: String,
}
