//! Strict local volume resolution, from htop-win e145cb7 (MIT).
#[must_use]
/// The NT path of a strict drive-letter `Win32` path whose drive is a local
/// disk volume, or `None`. `dos_device` resolves an upper-case drive letter
/// to its DOS device target.
pub fn native_volume_path(
    win32_path: &str,
    dos_device: impl Fn(u8) -> Option<String>,
) -> Option<String> {
    let (letter, rest) = match win32_path.as_bytes() {
        [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic() => {
            (letter.to_ascii_uppercase(), &win32_path[3..])
        }
        _ => return None,
    };
    // Plain names only: no empty, "." or ".." components, and none of the
    // characters Win32 would reinterpret ('/') or that select streams (':').
    let plain_component = |name: &str| {
        !name.is_empty() && name != "." && name != ".." && !name.contains(['/', ':', '\0'])
    };
    if !rest.split('\\').all(plain_component) {
        return None;
    }
    let device = dos_device(letter)?;
    is_local_volume_device(&device).then(|| format!("{device}\\{rest}"))
}

/// Exactly `\Device\HarddiskVolume<N>`: the device object of a local disk
/// volume, with nothing after the number.
fn is_local_volume_device(device: &str) -> bool {
    device
        .strip_prefix(r"\Device\HarddiskVolume")
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_stat_unc_stream_relative_or_mapped_targets() {
        let local = |_| Some(r"\Device\HarddiskVolume3".to_owned());
        for path in [
            r"\\server\a",
            r"\\?\c:\x",
            r"C:\a\..\b",
            r"C:\x:s",
            r"c:\",
            r"C:foo",
            r"U:/exe",
        ] {
            assert_eq!(native_volume_path(path, local), None);
        }
        let path = r"D:\Tools\app.exe";
        for target in [
            r"\Device\Mup",
            r"\Device\HarddiskVolume5\other",
            r"\??\C:\x",
        ] {
            assert_eq!(native_volume_path(path, |_| Some(target.into())), None);
        }
        assert_eq!(
            native_volume_path(path, local).as_deref(),
            Some(r"\Device\HarddiskVolume3\Tools\app.exe")
        );
    }
}
