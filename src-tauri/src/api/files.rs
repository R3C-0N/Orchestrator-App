//! J20 (étape B, décision 29) : fiche d'un fichier de l'orbe des fichiers
//! vus. `open_path` ouvre un fichier vu par un agent avec l'application
//! associée (`mode = "open"`, extensions de texte et de code seulement) ou le
//! montre dans l'Explorateur (`mode = "reveal"`). Rien n'est jamais exécuté :
//! une extension hors de la liste est refusée en `open` (l'interface propose
//! alors l'Explorateur).
//!
//! Validation stricte du chemin ([`validate_open_path`]) : absolu, local
//! (lecteur `X:\`, ni UNC `\\serveur\…` ni préfixe `\\?\` / `\\.\`), sans
//! `..`, sans caractère de contrôle, sans `:` hors de `X:` (flux de données
//! alternatifs NTFS `a.exe:b.txt`), sans nom réservé (`CON`, `NUL`, `COM1`…,
//! avec ou sans extension), sans segment finissant par une espace ou un
//! point, au plus [`OPEN_PATH_MAX`] octets, fichier existant (pas un
//! dossier). Le chemin est ensuite résolu (`canonicalize` : liens
//! symboliques, noms courts 8.3) ; la cible doit être sur un lecteur local
//! (une cible `\\?\UNC\…`, lien vers un partage SMB, est refusée : fuite
//! NTLM) et repasser la même validation de forme. C'est ce chemin résolu,
//! sans préfixe `\\?\`, qui est ouvert ou montré ; en `open`, l'extension est
//! vérifiée sur le chemin donné et sur la cible.
//!
//! `ShellExecuteW` est appelé avec COM initialisé (STA) sur le thread
//! appelant et un répertoire de travail nul.
//!
//! Hors de l'hôte de sessions (`HOST_FILES`) : ne change pas `host_fp`.

#[cfg(windows)]
use std::path::Prefix;
use std::path::{Component, Path, PathBuf};

use super::types::CoreError;

/// Longueur maximale d'un chemin reçu.
pub const OPEN_PATH_MAX: usize = 4096;

/// Extensions ouvertes avec l'application associée. Même liste que
/// `EDITOR_EXTENSIONS` de `src/lib/state/orb.ts`. Aucune extension que
/// Windows ou un interpréteur courant exécute (`js`, `vbs`, `py`, `ps1`,
/// `bat`, `cmd`, `html`, `lnk`…), ni `csv`/`tsv` (Excel : formules, DDE),
/// ni `xml`/`xsd` (navigateur, feuilles de style). Un test de
/// `e2e/unit/orb.test.ts` lit cette liste et la compare à celle de
/// l'interface.
pub const EDITOR_EXTENSIONS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "rst",
    "adoc",
    "log",
    "json",
    "jsonc",
    "json5",
    "yaml",
    "yml",
    "toml",
    "ini",
    "cfg",
    "conf",
    "properties",
    "env",
    "lock",
    "ts",
    "tsx",
    "mts",
    "cts",
    "jsx",
    "svelte",
    "vue",
    "astro",
    "css",
    "scss",
    "sass",
    "less",
    "rs",
    "go",
    "java",
    "kt",
    "scala",
    "c",
    "h",
    "cc",
    "cpp",
    "cxx",
    "hpp",
    "hh",
    "cs",
    "fs",
    "swift",
    "m",
    "mm",
    "sql",
    "graphql",
    "gql",
    "proto",
    "gradle",
    "cmake",
    "mk",
    "dockerfile",
    "tf",
    "hcl",
    "diff",
    "patch",
    "gitignore",
    "gitattributes",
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

/// Noms de périphériques réservés par Windows, comparés sans casse au nom
/// d'un segment privé de son extension et de ses espaces finales.
const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4",
    "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3",
    "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];

fn is_reserved_name(segment: &str) -> bool {
    let base = segment
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ');
    RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(base))
}

/// Forme du chemin, sans toucher au disque : chemin `X:\…` absolu, local,
/// sans `..`, sans `:` après `X:` (flux alternatifs), sans nom réservé ni
/// segment finissant par une espace ou un point. Les `/` sont acceptés
/// (chemins normalisés de l'interface, `c:/a/b.ts`) et rendus en `\`.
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
    if s[2..].contains(':') {
        return refuse("« : » hors du lecteur (flux de données alternatif)");
    }
    for seg in s[3..].split('\\').filter(|seg| !seg.is_empty()) {
        if seg == ".." {
            return refuse("« .. » interdit");
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return refuse("nom finissant par une espace ou un point");
        }
        if is_reserved_name(seg) {
            return refuse("nom réservé par Windows");
        }
    }
    let p = PathBuf::from(&s);
    for c in p.components() {
        match c {
            Component::ParentDir => return refuse("« .. » interdit"),
            #[cfg(windows)]
            Component::Prefix(px) if !matches!(px.kind(), Prefix::Disk(_)) => {
                return refuse("préfixe non local")
            }
            _ => {}
        }
    }
    Ok(p)
}

/// Chemin rendu par `canonicalize` remis sous la forme `X:\…` : le préfixe
/// `\\?\` d'un lecteur est retiré, puis la forme revérifiée
/// ([`check_path_shape`]). Toute autre forme (`\\?\UNC\…` d'un lien vers un
/// partage réseau, `\\?\Volume{…}`) est refusée.
pub fn local_from_canonical(c: &Path) -> Result<PathBuf, CoreError> {
    let s = c.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let b = stripped.as_bytes();
    if !(b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\') {
        return Err(CoreError::InvalidArgument(NETWORK_REFUSED.into()));
    }
    check_path_shape(stripped)
}

/// Message d'un chemin sur un lecteur réseau (mappé, ou lien vers un partage).
pub const NETWORK_REFUSED: &str = "lecteur réseau : ouverture refusée, utilisez l'Explorateur";

/// Lecteur `X:` réseau (lettre mappée sur un partage) ? Demandé **avant**
/// toute lecture du chemin : `canonicalize` ou `metadata` contacteraient le
/// partage (authentification NTLM).
#[cfg(windows)]
fn is_network_drive(letter: u8) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    const DRIVE_REMOTE: u32 = 4;
    let root: Vec<u16> = [letter as u16, b':' as u16, b'\\' as u16, 0].to_vec();
    // SAFETY : chaîne UTF-16 terminée par 0, vivante pendant l'appel.
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}

#[cfg(not(windows))]
fn is_network_drive(_letter: u8) -> bool {
    false
}

/// Validation complète : forme, fichier existant (pas un dossier), cible
/// résolue locale et de bonne forme, et, en `open`, extension de texte/code
/// sur le chemin donné et sur la cible. Rend le chemin **résolu** (sans
/// préfixe `\\?\`) : c'est lui qu'on ouvre ou montre, pas le chemin donné.
pub fn validate_open_path(raw: &str, mode: OpenMode) -> Result<PathBuf, CoreError> {
    let p = check_path_shape(raw)?;
    if is_network_drive(p.as_os_str().as_encoded_bytes()[0]) {
        return Err(CoreError::InvalidArgument(NETWORK_REFUSED.into()));
    }
    let canonical = std::fs::canonicalize(&p)
        .map_err(|e| CoreError::InvalidArgument(format!("fichier introuvable : {e}")))?;
    let target = local_from_canonical(&canonical)?;
    let meta = std::fs::metadata(&target)
        .map_err(|e| CoreError::InvalidArgument(format!("fichier introuvable : {e}")))?;
    if !meta.is_file() {
        return Err(CoreError::InvalidArgument("pas un fichier".into()));
    }
    if mode == OpenMode::Open && (!is_editor_extension(&p) || !is_editor_extension(&target)) {
        return Err(CoreError::InvalidArgument(format!(
            "type de fichier non ouvert (.{}) : l'afficher dans l'Explorateur",
            extension_of(&p)
        )));
    }
    Ok(target)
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
/// verbe `open`, répertoire de travail nul : pas celui du fichier, pour ne
/// pas offrir ce dossier à la recherche de DLL de l'application lancée).
/// COM est initialisé en STA sur le thread appelant, comme le demande la
/// documentation de `ShellExecuteW` (extensions du shell), et libéré après.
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
    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *const c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }
    const SW_SHOWNORMAL: i32 = 1;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;

    /// `CoUninitialize` à la sortie, seulement si `CoInitializeEx` a réussi
    /// (`S_OK` ou `S_FALSE` ; pas `RPC_E_CHANGED_MODE`).
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY : appariée à un `CoInitializeEx` réussi sur ce thread.
                unsafe { CoUninitialize() };
            }
        }
    }
    // SAFETY : réservé nul, drapeaux documentés.
    let hr = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        )
    };
    let _com = ComGuard(hr >= 0);

    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let file = wide(&p.to_string_lossy());
    let verb = wide("open");
    // SAFETY : chaînes UTF-16 terminées par 0, vivantes pendant l'appel ;
    // pointeurs nuls permis pour la fenêtre, les paramètres et le répertoire.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Succès : valeur > 32 (documentation de ShellExecuteW) ; 31 : aucune association.
    match r as usize {
        n if n > 32 => Ok(()),
        31 => Err(CoreError::Unsupported(
            "aucune application associée à ce type de fichier".into(),
        )),
        n => Err(CoreError::Io(format!(
            "ouverture impossible (ShellExecuteW : {n})"
        ))),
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
        return Err(CoreError::InvalidArgument(
            "guillemet dans le chemin".into(),
        ));
    }
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Windows"));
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
            "C:\\x\\..\\y",
            "\\\\.\\C:\\a.ts",
            "\\\\.\\pipe\\x",
            // Flux de données alternatifs NTFS.
            "C:\\x\\evil.exe:x.txt",
            "C:\\x\\a.md:$DATA",
            "c:/x/evil.exe:x.txt",
            // Noms réservés, avec ou sans extension, toute casse, tout niveau.
            "C:\\x\\CON",
            "C:\\x\\con.txt",
            "C:\\x\\Nul.md",
            "C:\\x\\aux",
            "C:\\x\\PRN.json",
            "C:\\x\\COM1",
            "C:\\x\\com9.ts",
            "C:\\x\\LPT1.md",
            "C:\\x\\lpt9",
            "C:\\x\\CON .txt",
            "C:\\NUL\\a.md",
            "C:\\x\\CONIN$",
            // Segment finissant par une espace ou un point.
            "C:\\x\\a.md ",
            "C:\\x\\a.md.",
            "C:\\x \\a.md",
            "C:\\x.\\a.md",
            "C:\\x\\.\\a.md",
        ] {
            assert!(check_path_shape(bad).is_err(), "{bad:?}");
        }
        // Proches des noms réservés mais permis.
        for ok in [
            "C:\\x\\console.md",
            "C:\\x\\COM10.ts",
            "C:\\x\\nul_x.md",
            "C:\\x\\.gitignore",
            "C:\\x\\LPT.md",
        ] {
            assert!(check_path_shape(ok).is_ok(), "{ok:?}");
        }
        let long = format!("C:\\{}", "a".repeat(OPEN_PATH_MAX));
        assert!(check_path_shape(&long).is_err());
        assert_eq!(
            check_path_shape("c:/work/demo/src/a.ts").unwrap(),
            PathBuf::from("c:\\work\\demo\\src\\a.ts")
        );
    }

    #[test]
    fn extensions_never_executable() {
        for ok in ["a.ts", "b.MD", "c.rs", "Dockerfile", "x.svelte", "y.json"] {
            assert!(is_editor_extension(Path::new(ok)), "{ok}");
        }
        for bad in [
            "a.js", "a.jse", "a.vbs", "a.wsf", "a.py", "a.pyw", "a.ps1", "a.bat", "a.cmd", "a.exe",
            "a.lnk", "a.html", "a.hta", "a.url", "a.msi", "a.scr", "a.rb", "a.pl", "a.sh", "noext",
            "a.csv", "a.tsv", "a.xml", "a.xsd", "a.xsl", "a.svg",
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
        // Le chemin rendu est le chemin résolu, sans préfixe `\\?\`.
        let got = validate_open_path(&s(&txt), OpenMode::Open).unwrap();
        assert!(!got.to_string_lossy().starts_with("\\\\"), "{got:?}");
        assert!(got.to_string_lossy().ends_with("note.md"), "{got:?}");
        assert!(validate_open_path(&s(&txt), OpenMode::Reveal).is_ok());
        // Extension exécutable : jamais ouverte, seulement montrée.
        assert!(validate_open_path(&s(&exe), OpenMode::Open).is_err());
        assert!(validate_open_path(&s(&exe), OpenMode::Reveal).is_ok());
        // Dossier, fichier absent.
        assert!(validate_open_path(&s(&dir), OpenMode::Reveal).is_err());
        assert!(validate_open_path(&s(&dir.join("absent.md")), OpenMode::Open).is_err());
        // Flux alternatif d'un fichier existant : refusé avant le disque.
        assert!(validate_open_path(&format!("{}:x.md", s(&exe)), OpenMode::Open).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn network_drive_message() {
        // Le lecteur du dossier temporaire est local.
        let tmp = std::env::temp_dir();
        assert!(!is_network_drive(tmp.as_os_str().as_encoded_bytes()[0]));
        // Cible résolue sur un partage : message explicite.
        let e = local_from_canonical(Path::new(r"\\?\UNC\serveur\partage\b.md")).unwrap_err();
        assert!(
            format!("{e:?}").contains("lecteur réseau : ouverture refusée, utilisez l'Explorateur"),
            "{e:?}"
        );
    }

    #[test]
    fn canonical_must_be_a_local_drive() {
        assert_eq!(
            local_from_canonical(Path::new(r"\\?\C:\a\b.md")).unwrap(),
            PathBuf::from(r"C:\a\b.md")
        );
        assert_eq!(
            local_from_canonical(Path::new(r"D:\a\b.md")).unwrap(),
            PathBuf::from(r"D:\a\b.md")
        );
        for bad in [
            r"\\?\UNC\serveur\partage\b.md",
            r"\\serveur\partage\b.md",
            r"\\?\Volume{0000}\b.md",
            r"\\.\C:\b.md",
            r"\\?\C:\a\CON",
            r"\\?\C:\a\b.exe:x.md",
        ] {
            assert!(local_from_canonical(Path::new(bad)).is_err(), "{bad}");
        }
    }

    /// Dossier temporaire propre à un test (supprimé à la fin).
    #[cfg(windows)]
    struct TempDir(PathBuf);
    #[cfg(windows)]
    impl TempDir {
        fn new(tag: &str) -> Self {
            let d =
                std::env::temp_dir().join(format!("orch-open-path-{tag}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }
    #[cfg(windows)]
    impl Drop for TempDir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    /// Lien symbolique `lien.md` vers `cible.bat` : l'extension de la cible
    /// compte, et c'est la cible qui serait ouverte. Sauté sans le privilège
    /// de création de liens (ni mode développeur).
    #[cfg(windows)]
    #[test]
    fn symlink_to_forbidden_extension_is_refused() {
        let d = TempDir::new("lien");
        let target = d.0.join("cible.bat");
        std::fs::write(&target, "x").unwrap();
        let link = d.0.join("lien.md");
        if let Err(e) = std::os::windows::fs::symlink_file(&target, &link) {
            eprintln!("lien symbolique impossible ({e}) : test sauté");
            return;
        }
        let s = link.to_string_lossy().into_owned();
        assert!(validate_open_path(&s, OpenMode::Open).is_err());
        // Montrer dans l'Explorateur : permis, mais c'est la cible qui est montrée.
        let shown = validate_open_path(&s, OpenMode::Reveal).unwrap();
        assert!(shown.to_string_lossy().ends_with("cible.bat"), "{shown:?}");
        // Lien vers un fichier permis : ouvert par sa cible.
        let ok_target = d.0.join("vrai.md");
        std::fs::write(&ok_target, "x").unwrap();
        let ok_link = d.0.join("autre.md");
        std::os::windows::fs::symlink_file(&ok_target, &ok_link).unwrap();
        let got = validate_open_path(&ok_link.to_string_lossy(), OpenMode::Open).unwrap();
        assert!(got.to_string_lossy().ends_with("vrai.md"), "{got:?}");
    }

    /// Nom court 8.3 (`NOTE~1.TXT`) d'un fichier `note.txtx` : l'extension
    /// du nom court est permise, celle du vrai nom non. Sauté si le volume ne
    /// génère pas de noms courts.
    #[cfg(windows)]
    #[test]
    fn short_name_resolves_to_real_extension() {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

        let d = TempDir::new("court");
        let long = d.0.join("note.txtx");
        std::fs::write(&long, "x").unwrap();
        let wide: Vec<u16> = long.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut buf = vec![0u16; 1024];
        // SAFETY : chaîne terminée par 0, tampon de la taille annoncée.
        let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) }
            as usize;
        if n == 0 || n >= buf.len() {
            eprintln!("GetShortPathNameW indisponible : test sauté");
            return;
        }
        let short = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
        if extension_of(&short) != "txt" {
            eprintln!("pas de nom court 8.3 ({short:?}) : test sauté");
            return;
        }
        // Le nom court passe le premier contrôle, la cible résolue non.
        assert!(is_editor_extension(&short));
        assert!(validate_open_path(&short.to_string_lossy(), OpenMode::Open).is_err());
        let shown = validate_open_path(&short.to_string_lossy(), OpenMode::Reveal).unwrap();
        assert!(shown.to_string_lossy().ends_with("note.txtx"), "{shown:?}");
    }
}
