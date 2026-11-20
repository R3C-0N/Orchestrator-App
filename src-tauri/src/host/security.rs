//! Hôte de sessions (J17, agent A) : descripteur de sécurité du pipe,
//! vérification du client (SID, session Windows, image).
//!
//! - DACL protégée au seul SID de l'utilisateur ([`pipe_sddl`]) : les autres
//!   comptes n'ont aucune ACE. Un processus du même compte à intégrité
//!   basse (hors AppContainer) a pourtant le **même SID** : ce n'est pas la
//!   DACL qui l'arrête, mais le label d'intégrité de l'objet (règle
//!   « no-write-up »). Le descripteur pose ce label explicitement
//!   (`S:(ML;;NW;;;ME)` : intégrité moyenne, écriture refusée aux niveaux
//!   inférieurs) au lieu de compter sur le label implicite. DACL et label
//!   relus par [`handle_dacl_sddl`] et [`handle_label_sddl`] (tests).
//! - Client : pid donné par le noyau (`GetNamedPipeClientProcessId`), puis
//!   jeton du processus (même SID, même session Windows) et image
//!   (`QueryFullProcessImageNameW`) acceptée par [`ImagePolicy`].
//!
//! Limite assumée (plan J17, sécurité) : un processus du même compte peut
//! déjà lancer `claude.exe` ; la vérification de l'image est une barrière,
//! pas une garantie.
#![cfg(windows)]

use std::ffi::c_void;
use std::io;
use std::os::windows::io::RawHandle;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenSessionId, TokenUser, DACL_SECURITY_INFORMATION,
    LABEL_SECURITY_INFORMATION, OBJECT_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

/// SDDL du pipe : DACL protégée (`P` : pas d'héritage), accès complet au
/// seul `sid` (relue, `GA` devient `FA`, droits de fichier) ; label
/// d'intégrité moyenne « no-write-up » (`S:(ML;;NW;;;ME)`).
pub fn pipe_sddl(sid: &str) -> String {
    format!("D:P(A;;GA;;;{sid})S:(ML;;NW;;;ME)")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Chaîne large terminée par 0 allouée par Windows (`LocalFree`).
unsafe fn take_local_wide(p: *mut u16) -> String {
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
    LocalFree(p as _);
    s
}

/// Handle fermé à la destruction.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// Descripteur de sécurité du pipe, à passer à
/// `ServerOptions::create_with_security_attributes_raw`.
pub struct PipeSecurity {
    sd: PSECURITY_DESCRIPTOR,
    attrs: SECURITY_ATTRIBUTES,
}

// Le descripteur est en lecture seule après sa création.
unsafe impl Send for PipeSecurity {}
unsafe impl Sync for PipeSecurity {}

impl PipeSecurity {
    /// Descripteur de [`pipe_sddl`]`(sid)`.
    pub fn for_sid(sid: &str) -> io::Result<Self> {
        let sddl = wide(&pipe_sddl(sid));
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(PipeSecurity {
            sd,
            attrs: SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            },
        })
    }

    /// Pointeur `SECURITY_ATTRIBUTES*` (valide tant que `self` vit).
    pub fn as_raw(&self) -> *mut c_void {
        &self.attrs as *const SECURITY_ATTRIBUTES as *mut c_void
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        unsafe { LocalFree(self.sd as _) };
    }
}

/// DACL d'un objet noyau (pipe), en SDDL (`D:P(A;;FA;;;S-1-5-…)`).
pub fn handle_dacl_sddl(handle: RawHandle) -> io::Result<String> {
    handle_sddl(handle, DACL_SECURITY_INFORMATION)
}

/// Label d'intégrité d'un objet noyau, en SDDL (`S:(ML;;NW;;;ME)`).
pub fn handle_label_sddl(handle: RawHandle) -> io::Result<String> {
    handle_sddl(handle, LABEL_SECURITY_INFORMATION)
}

fn handle_sddl(handle: RawHandle, what: OBJECT_SECURITY_INFORMATION) -> io::Result<String> {
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let err = unsafe {
        GetSecurityInfo(
            handle as HANDLE,
            SE_KERNEL_OBJECT,
            what,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if err != 0 {
        return Err(io::Error::from_raw_os_error(err as i32));
    }
    let mut s: *mut u16 = std::ptr::null_mut();
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            what,
            &mut s,
            std::ptr::null_mut(),
        )
    };
    let res = if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { take_local_wide(s) })
    };
    unsafe { LocalFree(sd as _) };
    res
}

/// Pid du client d'un pipe (côté serveur).
pub fn pipe_client_pid(handle: RawHandle) -> io::Result<u32> {
    let mut pid = 0u32;
    if unsafe { GetNamedPipeClientProcessId(handle as HANDLE, &mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

/// Pid du serveur d'un pipe (côté client).
pub fn pipe_server_pid(handle: RawHandle) -> io::Result<u32> {
    let mut pid = 0u32;
    if unsafe { GetNamedPipeServerProcessId(handle as HANDLE, &mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

fn open_query(pid: u32) -> io::Result<Owned> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(Owned(h))
}

/// Chemin complet de l'image du processus `pid`.
pub fn process_image(pid: u32) -> io::Result<PathBuf> {
    let p = open_query(pid)?;
    let mut buf = vec![0u16; 32768];
    let mut n = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(p.0, 0, buf.as_mut_ptr(), &mut n) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
}

/// Identité d'un processus : SID de son jeton et session Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub sid: String,
    pub session: u32,
}

/// [`ProcessIdentity`] du processus `pid`.
pub fn process_identity(pid: u32) -> io::Result<ProcessIdentity> {
    let p = open_query(pid)?;
    let mut tok: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(p.0, TOKEN_QUERY, &mut tok) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let tok = Owned(tok);
    // SID de l'utilisateur.
    let mut len = 0u32;
    unsafe { GetTokenInformation(tok.0, TokenUser, std::ptr::null_mut(), 0, &mut len) };
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    // Tampon aligné pour `TOKEN_USER`.
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    if unsafe {
        GetTokenInformation(
            tok.0,
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            len,
            &mut len,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let mut s: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut s) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = unsafe { take_local_wide(s) };
    // Session Windows.
    let mut session = 0u32;
    let mut n = 0u32;
    if unsafe {
        GetTokenInformation(
            tok.0,
            TokenSessionId,
            &mut session as *mut u32 as *mut c_void,
            4,
            &mut n,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(ProcessIdentity { sid, session })
}

/// Identité de ce processus.
pub fn current_identity() -> io::Result<ProcessIdentity> {
    process_identity(unsafe { GetCurrentProcessId() })
}

/// SID de l'utilisateur courant (nom du pipe, DACL).
pub fn current_user_sid() -> io::Result<String> {
    Ok(current_identity()?.sid)
}

/// Comparaison de chemins Windows : sans casse, sans préfixe `\\?\`,
/// séparateurs unifiés.
pub fn same_path(a: &Path, b: &Path) -> bool {
    norm(a) == norm(b)
}

fn norm(p: &Path) -> String {
    let s = p.display().to_string().replace('/', "\\");
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
    s.trim_end_matches('\\').to_lowercase()
}

/// Vrai si `p` est sous le dossier `dir` (chemins normalisés, sans `..`).
pub fn is_under(p: &Path, dir: &Path) -> bool {
    if p.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let (p, d) = (norm(p), norm(dir));
    p.len() > d.len() + 1 && p.starts_with(&d) && p.as_bytes()[d.len()] == b'\\'
}

/// Images acceptées pour un client « interface ».
#[derive(Debug, Clone)]
pub struct ImagePolicy {
    /// Exe installés acceptés (production : `%LOCALAPPDATA%\Orchestrator\orchestrator.exe`).
    pub exact: Vec<PathBuf>,
    /// Dossier des copies versionnées de l'hôte : `<dir>\<empreinte>\orchestrator.exe`
    /// (empreinte : 16 chiffres hexadécimaux).
    pub host_copies: Option<PathBuf>,
}

/// Nom de l'exe de l'app.
pub const EXE_NAME: &str = "orchestrator.exe";

/// Exe installé (installation par utilisateur, plan J17 décision 1).
pub fn installed_exe() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Orchestrator").join(EXE_NAME))
}

/// Dossier des copies versionnées de l'hôte.
pub fn host_copies_dir() -> Option<PathBuf> {
    crate::selfupdate::data_dir().map(|d| d.join("host"))
}

impl ImagePolicy {
    /// Politique de production : exe installé et copies de `host\`.
    pub fn for_user() -> Self {
        ImagePolicy {
            exact: installed_exe().into_iter().collect(),
            host_copies: host_copies_dir(),
        }
    }

    /// Vrai si `image` est acceptée.
    pub fn accepts(&self, image: &Path) -> bool {
        if self.exact.iter().any(|e| same_path(e, image)) {
            return true;
        }
        let Some(dir) = &self.host_copies else {
            return false;
        };
        if !is_under(image, dir) {
            return false;
        }
        let rest = &norm(image)[norm(dir).len() + 1..];
        let mut parts = rest.split('\\');
        let (Some(fp), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
            return false;
        };
        fp.len() == 16 && fp.chars().all(|c| c.is_ascii_hexdigit()) && name == EXE_NAME
    }
}

/// Client vérifié.
#[derive(Debug, Clone)]
pub struct VerifiedClient {
    pub pid: u32,
    pub image: PathBuf,
}

/// Vérifie le client d'un pipe connecté : pid annoncé = pid du noyau, même
/// SID et même session Windows que l'hôte (`me`), image acceptée.
pub fn verify_client(
    handle: RawHandle,
    announced_pid: u32,
    me: &ProcessIdentity,
    policy: &ImagePolicy,
) -> Result<VerifiedClient, String> {
    let pid = pipe_client_pid(handle).map_err(|e| format!("pid du client illisible : {e}"))?;
    if pid != announced_pid {
        return Err(format!(
            "pid annoncé {announced_pid} différent du pid réel {pid}"
        ));
    }
    let id = process_identity(pid).map_err(|e| format!("jeton du client illisible : {e}"))?;
    if id.sid != me.sid {
        return Err(format!("utilisateur différent : {}", id.sid));
    }
    if id.session != me.session {
        return Err(format!("session Windows différente : {}", id.session));
    }
    let image = process_image(pid).map_err(|e| format!("image du client illisible : {e}"))?;
    if !policy.accepts(&image) {
        return Err(format!("image non reconnue : {}", image.display()));
    }
    Ok(VerifiedClient { pid, image })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sddl_is_user_only() {
        assert_eq!(
            pipe_sddl("S-1-5-21-1-2-3-1001"),
            "D:P(A;;GA;;;S-1-5-21-1-2-3-1001)S:(ML;;NW;;;ME)"
        );
    }

    #[test]
    fn current_identity_is_readable() {
        let me = current_identity().unwrap();
        assert!(me.sid.starts_with("S-1-5-"), "{}", me.sid);
        let img = process_image(std::process::id()).unwrap();
        assert!(same_path(&img, &std::env::current_exe().unwrap()));
    }

    #[test]
    fn image_policy() {
        let p = ImagePolicy {
            exact: vec![PathBuf::from(
                r"C:\Users\u\AppData\Local\Orchestrator\orchestrator.exe",
            )],
            host_copies: Some(PathBuf::from(r"C:\Users\u\AppData\Local\orchestrator\host")),
        };
        assert!(p.accepts(Path::new(
            r"c:\users\U\appdata\local\orchestrator\ORCHESTRATOR.EXE"
        )));
        assert!(p.accepts(Path::new(
            r"C:\Users\u\AppData\Local\orchestrator\host\0123456789abcdef\orchestrator.exe"
        )));
        assert!(p.accepts(Path::new(
            r"\\?\C:\Users\u\AppData\Local\orchestrator\host\0123456789ABCDEF\orchestrator.exe"
        )));
        for bad in [
            r"C:\Users\u\AppData\Local\orchestrator\host\0123456789abcdef\other.exe",
            r"C:\Users\u\AppData\Local\orchestrator\host\xyz\orchestrator.exe",
            r"C:\Users\u\AppData\Local\orchestrator\host\0123456789abcdef\a\orchestrator.exe",
            r"C:\Users\u\AppData\Local\orchestrator\host\..\0123456789abcdef\orchestrator.exe",
            r"C:\Temp\orchestrator.exe",
        ] {
            assert!(!p.accepts(Path::new(bad)), "{bad}");
        }
    }

    #[test]
    fn under() {
        assert!(is_under(Path::new(r"C:\a\b\c.exe"), Path::new(r"c:\A")));
        assert!(!is_under(Path::new(r"C:\ab\c.exe"), Path::new(r"C:\a")));
        assert!(!is_under(Path::new(r"C:\a"), Path::new(r"C:\a")));
        assert!(!is_under(Path::new(r"C:\a\..\b\c.exe"), Path::new(r"C:\a")));
    }
}
