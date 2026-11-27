// Adresse de l'iframe des visuels de formulaire (J19, décision 27 choix 5).
//
// - Dans l'app (Tauri) : le schéma dédié servi par le cœur
//   (`src-tauri/src/ui/visual.rs`) ; sous WebView2, `http://orchvis.localhost/`.
// - En mode simulé (navigateur, e2e) : la même coquille, en URL `blob:`.
// Dans les deux cas l'iframe est `sandbox="allow-scripts"` sans
// `allow-same-origin` (origine opaque, `"null"`) et la CSP de la coquille
// (balise `<meta>`) interdit tout réseau.

import FRAME_HTML from "./visual-frame.html?raw";

export { FRAME_HTML };

/** Schéma du cœur (`ui::visual::SCHEME`). */
export const VISUAL_SCHEME = "orchvis";

/** Sandbox de l'iframe : scripts du moteur seulement, origine opaque. */
export const FRAME_SANDBOX = "allow-scripts";

let blobUrl: string | null = null;

function inTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** Adresse de la coquille pour cette page. */
export function frameUrl(): string {
  if (inTauri()) {
    const windows = typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);
    return windows ? `http://${VISUAL_SCHEME}.localhost/frame.html` : `${VISUAL_SCHEME}://localhost/frame.html`;
  }
  if (!blobUrl) blobUrl = URL.createObjectURL(new Blob([FRAME_HTML], { type: "text/html" }));
  return blobUrl;
}
