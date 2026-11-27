// Kit visuel des formulaires (J19) : classes et jetons `--v-*` du skill
// `formulaire-dynamique` (`references/kit-visuels.md`), injectés dans
// l'iframe de chaque visuel avec le HTML de l'agent. Le document de
// l'iframe est le visuel : la portée `.visuel` du skill devient `#root`.

/** Jetons clair / sombre (mêmes valeurs que le moteur du skill). */
const TOKENS = `
:root, :root[data-theme="light"] {
  --v-bg:#ffffff; --v-surface:#f1f2f6; --v-ink:#1b1b1f; --v-mute:#6b6b75; --v-line:#cfd0d8;
  --v-accent:#4f6bd8; --v-accent-2:#c8641e; --v-ok:#1f8a4c; --v-warn:#a86a00; --v-err:#c43d3d;
  /* Même schéma que l'app (app.css) : sinon le fond de l'iframe devient opaque. */
  color-scheme: light;
}
:root[data-theme="dark"] {
  --v-bg:#18181c; --v-surface:#26262c; --v-ink:#ececf0; --v-mute:#9a9aa5; --v-line:#3a3a43;
  --v-accent:#8fa6ff; --v-accent-2:#f0a060; --v-ok:#5fd18f; --v-warn:#e8b040; --v-err:#ff7b7b;
  color-scheme: dark;
}`;

const KIT = `
body { color: var(--v-ink); font: 13px/1.45 system-ui, "Segoe UI", sans-serif; }
#root { padding: 12px; }
#root svg { max-width: 100%; height: auto; }
#root img { max-width: 100%; }
#root .maquette { background: var(--v-bg); border: 1px solid var(--v-line); border-radius: 10px; overflow: hidden; box-shadow: 0 2px 10px rgb(0 0 0 / .08); font: 13px/1.4 system-ui, sans-serif; color: var(--v-ink); }
#root .barre-titre { display:flex; align-items:center; gap: 8px; padding: 6px 10px; background: var(--v-surface); border-bottom: 1px solid var(--v-line); font-size: 12px; color: var(--v-mute); }
#root .barre-titre::before { content:""; flex: none; width: 34px; height: 8px; background: radial-gradient(circle at 4px 4px, #ff5f57 3.5px, transparent 4px), radial-gradient(circle at 17px 4px, #febc2e 3.5px, transparent 4px), radial-gradient(circle at 30px 4px, #28c840 3.5px, transparent 4px); }
#root .corps { padding: 10px; }
#root .rangee { display:flex; gap: 8px; align-items:center; flex-wrap: wrap; }
#root .colonne { display:flex; flex-direction:column; gap: 8px; }
#root .grille { display:grid; gap: 8px; grid-template-columns: repeat(auto-fit, minmax(90px, 1fr)); }
#root .boite { background: var(--v-surface); border: 1px solid var(--v-line); border-radius: 8px; padding: 8px 10px; }
#root .accent { border-color: var(--v-accent); background: color-mix(in srgb, var(--v-accent) 14%, var(--v-surface)); }
#root .accent-2 { border-color: var(--v-accent-2); background: color-mix(in srgb, var(--v-accent-2) 14%, var(--v-surface)); }
#root .bouton { display:inline-block; padding: 4px 10px; border-radius: 6px; border: 1px solid var(--v-line); background: var(--v-bg); color: var(--v-ink); font-size: 12px; }
#root .bouton.principal { background: var(--v-accent); border-color: var(--v-accent); color: #fff; }
#root .champ { display:block; padding: 5px 8px; border: 1px solid var(--v-line); border-radius: 6px; background: var(--v-bg); color: var(--v-mute); font-size: 12px; }
#root .badge { display:inline-block; padding: 1px 7px; border-radius: 999px; font-size: 11px; font-weight: 600; background: var(--v-surface); border: 1px solid var(--v-line); color: var(--v-ink); }
#root .badge.ok { color: var(--v-ok); border-color: currentColor; }
#root .badge.alerte { color: var(--v-warn); border-color: currentColor; }
#root .badge.erreur { color: var(--v-err); border-color: currentColor; }
#root .ligne { height: 8px; border-radius: 4px; background: var(--v-line); width: var(--l, 100%); }
#root .discret { color: var(--v-mute); }
#root .note { display:block; margin-top: 8px; font-size: 12px; color: var(--v-mute); font-style: italic; }
#root .note::before { content: "↳ "; font-style: normal; }
#root pre, #root .code { margin: 0; padding: 10px 12px; border-radius: 8px; background: var(--v-surface); border: 1px solid var(--v-line); font: 12px/1.5 ui-monospace, Consolas, monospace; overflow: auto; white-space: pre; color: var(--v-ink); }
#root .mot { color: var(--v-accent); font-weight: 600; }
#root .chaine { color: var(--v-ok); }
#root .com { color: var(--v-mute); font-style: italic; }
#root .ajout { display:inline-block; width:100%; background: color-mix(in srgb, var(--v-ok) 18%, transparent); }
#root .retrait { display:inline-block; width:100%; background: color-mix(in srgb, var(--v-err) 18%, transparent); text-decoration: line-through; }
#root .barres { display:flex; flex-direction:column; gap: 6px; }
#root .barre { position: relative; height: 26px; border-radius: 6px; background: var(--v-surface); overflow: hidden; font-size: 12px; color: var(--v-ink); }
#root .barre::before { content:""; position:absolute; inset: 0 auto 0 0; width: var(--val, 50%); background: color-mix(in srgb, var(--c, var(--v-accent)) 55%, transparent); }
#root .barre > span { position: relative; padding: 0 8px; line-height: 26px; }
#root table.tableau { border-collapse: collapse; width: 100%; font-size: 13px; color: var(--v-ink); }
#root table.tableau th, #root table.tableau td { border-bottom: 1px solid var(--v-line); padding: 5px 8px; text-align: left; }
#root table.tableau th { color: var(--v-mute); font-weight: 600; }
#root .s-boite { fill: var(--v-surface); stroke: var(--v-line); stroke-width: 1.5; }
#root .s-accent { fill: color-mix(in srgb, var(--v-accent) 18%, var(--v-surface)); stroke: var(--v-accent); stroke-width: 1.5; }
#root .s-accent-2 { fill: color-mix(in srgb, var(--v-accent-2) 18%, var(--v-surface)); stroke: var(--v-accent-2); stroke-width: 1.5; }
#root .s-texte { fill: var(--v-ink); font: 12px system-ui, sans-serif; }
#root .s-discret { fill: var(--v-mute); font: 11px system-ui, sans-serif; }
#root .s-fleche { fill: none; stroke: var(--v-accent); stroke-width: 2; marker-end: url(#fd-fleche); }
#root .s-trait { fill: none; stroke: var(--v-mute); stroke-width: 1.5; stroke-dasharray: 4 3; }
#fd-fleche path { fill: var(--v-accent); }
`;

/** CSS injectée dans chaque visuel. */
export const KIT_CSS = TOKENS + KIT;
