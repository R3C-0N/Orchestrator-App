//! Images collées dans la saisie (demande de l'utilisateur, 2026-11-20).
//!
//! Une image collée depuis le presse-papiers n'a pas de chemin dans la page,
//! et l'interface ne peut pas écrire sur le disque. Elle envoie donc l'image
//! dans le texte du message, sous la forme d'un jeton
//! `⟦orchestrator:data:image/<type>;base64,<données>⟧` ; avant de transmettre
//! le message à `claude.exe`, le cœur écrit chaque image dans un dossier
//! temporaire (`%TEMP%\orchestrator\images-collées\`) et remplace le jeton par
//! le chemin du fichier, que Claude lit lui-même. Aucune commande ni
//! permission nouvelle : le contrat entre l'interface et le cœur est inchangé.

use std::path::{Path, PathBuf};

use super::types::CoreError;

pub const OPEN: &str = "⟦orchestrator:data:image/";
pub const CLOSE: char = '⟧';

/// Au-delà, une image collée est refusée (le message part par stdin).
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// Dossier des images collées : `<temp>\orchestrator\images-collées`.
pub fn paste_dir() -> PathBuf {
    std::env::temp_dir()
        .join("orchestrator")
        .join("images-collées")
}

/// Remplace chaque jeton d'image de `text` par le chemin du fichier écrit
/// dans `dir`. Sans jeton, `text` est rendu tel quel, sans rien écrire.
pub fn materialize(text: &str, dir: &Path) -> Result<String, CoreError> {
    if !text.contains(OPEN) {
        return Ok(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(OPEN) {
        out.push_str(&rest[..at]);
        let body = &rest[at + OPEN.len()..];
        let end = body
            .find(CLOSE)
            .ok_or_else(|| bad("jeton d'image non fermé"))?;
        let path = write_image(&body[..end], dir)?;
        out.push_str(&path.to_string_lossy());
        rest = &body[end + CLOSE.len_utf8()..];
    }
    out.push_str(rest);
    Ok(out)
}

fn bad(why: &str) -> CoreError {
    CoreError::InvalidArgument(format!("image collée : {why}"))
}

/// `<type>;base64,<données>` → fichier `<uuid>.<ext>` dans `dir`.
fn write_image(spec: &str, dir: &Path) -> Result<PathBuf, CoreError> {
    let (mime, data) = spec
        .split_once(";base64,")
        .ok_or_else(|| bad("encodage attendu : base64"))?;
    let ext = match mime.to_ascii_lowercase().as_str() {
        "png" => "png",
        "jpeg" | "jpg" => "jpg",
        "gif" => "gif",
        "webp" => "webp",
        "bmp" => "bmp",
        other => return Err(bad(&format!("type non pris en charge : image/{other}"))),
    };
    if data.len() / 4 * 3 > MAX_IMAGE_BYTES {
        return Err(bad("plus de 20 Mo"));
    }
    let bytes = decode_base64(data).ok_or_else(|| bad("base64 invalide"))?;
    std::fs::create_dir_all(dir).map_err(|e| CoreError::Io(e.to_string()))?;
    let path = dir.join(format!("{}.{ext}", uuid::Uuid::new_v4()));
    std::fs::write(&path, bytes).map_err(|e| CoreError::Io(e.to_string()))?;
    Ok(path)
}

/// Base64 standard (`+/`, remplissage `=` facultatif) ; `None` si invalide.
pub fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    // Un seul caractère dans le dernier groupe ne fait pas un octet.
    if s.len() % 4 == 1 {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        std::env::temp_dir()
            .join("orchestrator-test-pasted")
            .join(uuid::Uuid::new_v4().to_string())
    }

    #[test]
    fn base64_standard() {
        assert_eq!(decode_base64("").unwrap(), b"");
        assert_eq!(decode_base64("Zg==").unwrap(), b"f");
        assert_eq!(decode_base64("Zm8=").unwrap(), b"fo");
        assert_eq!(decode_base64("Zm9v").unwrap(), b"foo");
        assert_eq!(decode_base64("Zm9vYmFy").unwrap(), b"foobar");
        assert_eq!(decode_base64("/+8=").unwrap(), [0xff, 0xef]);
        assert!(decode_base64("Zm9v!").is_none());
        assert!(decode_base64("Z").is_none());
    }

    #[test]
    fn sans_jeton_rien_n_est_ecrit() {
        let dir = tmp();
        assert_eq!(materialize("bonjour", &dir).unwrap(), "bonjour");
        assert!(!dir.exists());
    }

    #[test]
    fn jeton_remplace_par_le_chemin_du_fichier() {
        let dir = tmp();
        let text =
            format!("vois {OPEN}png;base64,iVBORw0KGgo={CLOSE} et {OPEN}jpeg;base64,/9j/{CLOSE}.");
        let out = materialize(&text, &dir).unwrap();
        assert!(!out.contains(OPEN));
        let paths: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(paths.len(), 2);
        let png = paths
            .iter()
            .find(|p| p.extension().unwrap() == "png")
            .unwrap();
        let jpg = paths
            .iter()
            .find(|p| p.extension().unwrap() == "jpg")
            .unwrap();
        assert_eq!(
            std::fs::read(png).unwrap(),
            [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
        );
        assert_eq!(std::fs::read(jpg).unwrap(), [0xff, 0xd8, 0xff]);
        assert_eq!(out, format!("vois {} et {}.", png.display(), jpg.display()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn jeton_invalide_refuse() {
        let dir = tmp();
        for text in [
            format!("{OPEN}png;base64,iVBO"),
            format!("{OPEN}svg+xml;base64,PHN2Zz4={CLOSE}"),
            format!("{OPEN}png,iVBO{CLOSE}"),
            format!("{OPEN}png;base64,@@@@{CLOSE}"),
        ] {
            assert!(matches!(
                materialize(&text, &dir),
                Err(CoreError::InvalidArgument(_))
            ));
        }
        assert!(!dir.exists());
    }
}
