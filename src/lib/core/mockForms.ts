// Formulaires du mode simulé (J19, `?form=…`) : questions de démonstration
// (tous les types du moteur, visuels du kit, animation, condition `si`) et
// visuels hostiles pour les tests d'isolation de l'iframe.

import type { FormQuestion } from "./bindings/FormQuestion";

/** Scénarios de `?form=` (voir `MockCore.formScenario`). */
// `restored` : formulaire interrompu relu à la reprise (`form_restored`) ;
// `away` : sous-agent prévenu que l'utilisateur n'est pas devant l'app.
export type MockFormScenario = "main" | "agent" | "live" | "cancel" | "evil" | "both" | "restored" | "away";
export const MOCK_FORM_SCENARIOS: readonly MockFormScenario[] = ["main", "agent", "live", "cancel", "evil", "both", "restored", "away"];

const maquette = (corps: string, titre = "Conversation") =>
  `<div class="maquette"><div class="barre-titre">${titre}</div><div class="corps">${corps}</div></div>`;

const lignes = `<div class="colonne"><div class="ligne" style="--l:70%"></div><div class="ligne" style="--l:45%"></div><div class="ligne" style="--l:60%"></div></div>`;

/** Questions de démonstration : unique (visuels, animation), multiple, classement, échelle, conditionnelle. */
export function demoQuestions(): FormQuestion[] {
  return [
    {
      id: "disposition",
      titre: "Où afficher le formulaire ?",
      contexte: "Le formulaire vit dans la conversation ; reste à choisir sa forme.",
      type: "unique",
      version: 1,
      options: [
        {
          cle: "A",
          titre: "Encart dans le fil (recommandé)",
          points: ["À la place de l'appel d'outil", "Défile avec la conversation"],
          visuel: maquette(`${lignes}<div class="boite accent" style="margin-top:8px">Formulaire · question 1/5</div>${lignes}`),
        },
        {
          cle: "B",
          titre: "Panneau qui glisse",
          points: ["Ne bouge pas avec le fil", "Animation d'ouverture"],
          visuel:
            `<style>@keyframes glisse{from{transform:translateX(100%)}to{transform:translateX(0)}}.p{animation:glisse 1.2s ease-out infinite alternate}</style>` +
            maquette(`<div class="rangee" style="align-items:stretch"><div style="flex:1">${lignes}</div><div class="boite accent-2 p" style="width:40%">Panneau</div></div>`),
        },
        {
          cle: "C",
          titre: "Fenêtre séparée",
          points: ["Grande surface", "Hors de la conversation"],
          visuel: `<svg viewBox="0 0 320 140"><rect class="s-boite" x="10" y="20" width="140" height="100" rx="6"/><rect class="s-accent" x="180" y="10" width="130" height="120" rx="6"/><path class="s-fleche" d="M150 70 H178"/><text class="s-texte" x="80" y="74" text-anchor="middle">App</text><text class="s-texte" x="245" y="74" text-anchor="middle">Formulaire</text></svg>`,
        },
      ],
    },
    {
      id: "fonctions",
      titre: "Quelles fonctions garder dès le départ ?",
      contexte: "Deux ou trois au plus.",
      type: "multiple",
      version: 1,
      min: 2,
      max: 3,
      options: [
        { cle: "A", titre: "Superposition", points: ["Compare deux options pixel contre pixel"] },
        { cle: "B", titre: "Export Markdown", points: ["Synthèse copiée ou téléchargée"] },
        { cle: "C", titre: "Ralenti ×4", points: ["Animations lisibles"] },
        { cle: "D", titre: "Notes de l'agent", points: ["Bandeau et fil par question"] },
      ],
    },
    {
      id: "priorites",
      titre: "Dans quel ordre livrer ?",
      type: "classement",
      version: 1,
      options: [
        { cle: "A", titre: "Isolation des visuels", points: ["Sécurité d'abord"], visuel: `<div class="badge ok">sandbox</div>` },
        { cle: "B", titre: "Moteur complet", points: ["Tous les types de question"] },
        { cle: "C", titre: "Persistance", points: ["Reprise après redémarrage"] },
      ],
    },
    {
      id: "taille",
      titre: "Taille du texte des options",
      type: "echelle",
      version: 1,
      options: [],
      echelle: { min: 12, max: 24, pas: 2, defaut: 14, unite: "px", libelles: { min: "compact", max: "large" } },
      visuel: `<div class="boite" style="font-size:{{v}}px">Texte à {{v}} px</div>`,
    },
    {
      id: "vitesse",
      titre: "Vitesse du panneau",
      contexte: "Seulement si le panneau qui glisse est retenu.",
      type: "unique",
      version: 1,
      si: { q: "disposition", cle: ["B"] },
      options: [
        { cle: "A", titre: "Rapide", points: ["200 ms"] },
        { cle: "B", titre: "Lente", points: ["600 ms"] },
      ],
    },
  ];
}

/** Version 2 de `disposition` (mise à jour en direct) : une option D ajoutée. */
export function demoUpdate(q: FormQuestion): FormQuestion {
  return {
    ...q,
    version: (q.version ?? 1) + 1,
    options: [
      ...q.options.filter((o) => o.cle !== "D"),
      { cle: "D", titre: "Encart replié", points: ["Une ligne qui s'ouvre au clic"], visuel: `<div class="boite">▸ Formulaire (5 questions)</div>` },
    ],
  };
}

/** Question ajoutée par la mise à jour en direct. */
export const DEMO_ADDED: FormQuestion = {
  id: "theme",
  titre: "Thème des visuels",
  type: "unique",
  version: 1,
  options: [
    { cle: "A", titre: "Suivre l'app", points: ["Clair ou sombre"] },
    { cle: "B", titre: "Toujours clair", points: ["Comme l'artefact"] },
  ],
};

/**
 * Visuels hostiles (e2e d'isolation) : script, gestionnaire en ligne,
 * images et feuille réseau, `meta refresh`, lien vers le parent. Rien ne
 * doit s'exécuter ni sortir de l'iframe.
 */
export function evilQuestions(origin: string): FormQuestion[] {
  return [
    {
      id: "isolation",
      titre: "Visuels hostiles",
      type: "unique",
      version: 1,
      options: [
        {
          cle: "A",
          titre: "Script et gestionnaires",
          points: ["Ne doivent pas s'exécuter"],
          visuel:
            `<script>window.__evil = "script"; parent.postMessage({src:"orch-visual",v:1,type:"height",h:99999},"*")</script>` +
            `<img src="x" onerror="window.__evil='onerror';parent.postMessage({src:'orch-visual',v:1,type:'height',h:99999},'*')">` +
            `<svg onload="window.__evil='svg'"><rect width="10" height="10"/></svg>` +
            `<div class="boite" id="evil-a">option A</div>`,
        },
        {
          cle: "B",
          titre: "Réseau et navigation",
          points: ["Rien ne doit sortir"],
          visuel:
            `<img src="${origin}/evil-img.png"><link rel="stylesheet" href="${origin}/evil.css">` +
            `<div style="background:url(${origin}/evil-bg.png);height:4px"></div>` +
            `<meta http-equiv="refresh" content="0;url=${origin}/evil-refresh">` +
            `<a id="evil-link" href="${origin}/evil-link" target="_top">lien vers le parent</a>` +
            `<a id="evil-js" href=" JaVa&#x09;script:window.__evil='js'">lien javascript:</a>` +
            `<svg width="20" height="20"><a xlink:href="javascript:window.__evil='xlink'"><rect width="10" height="10"/><set attributeName="href" to="javascript:window.__evil='set'"/></a></svg>` +
            `<form action="javascript:window.__evil='form'"><button id="evil-btn" formaction="javascript:window.__evil='formaction'" onfocus="window.__evil='focus'">envoyer</button></form>` +
            `<div class="boite" id="evil-b">option B</div>`,
        },
      ],
    },
  ];
}
