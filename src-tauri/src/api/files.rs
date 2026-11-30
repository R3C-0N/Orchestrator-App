//! J20 (étape B, décision 29) : fiche d'un fichier de l'orbe des fichiers
//! vus. `open_path` ouvre un fichier vu par un agent avec l'application
//! associée (`mode = "open"`, extensions de texte et de code seulement) ou le
//! montre dans l'Explorateur (`mode = "reveal"`). Rien n'est jamais exécuté :
//! une extension hors de la liste est refusée en `open` (l'interface propose
//! alors l'Explorateur).
//!
//! Validation stricte du chemin ([`validate_open_path`]) : absolu, local
//! (lecteur `X:\`, ni UNC `\\serveur\…` ni préfixe `\\?\`), sans `..`, sans
//! caractère de contrôle, au plus [`OPEN_PATH_MAX`] octets, fichier existant
//! (pas un dossier). La vérification d'extension porte sur le chemin donné
//! et sur le chemin résolu (lien symbolique).
//!
//! Hors de l'hôte de sessions (`HOST_FILES`) : ne change pas `host_fp`.

use std::path::{Component, Path, PathBuf};
#[cfg(windows)]
use std::path::Prefix;

use super::types::CoreError;

/// Longueur maximale d'un chemin reçu.
pub const OPEN_PATH_MAX: usize = 4096;

/// Extensions ouvertes avec l'application associée. Même liste que
/// `EDITOR_EXTENSIONS` de `src/lib/state/orb.ts`. Aucune extension que
/// Windows ou un interpréteur courant exécute (`js`, `vbs`, `py`, `ps1`,
/// `bat`, `cmd`, `html`, `lnk`…).
pub const EDITOR_EXTENSIONS: &[&str] = &[
    "txt", "md", "markdown", "rst", "adoc", "log", "csv", "tsv", "json", "jsonc", "json5", "yaml", "yml",
    "toml", "ini", "cfg", "conf", "properties", "env", "lock", "ts", "tsx", "mts", "cts", "jsx", "svelte",
    "vue", "astro", "css", "scss", "sass", "less", "rs", "go", "java", "kt", "scala", "c", "h", "cc", "cpp",
    "cxx", "hpp", "hh", "cs", "fs", "swift", "m", "mm", "sql", "graphql", "gql", "proto", "xml", "xsd",
    "gradle", "cmake", "mk", "dockerfile", "tf", "hcl", "diff", "patch", "gitignore", "gitattributes",
    "editorconfig",
];

/// Mode d'ouverture demandé par l'interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    Open,
    Reveal,
}

impl OpenMode {
    pub fn parse(s: &str) -> Result<Self, CoreError> {
        match s {
            "open" => Ok(Self::Open),
            "reveal" => Ok(Self::Reveal),
            _ => Err(CoreError::InvalidArgument(format!("mode inconnu : {s}"))),
        }
    }
}

/// Extension (minuscules) du dernier segment ; sans point : le nom entier
/// (`Dockerfile`), comme `extensionOf` de l'interface.
pub fn extension_of(p: &Path) -> String {
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    match name.rfind('.') {
        Some(i) => name[i + 1..].to_ascii_lowercase(),
        None => name.to_ascii_lowercase(),
    }
}

pub fn is_editor_extension(p: &Path) -> bool {
    let e = extension_of(p);
    EDITOR_EXTENSIONS.contains(&e.as_str())
}

/// Forme du chemin, sans toucher au disque : chemin `X:\…` absolu, local,
/// sans `..`. Les `/` sont acceptés (chemins normalisés de l'interface,
/// `c:/a/b.ts`) et rendus en `\`.
pub fn check_path_shape(raw: &str) -> Result<PathBuf, CoreError> {
    let refuse = |why: &str| Err(CoreError::InvalidArgument(format!("chemin refusé : {why}")));
    if raw.is_empty() || raw.len() > OPEN_PATH_MAX {
        return refuse("vide ou trop long");
    }
    if raw.chars().any(|c| c.is_control()) {
        return refuse("caractère de contrôle");
    }
    let s = raw.replace('/', "\\");
    if s.starts_with("\\\\") {
        return refuse("chemin réseau ou préfixé");
    }
    let b = s.as_bytes();
    if !(b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\') {
        return refuse("chemin absolu attendu (X:\\…)");
    }
    let p = PathBuf::from(&s);
    for c in p.components() {
        match c {
            Component::ParentDir => return refuse("« .. » interdit"),
            #[cfg(windows)]
            Component::Prefix(px) if !matches!(px.kind(), Prefix::Disk(_)) => return refuse("préfixe non local"),
            _ => {}
        }
    }
    Ok(p)
}

/// Validation complète : forme, fichier existant (pas un dossier) et, en
/// `open`, extension de texte/code sur le chemin donné et sur sa cible.
/// Rend le chemin à ouvrir (le chemin donné, mis en forme `\`).
pub fn validate_open_path(raw: &str, mode: OpenMode) -> Result<PathBuf, CoreError> {
    let p = check_path_shape(raw)?;
    let meta = std::fs::metadata(&p).map_err(|e| CoreError::InvalidArgument(format!("fichier introuvable : {e}")))?;
    if !meta.is_file() {
        return Err(CoreError::InvalidArgument("pas un fichier".into()));
    }
    if mode == OpenMode::Open {
        let target = std::fs::canonicalize(&p).map_err(|e| CoreError::Io(format!("chemin illisible : {e}")))?;
        if !is_editor_extension(&p) || !is_editor_extension(&target) {
            return Err(CoreError::InvalidArgument(format!(
                "type de fichier non ouvert (.{}) : l'afficher dans l'Explorateur",
                extension_of(&p)
            )));
        }
    }
    Ok(p)
}

/// J20 : ouvre un fichier vu par un agent (`open`) ou le montre dans
/// l'Explorateur (`reveal`). Voir le module.
#[tauri::command(rename_all = "snake_case")]
pub async fn open_path(path: String, mode: String) -> Result<(), CoreError> {
    let mode = OpenMode::parse(&mode)?;
    let p = validate_open_path(&path, mode)?;
    tokio::task::spawn_blocking(move || match mode {
        OpenMode::Open => shell_open_file(&p),
        OpenMode::Reveal => reveal_in_explorer(&p),
    })
    .await
    .map_err(|e| CoreError::Io(format!("open_path : {e}")))?
}

/// Ouvre un fichier déjà validé avec l'application associée (`ShellExecuteW`,
/// verbe `open`, dossier de travail : celui du fichier).
#[cfg(windows)]
fn shell_open_file(p: &Path) -> Result<(), CoreError> {
    use std::ffi::c_void;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> *mut c_void;
    }
    const SW_SHOWNORMAL: i32 = 1;

    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let file = wide(&p.to_string_lossy());
    let dir = wide(&p.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default());
    let verb = wide("open");
    // SAFETY : chaînes UTF-16 terminées par 0, vivantes pendant l'appel ;
    // pointeurs nuls permis pour la fenêtre et les paramètres.
    let r = unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), dir.as_ptr(), SW_SHOWNORMAL)
    };
    // Succès : valeur > 32 (documentation de ShellExecuteW) ; 31 : aucune association.
    match r as usize {
        n if n > 32 => Ok(()),
        31 => Err(CoreError::Unsupported("aucune application associée à ce type de fichier".into())),
        n => Err(CoreError::Io(format!("ouverture impossible (ShellExecuteW : {n})"))),
    }
}

/// Montre le fichier sélectionné dans l'Explorateur (`explorer.exe
/// /select,"<chemin>"`, exe pris dans `%WINDIR%`). Le chemin validé ne peut
/// pas contenir de `"` (interdit dans un nom Windows, et refusé ici).
#[cfg(windows)]
fn reveal_in_explorer(p: &Path) -> Result<(), CoreError> {
    use std::os::windows::process::CommandExt;
    let s = p.to_string_lossy();
    if s.contains('"') {
        return Err(CoreError::InvalidArgument("guillemet dans le chemin".into()));
    }
    let windir = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    std::process::Command::new(windir.join("explorer.exe"))
        .raw_arg(format!("/select,\"{s}\""))
        .spawn()
        .map(|_| ())
        .map_err(|e| CoreError::Io(format!("Explorateur : {e}")))
}

#[cfg(not(windows))]
fn shell_open_file(_p: &Path) -> Result<(), CoreError> {
    Err(CoreError::Unsupported("open_path hors Windows".into()))
}

#[cfg(not(windows))]
fn reveal_in_explorer(_p: &Path) -> Result<(), CoreError> {
    Err(CoreError::Unsupported("open_path hors Windows".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_refuses_relative_network_and_parent() {
        for bad in [
            "",
            "src\\a.ts",
            "/c/a.ts",
            "\\\\serveur\\partage\\a.ts",
            "//serveur/partage/a.ts",
            "\\\\?\\C:\\a.ts",
            "C:a.ts",
            "C:\\a\\..\\b.ts",
            "c:/a/../b.ts",
            "C:\\a\nb.ts",
        ] {
            assert!(check_path_shape(bad).is_err(), "{bad:?}");
        }
        let long = format!("C:\\{}", "a".repeat(OPEN_PATH_MAX));
        assert!(check_path_shape(&long).is_err());
        assert_eq!(check_path_shape("c:/work/demo/src/a.ts").unwrap(), PathBuf::from("c:\\work\\demo\\src\\a.ts"));
    }

    #[test]
    fn extensions_never_executable() {
        for ok in ["a.ts", "b.MD", "c.rs", "Dockerfile", "x.svelte", "y.json"] {
            assert!(is_editor_extension(Path::new(ok)), "{ok}");
        }
        for bad in [
            "a.js", "a.jse", "a.vbs", "a.wsf", "a.py", "a.pyw", "a.ps1", "a.bat", "a.cmd", "a.exe", "a.lnk",
            "a.html", "a.hta", "a.url", "a.msi", "a.scr", "a.rb", "a.pl", "a.sh", "noext",
        ] {
            assert!(!is_editor_extension(Path::new(bad)), "{bad}");
        }
    }

    #[test]
    fn mode_parse() {
        assert_eq!(OpenMode::parse("open").unwrap(), OpenMode::Open);
        assert_eq!(OpenMode::parse("reveal").unwrap(), OpenMode::Reveal);
        assert!(OpenMode::parse("exec").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn validate_checks_existence_kind_and_extension() {
        let dir = std::env::temp_dir().join(format!("orch-open-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let txt = dir.join("note.md");
        let exe = dir.join("outil.bat");
        std::fs::write(&txt, "x").unwrap();
        std::fs::write(&exe, "x").unwrap();
        let s = |p: &Path| p.to_string_lossy().into_owned();
        assert!(validate_open_path(&s(&txt), OpenMode::Open).is_ok());
        assert!(validate_open_path(&s(&txt), OpenMode::Reveal).is_ok());
        // Extension exécutable : jamais ouverte, seulement montrée.
        assert!(validate_open_path(&s(&exe), OpenMode::Open).is_err());
        assert!(validate_open_path(&s(&exe), OpenMode::Reveal).is_ok());
        // Dossier, fichier absent.
        assert!(validate_open_path(&s(&dir), OpenMode::Reveal).is_err());
        assert!(validate_open_path(&s(&dir.join("absent.md")), OpenMode::Open).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
