<!--
  Orbe des fichiers vus par les agents : monte le moteur three.js
  (`engine.ts`) dans un conteneur. `size="mini"` : petite orbe sans
  libellés (prévoir 48-64 px de côté) ; `size="full"` : vue agrandie.
-->
<script lang="ts">
  import { onMount } from "svelte";
  import type { GraphFeed, GraphNode } from "../graph/feed";
  import { DEFAULT_BLOOM, OrbView } from "./engine";

  let {
    feed = null,
    size = "full",
    bloom = DEFAULT_BLOOM,
    paused = false,
    label = "Graphe des fichiers lus par les agents",
    onNodeClick,
  }: {
    feed?: GraphFeed | null;
    size?: "mini" | "full";
    bloom?: number;
    paused?: boolean;
    label?: string;
    onNodeClick?: (node: GraphNode) => void;
  } = $props();

  let host: HTMLDivElement;
  let view: OrbView | null = $state(null);

  onMount(() => {
    const v = new OrbView(host, { size, bloom, onNodeClick: (n) => onNodeClick?.(n) });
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
