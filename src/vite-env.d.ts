// Constantes injectées par Vite au build (`define` de `vite.config.ts`, J14).

/** Hash de cette interface : `ORCH_UI_HASH`, sinon commit courant du dépôt, sinon `dev`. */
declare const __UI_HASH__: string;

/** Empreinte du contrat interface <-> cœur (`tools/contract-fingerprint.mjs`), calculée au build. */
declare const __CONTRACT__: string;

/** Import du texte d'un fichier (`?raw` de Vite) : coquille des visuels de formulaire (J19). */
declare module "*.html?raw" {
  const text: string;
  export default text;
}
