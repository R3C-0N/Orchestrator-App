<!--
  Orbe des fichiers vus par les agents : monte le moteur three.js
  (`engine.ts`) dans un conteneur. `size="mini"` : petite orbe sans
  libellés (prévoir 48-64 px de côté) ; `size="full"` : vue agrandie.
-->
<script lang="ts">
  import { onMount } from "svelte";
  import type { GraphFeed, GraphNode } from "../graph/feed";
  import { DEFAULT_BLOOM, OrbView } from "./engine";
  import type { IdlePace } from "./pace";

  let {
    feed = null,
    size = "full",
    bloom = DEFAULT_BLOOM,
    paused = false,
    label = "Graphe des fichiers lus par les agents",
    labels,
    interactive,
    continuous,
    idle,
    zoom,
    onNodeClick,
    onerror,
  }: {
    feed?: GraphFeed | null;
    size?: "mini" | "full";
    bloom?: number;
    paused?: boolean;
    label?: string;
    /** Libellés au survol (défaut du moteur : vrai en `full`) ; changeable à chaud si la vue est `interactive`. */
    labels?: boolean;
    /** Rotation à la souris (défaut du moteur : vrai en `full`). Lu au montage. */
    interactive?: boolean;
    /** Dessin continu (défaut du moteur : vrai en `full`) ; sinon quelques secondes après chaque événement. Lu au montage. */
    continuous?: boolean;
    /** Dessin continu discret (cadence réduite, cède à la saisie) ; voir `OrbOptions.idle`. Lu au montage. */
    idle?: IdlePace;
    /** Zoom à la molette quand `interactive`. Lu au montage. */
    zoom?: boolean;
    onNodeClick?: (node: GraphNode) => void;
    /** Moteur impossible à créer (WebGL indisponible) : la vue reste vide. */
    onerror?: (err: unknown) => void;
  } = $props();

  let host: HTMLDivElement;
  let view: OrbView | null = $state(null);

  onMount(() => {
    let v: OrbView;
    try {
      v = new OrbView(host, { size, bloom, labels, interactive, continuous, idle, zoom, onNodeClick: (n) => onNodeClick?.(n) });
    } catch (err) {
      console.warn("orbe : rendu 3D indisponible", err);
      onerror?.(err);
      return;
    }
    view = v;
    return () => {
      v.dispose();
      view = null;
    };
  });

  $effect(() => {
    view?.setFeed(feed);
  });
  $effect(() => {
    view?.setBloom(bloom);
  });
  $effect(() => {
    if (labels !== undefined) view?.setLabels(labels);
  });
  $effect(() => {
    view?.setPaused(paused);
  });
</script>

<div class="orb {size}" role="img" aria-label={label} bind:this={host}></div>

<style>
  .orb {
    position: relative;
    overflow: hidden;
  }
  .orb.full {
    width: 100%;
    height: 100%;
  }
  .orb.mini {
    width: 100%;
    height: 100%;
    border-radius: 50%;
  }
</style>
