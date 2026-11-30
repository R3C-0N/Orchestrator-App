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
-->
<script lang="ts">
  import type { GraphFeed } from "../../graph/feed";
  import type { RecordedFeed } from "../../graph/record";
  import { loadOrb, type OrbModule } from "./lazy";

  let {
    feed,
    busy = false,
    paused = false,
    onopen,
  }: {
    feed: GraphFeed | RecordedFeed | null;
    busy?: boolean;
    paused?: boolean;
    onopen: () => void;
  } = $props();

  /** Nombre de nœuds connus. */
  let nodes = $state(0);
  /** Une visite en direct (non rejouée) a été reçue : le rendu 3D peut être chargé. */
  let live = $state(false);
  let mod: OrbModule | null = $state.raw(null);
  let failed = $state(false);
  /** Le moteur a été monté une fois : il le reste (pas de nouveau contexte WebGL à chaque onglet). */
  let mounted = $state(false);
  /** Rendu 3D de ce flux-ci : chargé, une visite en direct, des nœuds. */
  const active3d = $derived(!!mod && live && !failed && nodes > 0);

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
    if (!live || nodes === 0 || mod || failed) return;
    let done = false;
    const load = () => {
      if (done) return;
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
    if (ric) ric(load, { timeout: 2000 });
    else setTimeout(load, 200);
  });

  const title = $derived(
    nodes === 0 ? "Orbe des fichiers vus : aucun fichier pour l'instant" : `Orbe des fichiers vus : ${nodes} nœud${nodes > 1 ? "s" : ""} — ouvrir`,
  );
</script>

<button
  type="button"
  class="mini-orb"
  class:busy
  data-testid="mini-orb"
  data-nodes={nodes}
  data-busy={busy}
  aria-label={title}
  {title}
  onclick={onopen}
>
  <span class="sphere" aria-hidden="true">
    {#if mod && mounted && !failed}
      <span class="gl" class:off={!active3d} data-testid="mini-orb-gl" data-active={active3d}>
        <mod.default
          feed={active3d ? feed : null}
          size="mini"
          paused={paused || !active3d}
          label="Petite orbe des fichiers vus"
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
