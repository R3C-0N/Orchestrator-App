// Export autonome de la démo de l'orbe (`npm run export:orb`).
//
// Construit `src/graph-demo.svelte.ts` (moteur `src/lib/graph3d/`, faux flux,
// three.js, Svelte) en un seul script classique IIFE avec Vite, puis l'insère
// avec le CSS dans une copie de `graph-demo.html`. Le résultat,
// `dist-export/orbe-autonome.html`, s'ouvre par double-clic (`file://`) :
// pas de module, pas d'import, aucune ressource externe.
//
// Configuration Vite en ligne (`configFile: false`) : `vite.config.ts` n'est
// ni lu ni modifié (pas de constantes de contrat, pas de `contract.json`).

import { mkdtemp, readdir, readFile, rm, writeFile, mkdir } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

const ROOT = fileURLToPath(new URL("../../", import.meta.url));
const OUT_DIR = join(ROOT, "dist-export");
const OUT_FILE = join(OUT_DIR, "orbe-autonome.html");
const TITLE = "Orbe des fichiers — démo autonome";

const tmp = await mkdtemp(join(tmpdir(), "orb-export-"));
try {
  await build({
    configFile: false,
    root: ROOT,
    logLevel: "warn",
    plugins: [svelte()],
    define: { "process.env.NODE_ENV": JSON.stringify("production") },
    build: {
      outDir: tmp,
      emptyOutDir: true,
      target: "es2022",
      minify: true,
      copyPublicDir: false,
      assetsInlineLimit: Number.MAX_SAFE_INTEGER,
      lib: {
        entry: join(ROOT, "src/graph-demo.svelte.ts"),
        formats: ["iife"],
        name: "OrbeDemo",
        fileName: () => "orbe.js",
        cssFileName: "orbe",
      },
    },
  });

  const files = await readdir(tmp);
  const js = await readFile(join(tmp, "orbe.js"), "utf8");
  let css = "";
  for (const f of files.filter((f) => f.endsWith(".css")).sort()) css += await readFile(join(tmp, f), "utf8");
  const other = files.filter((f) => f !== "orbe.js" && !f.endsWith(".css"));
  if (other.length) throw new Error(`Fichiers de build inattendus (non intégrés) : ${other.join(", ")}`);

  // `</script` ou `</style` dans le contenu fermeraient la balise trop tôt.
  const safeJs = js.replace(/<\/(script)/gi, "<\/$1");
  const safeCss = css.replace(/<\/(style)/gi, "<\/$1");

  let html = await readFile(join(ROOT, "graph-demo.html"), "utf8");
  const scriptTag = /<script type="module" src="\/src\/graph-demo\.svelte\.ts"><\/script>/;
  if (!scriptTag.test(html)) throw new Error("Balise <script> de graph-demo.html introuvable");
  html = html
    .replace(/<title>[^<]*<\/title>/, () => `<title>${TITLE}</title>`)
    // Script classique en fin de <body> : le DOM est déjà là quand il s'exécute.
    .replace(scriptTag, () => `<script>\n${safeJs}\n</script>`);
  if (safeCss.trim()) html = html.replace("</head>", () => `<style>\n${safeCss}\n</style>\n</head>`);

  // Garde-fous : rien ne doit être chargé depuis l'extérieur.
  if (/<script[^>]+src=|<link[^>]+href=|type="module"/i.test(html)) {
    throw new Error("Ressource externe ou module restant dans le HTML exporté");
  }

  await mkdir(OUT_DIR, { recursive: true });
  await writeFile(OUT_FILE, html, "utf8");
  const kb = (Buffer.byteLength(html) / 1024).toFixed(0);
  console.log(`Exporté : ${OUT_FILE} (${kb} Ko)`);
} finally {
  await rm(tmp, { recursive: true, force: true });
}
