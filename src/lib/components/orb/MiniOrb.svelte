<!--
  Petite orbe des fichiers vus (J20 étape B, décision 29) : pied de la colonne
  des agents. Bouton : un clic ouvre l'onglet « Orbe ». Elle pulse pendant
  que les Claude travaillent (`busy`). Le rendu 3D (import dynamique de
  `three`) n'est chargé qu'à la **première visite en direct** de la
  conversation, quand le navigateur a un moment libre : une conversation
  reprise ou rattachée (visites `replay` seulement) garde la sphère dessinée
  en CSS, sans coût, jusqu'au premier fichier vu pendant la session (une
  longue session reprise compte des milliers de nœuds : initialisation et
  disposition coûteuses, mesuré sur `scroll.spec.ts`). Le moteur se met en pause tout
  seul quand la vue est cachée ; `paused` gèle aussi l'animation (onglet
  « Orbe » affiché par-dessus).

  Une fois créé, le moteur (et son contexte WebGL) reste monté : passer d'un
  onglet en direct à un onglet repris (sans visite en direct) lui donne un
  flux nul et le cache (sphère CSS, animation gelée) au lieu de le détruire ;
  revenir, ou la première visite en direct du nouvel onglet, lui rend son
  flux (`setFeed`). Le compteur de nœuds est relu après une reconstruction
  du flux (`onRebuild`).

  Grande orbe (`diameter`, décision 29, demande du 2026-12-01) : la colonne
  lui donne la place libre sous les groupes (`orbFit`). Elle charge le rendu
  3D **après le démarrage** (`afterStartup`, puis un moment libre) même sans
  visite en direct, pour montrer les nœuds rejoués (sans éclat) au lieu d'une
  grosse sphère vide ; rotation au glisser (sans zoom), libellés au survol à
  partir de `ORB_LABELS_MIN` ; dessin continu (`orbContinuous`), sans se
  figer entre deux événements ; un clic simple (sans glisser) ouvre l'onglet
  « Orbe ». Disque sombre propre à la sphère (canvas arrondi), halo CSS
  autour : lisible sur fond clair comme sombre, sans rectangle.
-->
<script lang="ts">
  import type { GraphFeed } from "../../graph/feed";
  import type { RecordedFeed } from "../../graph/record";
  import { ORB_LABELS_MIN, orbContinuous } from "../../state/orb";
  import { afterStartup, loadOrb, loadedOrb, whenQuiet, type OrbModule } from "./lazy";

  let {
    feed,
    busy = false,
    paused = false,
    onopen,
    diameter = null,
  }: {
    feed: GraphFeed | RecordedFeed | null;
    busy?: boolean;
    paused?: boolean;
    onopen: () => void;
    /** Grande orbe de la colonne : diamètre (px) ; `null` : petite orbe du pied (56 px). */
    diameter?: number | null;
  } = $props();

  const large = $derived(diameter !== null);
  /** Libellés au survol : seulement assez grande (changés à chaud, sans recréer le moteur). */
  const labels = $derived(diameter !== null && diameter >= ORB_LABELS_MIN);

  /** Nombre de nœuds connus. */
  let nodes = $state(0);
  /** Une visite en direct (non rejouée) a été reçue : le rendu 3D peut être chargé. */
  let live = $state(false);
  // Déjà chargé (orbe remontée : petite ↔ grande, vue détaillée) : tout de suite, sans réattendre le calme.
  let mod: OrbModule | null = $state.raw(loadedOrb());
  let failed = $state(false);
  /** Le moteur a été monté une fois : il le reste (pas de nouveau contexte WebGL à chaque onglet). */
  let mounted = $state(false);
  /** Rendu 3D de ce flux-ci : chargé, des nœuds, et une visite en direct (ou grande orbe). */
  const active3d = $derived(!!mod && (live || large) && !failed && nodes > 0);

  $effect(() => {
    if (active3d) mounted = true;
  });

  $effect(() => {
    const f = feed;
    if (!f) {
      nodes = 0;
      live = false;
      return;
    }
    const recount = () => {
      nodes = f.snapshot().nodes.length;
      live = "hasLive" in f ? f.hasLive : false;
    };
    recount();
    const off = f.subscribe((ev) => {
      if (ev.type === "node") nodes++;
      else if (ev.type === "visit" && !ev.visit.replay) live = true;
    });
    const offRebuild = "onRebuild" in f && typeof f.onRebuild === "function" ? f.onRebuild(recount) : () => {};
    return () => {
      off();
      offRebuild();
    };
  });

  $effect(() => {
    if (!(live || large) || nodes === 0 || mod || failed) return;
    // Grande orbe sans visite en direct : seulement au calme (pas de tour en
    // cours, ni frappe ni clic depuis 2 s), pour ne pas gêner la saisie.
    const quiet = !live;
    if (quiet && busy) return;
    let done = false;
    const sig = { cancelled: false };
    const load = () => {
      if (done || sig.cancelled) return;
      done = true;
      loadOrb().then(
        (m) => (mod = m),
        (err) => {
          console.warn("orbe : chargement impossible", err);
          failed = true;
        },
      );
    };
    const ric = (globalThis as { requestIdleCallback?: (cb: () => void, o?: { timeout: number }) => number }).requestIdleCallback;
    // Jamais pendant le démarrage : après `ui_ready`, puis un moment libre.
    void afterStartup()
      .then(() => (quiet ? whenQuiet(2000, sig) : undefined))
      .then(() => {
        if (sig.cancelled) return;
        if (ric) ric(load, { timeout: 2000 });
        else setTimeout(load, 200);
      });
    return () => {
      sig.cancelled = true;
    };
  });

  // Glisser (rotation de la grande orbe) : pas d'ouverture de l'onglet au relâcher.
  let down: { x: number; y: number } | null = null;
  let dragged = false;
  function onpointerdown(e: PointerEvent): void {
    down = { x: e.clientX, y: e.clientY };
    dragged = false;
  }
  function onpointermove(e: PointerEvent): void {
    if (down && Math.hypot(e.clientX - down.x, e.clientY - down.y) > 4) dragged = true;
  }
  function onclick(): void {
    const wasDrag = dragged;
    down = null;
    dragged = false;
    if (!wasDrag) onopen();
  }

  const title = $derived(
    nodes === 0 ? "Orbe des fichiers vus : aucun fichier pour l'instant" : `Orbe des fichiers vus : ${nodes} nœud${nodes > 1 ? "s" : ""} — ouvrir`,
  );
</script>

<button
  type="button"
  class="mini-orb"
  class:busy
  class:large
  style:width={large ? `${diameter}px` : null}
  style:height={large ? `${diameter}px` : null}
  data-testid="mini-orb"
  data-size={large ? "large" : "small"}
  data-diameter={large ? diameter : 56}
  data-nodes={nodes}
  data-busy={busy}
  aria-label={title}
  title={large ? null : title}
  {onpointerdown}
  {onpointermove}
  {onclick}
>
  <span class="sphere" aria-hidden="true">
    {#if mod && mounted && !failed}
      <span class="gl" class:off={!active3d} data-testid="mini-orb-gl" data-active={active3d}>
        <mod.default
          feed={active3d ? feed : null}
          size="mini"
          paused={paused || !active3d}
          {labels}
          interactive={large}
          continuous={orbContinuous(diameter)}
          zoom={false}
          label="Orbe des fichiers vus"
          onerror={() => (failed = true)}
        />
      </span>
    {/if}
  </span>
</button>

<style>
  .mini-orb {
    flex: 0 0 auto;
    width: 56px;
    height: 56px;
    padding: 0;
    border: 0;
    border-radius: 50%;
    background: transparent;
    cursor: pointer;
    position: relative;
  }
  .sphere {
    position: absolute;
    inset: 0;
    border-radius: 50%;
    overflow: hidden;
    /* Place tenue avant le rendu 3D (et s'il est indisponible) : nuit violette, verre. */
    background:
      radial-gradient(circle at 34% 30%, rgba(255, 255, 255, 0.35) 0, rgba(255, 255, 255, 0) 22%),
      radial-gradient(circle at 50% 52%, #3b2585 0%, #1d1148 55%, #0c0722 100%);
    box-shadow:
      0 0 0 1px rgba(190, 160, 255, 0.35),
      0 0 10px rgba(160, 120, 255, 0.25);
  }
  .gl {
    position: absolute;
    inset: 0;
  }
  /* Moteur gardé mais sans flux (onglet repris) : la sphère CSS se voit. */
  .gl.off {
    visibility: hidden;
  }
  /* Grande orbe : halo plus large, lisible sur fond clair (disque sombre + lueur violette). */
  .mini-orb.large .sphere {
    box-shadow:
      0 0 0 1px rgba(190, 160, 255, 0.45),
      0 0 22px rgba(140, 100, 240, 0.35);
  }
  .mini-orb.large:hover .sphere,
  .mini-orb.large:focus-visible .sphere {
    box-shadow:
      0 0 0 1px rgba(210, 190, 255, 0.85),
      0 0 30px rgba(150, 110, 250, 0.5);
  }
  .mini-orb:hover .sphere,
  .mini-orb:focus-visible .sphere {
    box-shadow:
      0 0 0 1px rgba(210, 190, 255, 0.8),
      0 0 14px rgba(170, 130, 255, 0.55);
  }
  .mini-orb:focus-visible {
    outline: 1px solid var(--accent);
    outline-offset: 2px;
  }
  /* Les Claude travaillent : halo qui respire (opacité seule : animée par le compositeur, sans repeindre). */
  .mini-orb::after {
    content: "";
    position: absolute;
    inset: -3px;
    border-radius: 50%;
    pointer-events: none;
    box-shadow:
      0 0 0 1px rgba(230, 210, 255, 0.9),
      0 0 18px 2px rgba(185, 140, 255, 0.8);
    opacity: 0;
  }
  .mini-orb.busy::after {
    animation: orb-pulse 1.8s ease-in-out infinite;
  }
  @keyframes orb-pulse {
    0%,
    100% {
      opacity: 0.15;
    }
    50% {
      opacity: 1;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .mini-orb.busy::after {
      animation: none;
      opacity: 0.7;
    }
  }
</style>
