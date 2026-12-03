use super::Result;
use rustix::fs::{Mode, OFlags, open};
use std::{fs::File, io::Read, path::Path};

pub fn regular(path: &Path) -> Result<File> {
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err("desktop input must be a regular file".into());
    }
    Ok(file)
}

pub fn bounded_read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    regular(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(format!("desktop input exceeds its size limit: {}", path.display()).into());
    }
    Ok(data)
}

pub fn mach_o(reader: &mut impl Read) -> Result<(&'static str, String)> {
    fn word(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("Mach-O word"))
    }
    let mut header = [0; 32];
    reader.read_exact(&mut header)?;
    if word(&header, 0) != 0xfeed_facf || word(&header, 12) != 2 {
        return Err("desktop executable must be a thin 64-bit Mach-O executable".into());
    }
    let target = match word(&header, 4) {
        0x0100_000c => "aarch64-apple-darwin",
        0x0100_0007 => "x86_64-apple-darwin",
        _ => return Err("unsupported desktop Mach-O architecture".into()),
    };
    let count = word(&header, 16);
    let size = word(&header, 20) as usize;
    if !(1..=4096).contains(&count) || !(8..=1024 * 1024).contains(&size) {
        return Err("invalid desktop Mach-O command table size".into());
    }
    let mut commands = vec![0; size];
    reader.read_exact(&mut commands)?;
    let mut commands = commands.as_slice();
    let mut minimum = None;
    let mut entry = false;
    for _ in 0..count {
        if commands.len() < 8 {
            return Err("truncated desktop Mach-O commands".into());
        }
        let length = word(commands, 4) as usize;
        if length < 8 || length > commands.len() || !length.is_multiple_of(8) {
            return Err("invalid desktop Mach-O command length".into());
        }
        match word(commands, 0) {
            0x32 if length >= 24
                && word(commands, 8) == 1
                && minimum.is_none()
                && u64::from(word(commands, 20)) == ((length - 24) / 8) as u64 =>
            {
                minimum = Some(word(commands, 12));
            }
            0x24 if length == 16 && minimum.is_none() => minimum = Some(word(commands, 8)),
            0x32 | 0x24 | 0x25 | 0x2f | 0x30 => {
                return Err("desktop Mach-O must declare one macOS platform version".into());
            }
            0x8000_0028 if length == 24 && !entry => entry = true,
            0x8000_0028 => return Err("invalid desktop Mach-O entry point".into()),
            _ => {}
        }
        commands = &commands[length..];
    }
    let minimum = minimum
        .filter(|value| value >> 16 != 0)
        .ok_or("desktop Mach-O has no macOS deployment version")?;
    if !entry || !commands.is_empty() {
        return Err("desktop Mach-O lacks its entry point or contains extra command bytes".into());
    }
    Ok((
        target,
        format!(
            "{}.{}.{}",
            minimum >> 16,
            (minimum >> 8) & 255,
            minimum & 255
        ),
    ))
}
