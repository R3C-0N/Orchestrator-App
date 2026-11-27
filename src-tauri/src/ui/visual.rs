//! Schéma dédié des visuels de formulaire (J19, spec décision 27 choix 5).
//!
//! Les visuels des formulaires sont du HTML écrit par un agent : non fiable.
//! L'encart les rend dans une iframe `sandbox="allow-scripts"` (sans
//! `allow-same-origin`, donc d'origine opaque) chargée depuis ce schéma,
//! servi ici, hors de `tauri://` et de tout `http` réseau. Sous WebView2,
//! l'adresse est `http://orchvis.localhost/` (`orchvis://localhost/`
//! ailleurs). Aucune capability ne couvre ce schéma : pas d'IPC Tauri.
//!
//! Le document servi est une coquille fixe
//! (`src/lib/forms/visual-frame.html`, partagée avec le mode simulé) : le
//! HTML de l'agent lui arrive par `postMessage` et seul son script
//! (rendu, rejouer, ralenti, hauteur) s'exécute. Sa CSP est celle de sa
//! balise `<meta>`, reprise en en-tête : aucun réseau (`default-src
//! 'none'`, pas de `connect-src`), images et polices en `data:` seulement.
//!
//! Défense en profondeur : Tauri classe `http://orchvis.localhost` comme
//! origine locale (`Webview::is_local_url`, schéma enregistré par l'app).
//! L'en-tête ajoute donc `sandbox allow-scripts` (directive valable en
//! en-tête seulement, ignorée dans une `<meta>`) : même chargée sans
//! l'attribut `sandbox` de l'iframe, ou ouverte à part, la coquille a une
//! origine opaque (`Origin: null`, refusée par l'IPC de Tauri).

use std::borrow::Cow;

use tauri::http::{header, Response, StatusCode};

/// Nom du schéma (`register_uri_scheme_protocol`).
pub const SCHEME: &str = "orchvis";

/// Coquille des visuels (même fichier que le mode simulé).
pub const FRAME_HTML: &str = include_str!("../../../src/lib/forms/visual-frame.html");

/// CSP de la coquille : le `content` de sa balise
/// `<meta http-equiv="Content-Security-Policy">`.
pub fn frame_csp() -> &'static str {
    let marker = "http-equiv=\"Content-Security-Policy\" content=\"";
    let start = FRAME_HTML
        .find(marker)
        .map(|i| i + marker.len())
        .expect("CSP de la coquille des visuels");
    let len = FRAME_HTML[start..]
        .find('"')
        .expect("CSP de la coquille des visuels");
    &FRAME_HTML[start..start + len]
}

/// Directive ajoutée à l'en-tête (pas à la `<meta>`, où elle est ignorée).
pub const SANDBOX_DIRECTIVE: &str = "sandbox allow-scripts";

/// CSP servie en en-tête : celle de la coquille plus `sandbox allow-scripts`.
pub fn header_csp() -> String {
    format!("{}; {SANDBOX_DIRECTIVE}", frame_csp())
}

/// Réponse pour le chemin demandé : la coquille sur `/` et `/frame.html`,
/// 404 ailleurs. Jamais de fichier du disque.
pub fn respond(path: &str) -> Response<Cow<'static, [u8]>> {
    let ok = path == "/" || path == "/frame.html";
    let builder = Response::builder()
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::CONTENT_SECURITY_POLICY, header_csp());
    let res = if ok {
        builder
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Cow::Borrowed(FRAME_HTML.as_bytes()))
    } else {
        builder
            .status(StatusCode::NOT_FOUND)
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .body(Cow::Borrowed(&b"introuvable"[..]))
    };
    res.expect("réponse du schéma des visuels")
}

/// Branchement : `builder.register_uri_scheme_protocol(SCHEME, handler)`.
pub fn handler<R: tauri::Runtime>(
    _ctx: tauri::UriSchemeContext<'_, R>,
    req: tauri::http::Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    respond(req.uri().path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csp_blocks_network_and_allows_only_the_shell_script() {
        let csp = frame_csp();
        assert!(csp.starts_with("default-src 'none';"), "{csp}");
        assert!(!csp.contains("connect-src"), "{csp}");
        assert!(!csp.contains("unsafe-eval"), "{csp}");
        assert!(csp.contains("img-src data:;"), "{csp}");
        let script = csp
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("script-src"))
            .expect("script-src");
        assert!(script.starts_with("script-src 'sha256-"), "{script}");
        assert!(!script.contains("unsafe-inline"), "{script}");
    }

    #[test]
    fn serves_the_shell_only() {
        let r = respond("/");
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.body().as_ref(), FRAME_HTML.as_bytes());
        assert_eq!(
            r.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap(),
            header_csp()
        );
        // Origine opaque imposée par l'en-tête, sans `allow-same-origin`.
        let csp = header_csp();
        assert!(csp.starts_with(frame_csp()), "{csp}");
        assert!(csp.ends_with("; sandbox allow-scripts"), "{csp}");
        assert!(!csp.contains("allow-same-origin"), "{csp}");
        assert!(!frame_csp().contains("sandbox"), "meta : directive ignorée");
        assert_eq!(respond("/frame.html").status(), StatusCode::OK);
        for p in ["/../Cargo.toml", "/index.html", "/x", "//etc/passwd"] {
            let r = respond(p);
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{p}");
            assert!(r.headers().contains_key(header::CONTENT_SECURITY_POLICY));
        }
    }
}
