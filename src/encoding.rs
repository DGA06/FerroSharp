//! Loading and writing text without changing anything the user did not edit:
//! encoding, byte order mark and line endings all survive a round trip.

use encoding_rs::WINDOWS_1252;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl FileEncoding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 mit BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Windows1252 => "Windows-1252",
        }
    }
}

/// Decodes file contents. Fails for binary files rather than showing garbage
/// that autosave would then write back.
pub fn decode(bytes: &[u8]) -> Result<(String, FileEncoding), String> {
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return match std::str::from_utf8(rest) {
            Ok(text) => Ok((text.to_owned(), FileEncoding::Utf8Bom)),
            Err(_) => Err("Die Datei enthält ungültiges UTF-8.".into()),
        };
    }
    if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
        return decode_utf16(rest, u16::from_le_bytes).map(|t| (t, FileEncoding::Utf16Le));
    }
    if let Some(rest) = bytes.strip_prefix(b"\xFE\xFF") {
        return decode_utf16(rest, u16::from_be_bytes).map(|t| (t, FileEncoding::Utf16Be));
    }
    if bytes.contains(&0) {
        return Err("Binärdateien können nicht bearbeitet werden.".into());
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok((text.to_owned(), FileEncoding::Utf8)),
        Err(_) => {
            let (text, _) = WINDOWS_1252.decode_without_bom_handling(bytes);
            Ok((text.into_owned(), FileEncoding::Windows1252))
        }
    }
}

fn decode_utf16(bytes: &[u8], read: fn([u8; 2]) -> u16) -> Result<String, String> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return Err("Die Datei enthält ungültiges UTF-16.".into());
    }
    let units: Vec<u16> = pairs.iter().map(|pair| read(*pair)).collect();
    String::from_utf16(&units).map_err(|_| "Die Datei enthält ungültiges UTF-16.".into())
}

/// Encodes text. If the text no longer fits into Windows-1252 it is written as
/// UTF-8 with BOM instead; the returned encoding says what was used.
pub fn encode(text: &str, encoding: FileEncoding) -> (Vec<u8>, FileEncoding) {
    let with_bom = |bom: &[u8], body: Vec<u8>| [bom, &body].concat();
    let bytes = match encoding {
        FileEncoding::Utf8 => text.as_bytes().to_vec(),
        FileEncoding::Utf8Bom => with_bom(b"\xEF\xBB\xBF", text.as_bytes().to_vec()),
        FileEncoding::Utf16Le => with_bom(
            b"\xFF\xFE",
            text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        ),
        FileEncoding::Utf16Be => with_bom(
            b"\xFE\xFF",
            text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        ),
        FileEncoding::Windows1252 => {
            let (bytes, _, unmappable) = WINDOWS_1252.encode(text);
            if unmappable {
                return encode(text, FileEncoding::Utf8Bom);
            }
            bytes.into_owned()
        }
    };
    (bytes, encoding)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(bytes: &[u8], expected: FileEncoding) {
        let (text, encoding) = decode(bytes).unwrap();
        assert_eq!(encoding, expected);
        assert_eq!(encode(&text, encoding), (bytes.to_vec(), expected));
    }

    #[test]
    fn preserves_bytes_exactly() {
        round_trip("a\r\nb\nü\r".as_bytes(), FileEncoding::Utf8);
        round_trip(b"\xEF\xBB\xBFclass A {}\r\n", FileEncoding::Utf8Bom);
        round_trip(b"\xFF\xFEa\0\r\0\n\0", FileEncoding::Utf16Le);
        round_trip(b"\xFE\xFF\0a\0\n", FileEncoding::Utf16Be);
        round_trip(b"// Gr\xFC\xDFe\r\n", FileEncoding::Windows1252);
        let every_byte: Vec<u8> = (1..=255).collect();
        round_trip(&every_byte, FileEncoding::Windows1252);
        round_trip(b"", FileEncoding::Utf8);
    }

    #[test]
    fn refuses_binary_and_broken_files() {
        assert!(decode(b"MZ\0\x01").is_err());
        assert!(decode(b"\xEF\xBB\xBF\xFF").is_err());
        assert!(decode(b"\xFF\xFEa").is_err());
    }

    #[test]
    fn upgrades_when_text_does_not_fit() {
        let (bytes, encoding) = encode("→", FileEncoding::Windows1252);
        assert_eq!(encoding, FileEncoding::Utf8Bom);
        assert_eq!(decode(&bytes).unwrap().0, "→");
    }
}
