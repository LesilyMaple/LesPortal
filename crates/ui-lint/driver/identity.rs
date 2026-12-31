//! A detached receipt alone cannot establish which program was built.
//! Require the matching read-only record produced at link time as well.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

pub fn matches(file: &mut File, package: &str, bin: &str, inputs: &str) -> io::Result<bool> {
    fn word(buf: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes(buf[offset..offset + 2].try_into().unwrap())
    }
    fn dword(buf: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap())
    }
    let mut dos = [0u8; 64];
    file.rewind()?;
    file.read_exact(&mut dos)?;
    let pe_offset = u64::from(dword(&dos, 60));
    if pe_offset < dos.len() as u64 {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(pe_offset))?;
    let mut pe = [0u8; 24];
    file.read_exact(&mut pe)?;
    if &dos[..2] != b"MZ" || &pe[..4] != b"PE\0\0" || word(&pe, 4) != 0x8664 {
        return Ok(false);
    }
    let count = word(&pe, 6);
    let optional = word(&pe, 20);
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic)?;
    if !(1..=96).contains(&count) || optional < 2 || magic != [0x0b, 0x02] {
        return Ok(false);
    }
    let table = pe_offset + 24 + u64::from(optional);
    file.seek(SeekFrom::Start(table))?;
    let mut record = None;
    let expected = format!("LesPortal.UI/2\n{package}\n{bin}\n{inputs}\n");
    for _ in 0..count {
        let mut header = [0u8; 40];
        file.read_exact(&mut header)?;
        if &header[..8] != b".lpui\0\0\0" {
            continue;
        }
        let flags = dword(&header, 36);
        // initialized read-only data, never writable or executable
        if record.is_some()
            || flags & 0xe0000040 != 0x40000040
            || dword(&header, 8) as usize != expected.len()
            || !(dword(&header, 8)..=65536).contains(&dword(&header, 16))
            || u64::from(dword(&header, 20)) < table + u64::from(count) * 40
        {
            return Ok(false);
        }
        record = Some((dword(&header, 20), dword(&header, 16)));
    }
    let Some((offset, size)) = record else {
        return Ok(false);
    };
    file.seek(SeekFrom::Start(offset.into()))?;
    let mut bytes = vec![0u8; size as usize];
    file.read_exact(&mut bytes)?;
    Ok(bytes.starts_with(expected.as_bytes()) && bytes[expected.len()..].iter().all(|b| *b == 0))
}
