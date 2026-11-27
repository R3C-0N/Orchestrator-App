<script lang="ts">
  // Visuel d'un formulaire (J19, décision 27 choix 5) : HTML de l'agent,
  // non fiable, rendu dans une iframe isolée.
  // - `sandbox="allow-scripts"` sans `allow-same-origin` : origine opaque,
  //   ni `window.__TAURI__`, ni accès au parent, ni navigation du parent ;
  // - chargée depuis le schéma dédié (mode simulé : `blob:`), CSP de la
  //   coquille sans réseau ; seul le script de la coquille s'exécute ;
  // - le HTML lui est envoyé par `postMessage` ; elle ne renvoie que des
  //   messages validés et bornés (`readFrameMessage`) : prête, hauteur,
  //   animée.
  import { FRAME_SANDBOX, frameUrl } from "../../forms/frame";
  import { KIT_CSS } from "../../forms/kit";
  import { readFrameMessage } from "../../forms/model";
  import { currentTheme } from "../../state/theme.svelte";

  let {
    html,
    label = "Visuel",
    slow = false,
    replay = 0,
    zoom = 1,
    minHeight = 24,
    onanim,
  }: {
    html: string;
    label?: string;
    slow?: boolean;
    /** Compteur : l'iframe rejoue ses animations quand il change. */
    replay?: number;
    zoom?: number;
    minHeight?: number;
    onanim?: (on: boolean) => void;
  } = $props();

  const src = frameUrl();
  let frame: HTMLIFrameElement | undefined = $state();
  let ready = $state(false);
  /**
   * Chargements de la coquille (message `ready` ou `load`) : chacun relance
   * le rendu. Une iframe déplacée dans le document (agrandissement) est
   * rechargée par le navigateur et doit recevoir le HTML à nouveau.
   */
  let loads = $state(0);
  let height = $state(0);

  $effect(() => {
    const msg = { src: "orch-form", v: 1, type: "render", html, css: KIT_CSS, theme: currentTheme(), slow, zoom };
    void replay;
    void loads;
    // La cible `*` est voulue : l'origine de l'iframe est opaque (`null`), et
    // ce message ne porte que le HTML de l'agent lui-même.
    if (ready) frame?.contentWindow?.postMessage(msg, "*");
  });

  $effect(() => {
    const on = (e: MessageEvent) => {
      if (!frame || e.source !== frame.contentWindow || e.origin !== "null") return;
      const m = readFrameMessage(e.data);
      if (!m) return;
      if (m.type === "ready") {
        ready = true;
        loads++;
      }
      else if (m.type === "height") height = m.h;
      else onanim?.(m.on);
    };
    window.addEventListener("message", on);
    return () => window.removeEventListener("message", on);
  });
</script>

<iframe
  bind:this={frame}
  class="visual-frame"
  {src}
  sandbox={FRAME_SANDBOX}
  title={label}
  tabindex="-1"
  referrerpolicy="no-referrer"
  style:height="{Math.max(minHeight, height)}px"
  data-ready={ready || undefined}
  onload={() => {
    ready = true;
    loads++;
  }}
></iframe>

<style>
  .visual-frame {
    display: block;
    width: 100%;
    border: 0;
    background: transparent;
  }
</style>
