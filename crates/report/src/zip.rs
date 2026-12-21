//! ZIP canonique : fichiers non compressés, dans l'ordre donné, sans date ni commentaire. Le même
//! contenu donne toujours les mêmes octets, donc une archive se vérifie en la reconstruisant : ni
//! donnée cachée, ni doublon, ni compression piégée ne peut y passer.

/// CRC-32 (IEEE), exigé par le format.
const TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    let mut index = 0_u32;
    while i < 256 {
        let mut crc = index;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
        index += 1;
    }
    table
};

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |crc: u32, byte| {
        let [low, ..] = crc.to_le_bytes();
        (crc >> 8) ^ TABLE[usize::from(low ^ byte)]
    })
}

const LOCAL: u32 = 0x0403_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
/// Taille de l'en-tête local avant le nom.
const LOCAL_LEN: usize = 30;

/// Champs communs aux deux en-têtes : version 2.0, noms UTF-8, sans compression, 1980-01-01.
fn common(out: &mut Vec<u8>, name: u16, size: u32, crc: u32) {
    for v in [20_u16, 0x0800, 0, 0, 0x0021] {
        out.extend(v.to_le_bytes());
    }
    for v in [crc, size, size] {
        out.extend(v.to_le_bytes());
    }
    out.extend(name.to_le_bytes());
    out.extend(0_u16.to_le_bytes());
}

/// `None` si une limite du format est dépassée (4 Gio, 65 535 fichiers).
pub fn write(files: &[(&str, &[u8])]) -> Option<Vec<u8>> {
    let count = u16::try_from(files.len()).ok()?;
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let offset = u32::try_from(out.len()).ok()?;
        let len = u16::try_from(name.len()).ok()?;
        let size = u32::try_from(data.len()).ok()?;
        let crc = crc32(data);
        out.extend(LOCAL.to_le_bytes());
        common(&mut out, len, size, crc);
        out.extend(name.as_bytes());
        out.extend(*data);

        central.extend(CENTRAL.to_le_bytes());
        // Produit sous Unix : les droits (0644, fichier ordinaire) sont lus par les outils.
        central.extend(0x0314_u16.to_le_bytes());
        common(&mut central, len, size, crc);
        // Commentaire, disque, attributs internes.
        central.extend([0; 6]);
        central.extend((0o100_644_u32 << 16).to_le_bytes());
        central.extend(offset.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let start = u32::try_from(out.len()).ok()?;
    let size = u32::try_from(central.len()).ok()?;
    out.append(&mut central);
    out.extend(END.to_le_bytes());
    out.extend([0; 4]);
    out.extend(count.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend(size.to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0; 2]);
    Some(out)
}

/// Fichiers d'une archive canonique ; `None` pour toute autre archive, même valide.
pub fn read(bytes: &[u8]) -> Option<Vec<(&str, &[u8])>> {
    let mut files = Vec::new();
    let mut rest = bytes;
    while rest.starts_with(&LOCAL.to_le_bytes()) {
        let head = rest.get(..LOCAL_LEN)?;
        let size = u32::from_le_bytes(head.get(22..26)?.try_into().ok()?);
        let name = u16::from_le_bytes(head.get(26..28)?.try_into().ok()?);
        let body = &rest[LOCAL_LEN..];
        let (name, body) = body.split_at_checked(usize::from(name))?;
        let (data, next) = body.split_at_checked(usize::try_from(size).ok()?)?;
        files.push((std::str::from_utf8(name).ok()?, data));
        rest = next;
    }
    (write(&files)? == bytes).then_some(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_matches_the_reference_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn only_the_canonical_form_is_read() {
        let files: [(&str, &[u8]); 2] = [("a.txt", b"un"), ("d/é.txt", b"")];
        let bytes = write(&files).unwrap_or_default();
        assert_eq!(read(&bytes), Some(files.to_vec()));
        for i in 0..bytes.len() {
            // Octet modifié : refusé, ou lu comme un autre contenu, jamais comme l'original.
            let mut other = bytes.clone();
            other[i] ^= 1;
            assert_ne!(read(&other), Some(files.to_vec()), "octet {i}");
            assert_eq!(read(&bytes[..i]), None, "coupe {i}");
        }
        assert_eq!(read(&[bytes.as_slice(), b"x"].concat()), None);
        assert_eq!(read(&[b"x", bytes.as_slice()].concat()), None);
    }
}
