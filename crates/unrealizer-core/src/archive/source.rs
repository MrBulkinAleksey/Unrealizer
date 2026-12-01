//! Random-access byte sources for archives. Real `.pak` / `.ucas` files are
//! gigabytes, so readers fetch only the ranges they need instead of loading
//! whole files.

use crate::error::{ParseError, Result};
use std::path::Path;

pub trait ReadAt: Send + Sync {
    fn size(&self) -> u64;
    fn read_into(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()>;

    fn read_at(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
        let end = offset.checked_add(len as u64);
        if end.is_none_or(|e| e > self.size()) {
            return Err(ParseError::UnexpectedEof {
                offset,
                needed: len,
                available: self.size().saturating_sub(offset) as usize,
            });
        }
        let mut buf = vec![0u8; len];
        self.read_into(offset, &mut buf)?;
        Ok(buf)
    }
}

impl ReadAt for Vec<u8> {
    fn size(&self) -> u64 {
        self.len() as u64
    }
    fn read_into(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let start = offset as usize;
        buf.copy_from_slice(&self[start..start + buf.len()]);
        Ok(())
    }
}

/// A file opened for positional reads (no shared cursor, so one archive can
/// serve several threads).
pub struct FileSource {
    file: std::fs::File,
    len: u64,
}

impl FileSource {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self { file, len })
    }
}

impl ReadAt for FileSource {
    fn size(&self) -> u64 {
        self.len
    }

    #[cfg(unix)]
    fn read_into(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(&self.file, buf, offset)
    }

    #[cfg(windows)]
    fn read_into(&self, mut offset: u64, mut buf: &mut [u8]) -> std::io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            let n = self.file.seek_read(buf, offset)?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            offset += n as u64;
            buf = &mut buf[n..];
        }
        Ok(())
    }
}

/// Little-endian cursor over an in-memory index block.
pub(crate) struct Cursor<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len());
        let Some(end) = end else {
            return Err(ParseError::UnexpectedEof {
                offset: self.pos as u64,
                needed: n,
                available: self.data.len().saturating_sub(self.pos),
            });
        };
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.bytes(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }
    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
    }
    /// Bounded element count, so a corrupt count cannot allocate gigabytes.
    pub fn count(&mut self, min_elem_size: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        let left = self.data.len() - self.pos;
        if n.saturating_mul(min_elem_size.max(1)) > left {
            return Err(ParseError::InvalidData {
                offset: self.pos as u64,
                message: format!("count {n} does not fit in the remaining {left} bytes"),
            });
        }
        Ok(n)
    }
    /// `FString`: i32 length including the terminator; negative = UTF-16.
    pub fn fstring(&mut self) -> Result<String> {
        let at = self.pos as u64;
        let len = self.i32()?;
        if len == 0 {
            return Ok(String::new());
        }
        if len > 0 {
            let b = self.bytes(len as usize)?;
            let b = b.strip_suffix(&[0]).unwrap_or(b);
            Ok(String::from_utf8_lossy(b).into_owned())
        } else {
            let n = len.unsigned_abs() as usize;
            if n > 1 << 20 {
                return Err(ParseError::InvalidStringLength {
                    offset: at,
                    length: len as i64,
                });
            }
            let b = self.bytes(n * 2)?;
            let units: Vec<u16> = b
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            Ok(String::from_utf16_lossy(&units))
        }
    }
}
