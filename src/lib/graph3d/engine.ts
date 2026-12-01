// Moteur de rendu de l'orbe (three.js, indépendant de Svelte).
//
// Couches, dans l'ordre de dessin :
//   fond nuit violette → halo diffus → verre (face arrière, fumée) →
//   nébuleuse intérieure → liens → points (fichiers) → rubans des agents →
//   têtes d'agents et étincelles → verre (face avant, bord irisé additif)
// puis post-traitement « bloom » (UnrealBloomPass) qui fait baver la lumière.
//
// Tout ce qui est lumineux est en mélange additif : quand deux rubans se
// croisent, les couleurs s'additionnent (magenta + cyan → blanc).

import * as THREE from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { EffectComposer } from "three/addons/postprocessing/EffectComposer.js";
import { RenderPass } from "three/addons/postprocessing/RenderPass.js";
import { UnrealBloomPass } from "three/addons/postprocessing/UnrealBloomPass.js";
import { OutputPass } from "three/addons/postprocessing/OutputPass.js";
import type { GraphEvent, GraphFeed, GraphNode } from "../graph/feed";
import { ForceLayout } from "./layout";
import { editLevel, heatLevel, OrbState, type AgentState, type Rgb } from "./state";
import { hashUnit } from "./random";
import { arcControl, bezier } from "./curve";
import * as S from "./shaders";
import { idleDelay, type IdlePace } from "./pace";

export interface OrbOptions {
  /** `mini` : petite orbe (48-64 px), sans libellés ni interaction. */
  size?: "mini" | "full";
  /** Intensité du halo (bloom), 0..4 ; `DEFAULT_BLOOM` par défaut. */
  bloom?: number;
  /** Libellés (survol, fichier en cours par agent). Vrai en `full`. */
  labels?: boolean;
  /** Rotation et zoom à la souris. Vrai en `full`. */
  interactive?: boolean;
  /** Zoom à la molette quand `interactive` (vrai par défaut) ; faux pour l'orbe de la colonne. */
  zoom?: boolean;
  /** Mouvement réduit forcé (sinon suit `prefers-reduced-motion`). */
  reducedMotion?: boolean;
  /** Clic sur un nœud. */
  onNodeClick?: (node: GraphNode) => void;
  /**
   * Animation continue (rotation, nébuleuse). Faux par défaut en `mini` :
   * la vue ne dessine que pendant quelques secondes après un événement du
   * flux (visite, nœud) ou un redimensionnement, puis reste figée ; aucune
   * image n'est calculée au repos (coût nul pendant un défilement ou un flux
   * de texte de la conversation). Vrai par défaut en `full`.
   */
  continuous?: boolean;
  /**
   * Dessin continu discret (avec `continuous`) : hors des réveils, au plus
   * `fps` images par seconde ; aucune pendant `yieldMs` après une frappe, une
   * saisie, une molette ou un clic ailleurs que sur l'orbe (les réveils
   * attendent aussi la fin de ce silence) ; pas de rotation au repos quand
   * la fenêtre n'a pas le focus (`blur` / `focus`) ou en mouvement réduit.
   * Sans cette option, le dessin continu suit l'écran.
   */
  idle?: IdlePace;
}

export interface OrbStats {
  fps: number;
  frameMs: number;
  nodes: number;
  links: number;
  agents: number;
  visits: number;
}

/** Intensité du halo par défaut. */
export const DEFAULT_BLOOM = 1.6;

/** Segments par lien courbe (600 liens : 4 800 segments recalculés par image). */
const LINK_SEGMENTS = 8;

/** Hauteur de vue (px CSS) de référence pour l'intensité des traits fixes (liens). */
const REF_HEIGHT = 720;

const TRAIL_SAMPLES = 120;

/**
 * Saisies qui suspendent le dessin continu discret (`OrbOptions.idle`).
 * Pas `scroll` : le fil qui reste collé en bas pendant un tour défile tout
 * seul, et l'orbe ne dessinerait plus rien pendant un tour ; un défilement de
 * l'utilisateur passe par la molette, une touche ou un clic (barre).
 */
const INPUT_EVENTS = ["keydown", "input", "wheel", "pointerdown"] as const;
const MAX_SPARKS = 160;

/** sRGB 0..1 → linéaire (approximation gamma 2,2, suffisante ici). */
function lin(c: Rgb, k = 1): [number, number, number] {
  return [Math.pow(c[0], 2.2) * k, Math.pow(c[1], 2.2) * k, Math.pow(c[2], 2.2) * k];
}

interface Ribbon {
  mesh: THREE.Mesh;
  geom: THREE.BufferGeometry;
  mat: THREE.ShaderMaterial;
  pts: Float32Array; // anneau de positions
  times: Float32Array;
  head: number; // prochain indice d'écriture
  count: number;
  u: THREE.Vector3; // base du petit orbite autour du nœud
  v: THREE.Vector3;
  phase: number;
  label: HTMLDivElement | null;
}

export class OrbView {
  private readonly host: HTMLElement;
  private readonly opts: Required<Omit<OrbOptions, "onNodeClick" | "reducedMotion" | "idle">> & Pick<OrbOptions, "onNodeClick">;
  /** Dessin continu discret (`OrbOptions.idle`), ou `null`. */
  private readonly idle: IdlePace | null;
  /** Durée (ms) d'animation après un réveil (événement, interaction). */
  private readonly wakeMs: number;
  private readonly mini: boolean;
  private renderer: THREE.WebGLRenderer;
  private scene = new THREE.Scene();
  private camera: THREE.PerspectiveCamera;
  private composer: EffectComposer;
  private bloomPass: UnrealBloomPass;
  private controls: OrbitControls | null = null;
  private root = new THREE.Group();
  private bgTexture: THREE.CanvasTexture;

  private state: OrbState;
  private layout = new ForceLayout();
  private feed: GraphFeed | null = null;
  private unsub: (() => void) | null = null;

  // Matériaux animés.
  private glassBack: THREE.ShaderMaterial;
  private glassFront: THREE.ShaderMaterial;
  private nebula: THREE.ShaderMaterial;
  private halo: THREE.Mesh;
  private haloMat: THREE.ShaderMaterial;
  private core: THREE.Mesh;
  private coreMat: THREE.ShaderMaterial;
  /** Activité récente (visites, déclin rapide) pour le cœur. */
  private activity = 0;
  private seenVisits = 0;
  private pointsMat: THREE.ShaderMaterial;
  private sparkMat: THREE.ShaderMaterial;

  // Géométries dynamiques.
  private pointGeom = new THREE.BufferGeometry();
  private pointCap = 0;
  /** Atténuation des traits de largeur fixe (liens) selon la hauteur de la vue. */
  private lineGain = 1;
  /** Géométrie des arcs à recalculer (disposition en mouvement, liens ajoutés). */
  private linksDirty = true;
  private linkDrawn = 0;
  private arcTmp = new Float32Array(3);
  private headTmp = new Float32Array(3);
  private linkGeom = new THREE.BufferGeometry();
  private linkCap = 0;
  private sparkGeom = new THREE.BufferGeometry();
  private ribbons = new Map<string, Ribbon>();
  private ribbonMat: THREE.ShaderMaterial;

  // Boucle.
  private raf = 0;
  private clock = 0; // horloge virtuelle (ms), gelée en pause
  private lastFrame = 0;
  private paused = false;
  private docVisible = true;
  private onScreen = true;
  private wakeUntil = 0;
  /** Minuterie de la prochaine image du dessin continu discret. */
  private idleTimer: ReturnType<typeof setTimeout> | 0 = 0;
  /** Dernière frappe, molette ou défilement (dessin continu discret). */
  private lastInput = -Infinity;
  /** Fenêtre active (dessin continu discret) : vrai au départ, `blur` / `focus` ensuite. */
  private focused = true;
  /** La disposition bougeait encore à la dernière image. */
  private settling = false;
  /** Images dessinées (crochet des e2e : `data-frames` de la vue, relu chaque seconde, en mode simulé seulement). */
  private frames = 0;
  private reduced: boolean;
  private forcedReduced: boolean | undefined;
  private mq: MediaQueryList | null = null;
  private io: IntersectionObserver | null = null;
  private ro: ResizeObserver | null = null;
  private width = 1;
  private height = 1;
  private fpsFrames = 0;
  private fpsStart = 0;
  private cpuAcc = 0;
  private _stats: OrbStats = { fps: 0, frameMs: 0, nodes: 0, links: 0, agents: 0, visits: 0 };

  // Survol.
  private tooltip: HTMLDivElement | null = null;
  private labelLayer: HTMLDivElement | null = null;
  private pointer: { x: number; y: number } | null = null;
  private hovered: string | null = null;
  private downAt: { x: number; y: number } | null = null;
  private tmp = new THREE.Vector3();
  private tmp2 = new THREE.Vector3();
  private camLocal = new THREE.Vector3();
  /** Étiquettes d'agents déjà placées dans l'image courante (évitement). */
  private placed: { x: number; y: number; w: number }[] = [];
  private disposed = false;

  constructor(host: HTMLElement, options: OrbOptions = {}) {
    this.host = host;
    this.mini = options.size === "mini";
    this.opts = {
      size: options.size ?? "full",
      bloom: options.bloom ?? DEFAULT_BLOOM,
      labels: options.labels ?? !this.mini,
      interactive: options.interactive ?? !this.mini,
      zoom: options.zoom ?? true,
      continuous: options.continuous ?? !this.mini,
      onNodeClick: options.onNodeClick,
    };
    this.idle = this.opts.continuous && options.idle ? options.idle : null;
    // Une visite : trajet (650 ms) puis lueur qui retombe (demi-vie 900 ms).
    this.wakeMs = this.opts.continuous ? 1200 : 3500;
    this.forcedReduced = options.reducedMotion;
    this.mq = typeof matchMedia === "function" ? matchMedia("(prefers-reduced-motion: reduce)") : null;
    this.reduced = this.forcedReduced ?? this.mq?.matches ?? false;
    this.state = new OrbState({ moveMs: this.reduced ? 0 : 650 });

    if (getComputedStyle(host).position === "static") host.style.position = "relative";
    this.renderer = new THREE.WebGLRenderer({ antialias: !this.mini, alpha: false, powerPreference: "high-performance" });
    this.renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    this.renderer.toneMapping = THREE.NoToneMapping;
    const canvas = this.renderer.domElement;
    canvas.style.display = "block";
    canvas.style.width = "100%";
    canvas.style.height = "100%";
    if (this.mini) canvas.style.borderRadius = "50%";
    host.appendChild(canvas);

    this.camera = new THREE.PerspectiveCamera(35, 1, 0.1, 100);
    this.camera.position.set(0, 0, this.mini ? 3.75 : 4.7);

    this.bgTexture = makeBackground(this.mini);
    this.scene.background = this.bgTexture;
    this.scene.add(this.root);

    // Halo (plan face caméra, hors rotation de l'orbe).
    this.haloMat = new THREE.ShaderMaterial({
      vertexShader: S.haloVertex,
      fragmentShader: S.haloFragment,
      uniforms: { uTime: { value: 0 }, uStrength: { value: 1 }, uScale: { value: 2.0 } },
      transparent: true,
      blending: THREE.AdditiveBlending,
      depthWrite: false,
      depthTest: false,
    });
    this.halo = new THREE.Mesh(new THREE.PlaneGeometry(4, 4), this.haloMat);
    this.halo.renderOrder = 0;
    this.scene.add(this.halo);

    const sphere = new THREE.SphereGeometry(1, this.mini ? 48 : 96, this.mini ? 32 : 64);
    this.glassBack = new THREE.ShaderMaterial({
      vertexShader: S.sphereVertex,
      fragmentShader: S.glassBackFragment,
      uniforms: { uTime: { value: 0 }, uTint: { value: 1 } },
      side: THREE.BackSide,
      transparent: true,
      depthWrite: false,
    });
    const back = new THREE.Mesh(sphere, this.glassBack);
    back.renderOrder = 1;
    this.root.add(back);

    this.nebula = new THREE.ShaderMaterial({
      vertexShader: S.sphereVertex,
      fragmentShader: S.nebulaFragment,
      uniforms: { uTime: { value: 0 }, uIntensity: { value: 0.42 } },
      side: THREE.BackSide,
      transparent: true,
      blending: THREE.AdditiveBlending,
      depthWrite: false,
    });
    const neb = new THREE.Mesh(new THREE.SphereGeometry(0.97, 64, 48), this.nebula);
    neb.renderOrder = 2;
    this.root.add(neb);

    this.coreMat = new THREE.ShaderMaterial({
      vertexShader: S.haloVertex,
      fragmentShader: S.coreFragment,
      uniforms: { uTime: { value: 0 }, uLevel: { value: 0.1 } },
      transparent: true,
      blending: THREE.AdditiveBlending,
      depthWrite: false,
      depthTest: false,
    });
    this.core = new THREE.Mesh(new THREE.PlaneGeometry(1.6, 1.6), this.coreMat);
    this.core.renderOrder = 2;
    this.scene.add(this.core);

    // Liens.
    const linkMat = new THREE.ShaderMaterial({
      vertexShader: S.linkVertex,
      fragmentShader: S.linkFragment,
      transparent: true,
      blending: THREE.AdditiveBlending,
      depthWrite: false,
    });
    const links = new THREE.LineSegments(this.linkGeom, linkMat);
    links.frustumCulled = false;
    links.renderOrder = 3;
    this.root.add(links);

    // Points.
    this.pointsMat = new THREE.ShaderMaterial({
      vertexShader: S.pointsVertex,
      fragmentShader: S.pointsFragment,
      uniforms: { uScale: { value: 1 }, uMinSize: { value: this.mini ? 1.2 : 2.5 } },
      transparent: true,
      blending: THREE.AdditiveBlending,
      depthWrite: false,
    });
    const pts = new THREE.Points(this.pointGeom, this.pointsMat);
    pts.frustumCulled = false;
    pts.renderOrder = 4;
    this.root.add(pts);

    // Rubans (un maillage par agent, matériau cloné).
    this.ribbonMat = new THREE.ShaderMaterial({
      vertexShader: S.ribbonVertex,
      fragmentShader: S.ribbonFragment,
      uniforms: { uColor: { value: new THREE.Color(1, 1, 1) }, uOpacity: { value: 1 } },
      transparent: true,
      blending: THREE.AdditiveBlending,
      depthWrite: false,
      side: THREE.DoubleSide,
    });

    // Têtes d'agents + étincelles.
    this.sparkMat = new THREE.ShaderMaterial({
      vertexShader: S.sparkVertex,
      fragmentShader: S.sparkFragment,
      uniforms: { uScale: { value: 1 }, uMinSize: { value: this.mini ? 1.5 : 3 } },
      transparent: true,
      blending: THREE.AdditiveBlending,
      depthWrite: false,
    });
    this.sparkGeom.setAttribute("position", new THREE.BufferAttribute(new Float32Array(MAX_SPARKS * 3), 3));
    this.sparkGeom.setAttribute("aColor", new THREE.BufferAttribute(new Float32Array(MAX_SPARKS * 3), 3));
    this.sparkGeom.setAttribute("aSize", new THREE.BufferAttribute(new Float32Array(MAX_SPARKS), 1));
    const sparks = new THREE.Points(this.sparkGeom, this.sparkMat);
    sparks.frustumCulled = false;
    sparks.renderOrder = 6;
    this.root.add(sparks);

    this.glassFront = new THREE.ShaderMaterial({
      vertexShader: S.sphereVertex,
      fragmentShader: S.glassFrontFragment,
      uniforms: { uTime: { value: 0 }, uRim: { value: 1 } },
      side: THREE.FrontSide,
      transparent: true,
      blending: THREE.AdditiveBlending,
      depthWrite: false,
    });
    const front = new THREE.Mesh(sphere, this.glassFront);
    front.renderOrder = 7;
    this.root.add(front);

    // Post-traitement.
    this.composer = new EffectComposer(this.renderer);
    this.composer.addPass(new RenderPass(this.scene, this.camera));
    this.bloomPass = new UnrealBloomPass(new THREE.Vector2(256, 256), 1, this.mini ? 0.35 : 0.55, 0.22);
    this.composer.addPass(this.bloomPass);
    this.composer.addPass(new OutputPass());
    this.setBloom(this.opts.bloom);

    if (this.opts.interactive) {
      this.controls = new OrbitControls(this.camera, canvas);
      this.controls.enableDamping = true;
      this.controls.dampingFactor = 0.08;
      this.controls.enablePan = false;
      this.controls.rotateSpeed = 0.55;
      this.controls.zoomSpeed = 0.7;
      this.controls.enableZoom = this.opts.zoom;
      this.controls.minDistance = 2.2;
      this.controls.maxDistance = 9;
      this.controls.addEventListener("start", this.wake);
      this.controls.addEventListener("change", this.wake);
    }
    // Calques des libellés : aussi créés pour une vue interactive sans
    // libellés, pour les activer à chaud (`setLabels`) sans recréer le moteur.
    if (this.opts.labels || this.opts.interactive) {
      this.labelLayer = document.createElement("div");
      this.labelLayer.className = "orb-labels";
      Object.assign(this.labelLayer.style, { position: "absolute", inset: "0", pointerEvents: "none", overflow: "hidden" });
      host.appendChild(this.labelLayer);
      this.tooltip = document.createElement("div");
      this.tooltip.className = "orb-tooltip";
      Object.assign(this.tooltip.style, {
        position: "absolute",
        pointerEvents: "none",
        display: "none",
        padding: "4px 8px",
        borderRadius: "6px",
        font: "12px/1.35 ui-monospace, 'Cascadia Mono', Consolas, monospace",
        color: "#f3ecff",
        background: "rgba(20, 10, 48, 0.82)",
        border: "1px solid rgba(190, 160, 255, 0.35)",
        whiteSpace: "nowrap",
        transform: "translate(12px, -50%)",
      });
      host.appendChild(this.tooltip);
      if (!this.opts.labels) this.labelLayer.style.display = "none";
    }
    if (this.opts.labels || this.opts.interactive || this.opts.onNodeClick) {
      canvas.addEventListener("pointermove", this.onPointerMove);
      canvas.addEventListener("pointerleave", this.onPointerLeave);
      canvas.addEventListener("pointerdown", this.onPointerDown);
      canvas.addEventListener("pointerup", this.onPointerUp);
    }

    // Pause quand la vue est cachée.
    document.addEventListener("visibilitychange", this.onVisibility);
    this.docVisible = document.visibilityState !== "hidden";
    if (typeof IntersectionObserver === "function") {
      this.io = new IntersectionObserver((entries) => {
        for (const e of entries) this.onScreen = e.isIntersecting;
        this.schedule();
      });
      this.io.observe(host);
    }
    this.ro = new ResizeObserver(() => this.resize());
    this.ro.observe(host);
    this.mq?.addEventListener("change", this.onMotionPref);
    if (this.idle) {
      for (const t of INPUT_EVENTS) window.addEventListener(t, this.onInput, { capture: true, passive: true });
      window.addEventListener("focus", this.onFocus);
      window.addEventListener("blur", this.onBlur);
    }
    this.resize();
    this.schedule();
  }

  /** Branche un flux (remplace le précédent et repart d'un état vide). */
  setFeed(feed: GraphFeed | null): void {
    this.unsub?.();
    this.unsub = null;
    this.feed = feed;
    this.state = new OrbState({ moveMs: this.reduced ? 0 : 650 });
    this.layout = new ForceLayout();
    this.linksDirty = true;
    this.activity = 0;
    this.seenVisits = 0;
    for (const r of this.ribbons.values()) this.dropRibbon(r);
    this.ribbons.clear();
    if (!feed) return;
    const snap = feed.snapshot();
    for (const n of snap.nodes) this.layout.addNode(n.id, n.kind === "search" ? null : n.group);
    for (const l of snap.links) this.layout.addLink(l.source, l.target, l.kind);
    // Au plus ~60 ms bloquées à l'ouverture ; la suite se fait image par image.
    this.layout.settle(300, 60);
    this.state.load(snap, this.clock);
    // Visites déjà passées (journal du flux) : état de fond, sans éclat ni trajet.
    const past = feed.visits?.() ?? [];
    for (const v of past) this.state.apply({ type: "visit", visit: v.replay ? v : { ...v, replay: true } }, this.clock);
    this.unsub = feed.subscribe(this.onEvent);
    this.wake();
  }

  setBloom(v: number): void {
    this.opts.bloom = v;
    this.bloomPass.strength = (this.mini ? 0.55 : 0.8) * v;
    this.haloMat.uniforms.uStrength.value = v;
    this.wake();
  }

  /** Gèle le temps de l'animation (la vue reste manipulable). */
  setPaused(p: boolean): void {
    this.paused = p;
    this.wake();
  }

  get stats(): OrbStats {
    return this._stats;
  }

  /**
   * Libellés au survol et fichiers des agents, à chaud (vue créée avec
   * `labels` ou `interactive`) : l'orbe de la colonne qui passe le seuil de
   * taille ne recrée pas son moteur.
   */
  setLabels(on: boolean): void {
    if (!this.labelLayer || this.opts.labels === on) return;
    this.opts.labels = on;
    this.labelLayer.style.display = on ? "" : "none";
    if (!on && this.tooltip) this.tooltip.style.display = "none";
    this.wake();
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    cancelAnimationFrame(this.raf);
    if (this.idleTimer) clearTimeout(this.idleTimer);
    this.unsub?.();
    document.removeEventListener("visibilitychange", this.onVisibility);
    if (this.idle) {
      for (const t of INPUT_EVENTS) window.removeEventListener(t, this.onInput, { capture: true });
      window.removeEventListener("focus", this.onFocus);
      window.removeEventListener("blur", this.onBlur);
    }
    this.mq?.removeEventListener("change", this.onMotionPref);
    this.io?.disconnect();
    this.ro?.disconnect();
    this.controls?.dispose();
    for (const r of this.ribbons.values()) this.dropRibbon(r);
    this.scene.traverse((o) => {
      const m = o as THREE.Mesh;
      m.geometry?.dispose();
      const mat = m.material as THREE.Material | THREE.Material[] | undefined;
      if (Array.isArray(mat)) mat.forEach((x) => x.dispose());
      else mat?.dispose();
    });
    this.bgTexture.dispose();
    this.composer.dispose();
    this.renderer.dispose();
    // Contexte WebGL rendu tout de suite (le navigateur en limite le nombre ;
    // l'orbe de la colonne en recrée un à chaque changement de forme).
    this.renderer.forceContextLoss();
    this.renderer.domElement.remove();
    this.tooltip?.remove();
    this.labelLayer?.remove();
  }

  // ---------------------------------------------------------------- flux

  private onEvent = (ev: GraphEvent): void => {
    if (ev.type === "node") {
      const n = ev.node;
      this.layout.addNode(n.id, n.kind === "search" ? null : n.group);
    } else if (ev.type === "link") {
      const l = ev.link;
      // Une recherche naît près de son premier résultat.
      const src = this.state.nodes.get(l.source);
      if (src?.node.kind === "search" && this.state.targets(l.source).length === 0) {
        this.layout.place(l.source, l.target);
      }
      this.layout.addLink(l.source, l.target, l.kind);
    }
    this.state.apply(ev, this.clock);
    this.wake();
  };

  // ---------------------------------------------------------------- boucle

  /**
   * Réveil (événement du flux, interaction, redimensionnement) : pleine
   * cadence pendant `wakeMs`. En dessin discret, pendant le silence qui suit
   * une saisie, le réveil est reporté à la fin de ce silence (la lueur d'une
   * visite attend la fin de la frappe).
   */
  private wake = (): void => {
    const now = performance.now();
    const from = this.idle && this.yielding(now) ? this.lastInput + this.idle.yieldMs : now;
    this.wakeUntil = Math.max(this.wakeUntil, from + this.wakeMs);
    if (from > now) this.scheduleContinuous();
    else this.schedule();
  };

  /** Silence du dessin discret après une saisie (frappe, molette, défilement). */
  private yielding(now: number): boolean {
    return !!this.idle && now < this.lastInput + this.idle.yieldMs;
  }

  private onVisibility = (): void => {
    this.docVisible = document.visibilityState !== "hidden";
    this.schedule();
  };

  private onInput = (e: Event): void => {
    // Glisser sur l'orbe elle-même : rotation à pleine cadence, pas un silence.
    if (e.target === this.renderer.domElement) return;
    this.lastInput = performance.now();
  };

  // Focus de la fenêtre : suivi par `blur` / `focus`, en partant de « actif »
  // (sous WebView2, `document.hasFocus()` peut être faux au lancement tant
  // qu'aucun clic n'a eu lieu : l'orbe ne tournerait pas).
  private onBlur = (): void => {
    this.focused = false;
  };

  private onFocus = (): void => {
    this.focused = true;
    this.schedule();
  };

  private onMotionPref = (): void => {
    this.reduced = this.forcedReduced ?? this.mq?.matches ?? false;
    this.state.setMoveMs(this.reduced ? 0 : 650);
    this.wake();
  };

  private schedule(): void {
    if (this.disposed) return;
    const run = this.docVisible && this.onScreen;
    if (run && !this.raf) {
      if (this.idleTimer) clearTimeout(this.idleTimer);
      this.idleTimer = 0;
      this.lastFrame = performance.now();
      this.raf = requestAnimationFrame(this.frame);
    } else if (!run && this.raf) {
      cancelAnimationFrame(this.raf);
      this.raf = 0;
    }
  }

  /**
   * Prochaine image du dessin continu : à chaque image de l'écran, ou, en
   * dessin discret, après l'attente de `idleDelay` (sans focus ou en
   * mouvement réduit : plus rien jusqu'au prochain réveil ou au focus).
   */
  private scheduleContinuous(): void {
    if (!this.idle) {
      this.schedule();
      return;
    }
    if (this.idleTimer) clearTimeout(this.idleTimer);
    this.idleTimer = 0;
    this.resumeIdle();
  }

  /**
   * Image du dessin discret : due (l'horloge continue depuis la précédente,
   * sans remettre `lastFrame`), ou attente recalculée à l'échéance (une
   * frappe a pu survenir entre-temps). Réveil ou disposition en mouvement :
   * seulement le silence après une saisie, puis pleine cadence ; sinon
   * rotation au repos (`idleDelay` : cadence, focus, mouvement réduit).
   */
  private resumeIdle = (): void => {
    this.idleTimer = 0;
    if (!this.idle || this.disposed || this.raf || !(this.docVisible && this.onScreen)) return;
    const now = performance.now();
    const urgent = (!this.paused && this.settling) || now < this.wakeUntil;
    const d = urgent
      ? Math.max(0, this.lastInput + this.idle.yieldMs - now)
      : this.paused
        ? null
        : idleDelay(now, this.lastFrame, this.lastInput, this.focused, this.reduced, this.idle);
    if (d === null) return;
    if (d > 0) this.idleTimer = setTimeout(this.resumeIdle, d);
    else this.raf = requestAnimationFrame(this.frame);
  };

  private frame = (t: number): void => {
    this.raf = 0;
    if (this.disposed) return;
    const dt = Math.min(Math.max(t - this.lastFrame, 0), 100);
    this.lastFrame = t;
    const c0 = performance.now();
    /** La disposition bouge encore : l'image suivante est due (borné : elle converge). */
    let settling = false;
    if (!this.paused) {
      this.clock += dt;
      if (this.layout.step()) {
        this.linksDirty = true;
        settling = true;
      }
      this.state.update(this.clock);
      if (!this.reduced) this.root.rotation.y += dt * 0.00005;
    }
    const time = this.reduced ? 20 : this.clock / 1000;
    this.glassBack.uniforms.uTime.value = time;
    this.glassFront.uniforms.uTime.value = time;
    this.nebula.uniforms.uTime.value = time;
    this.haloMat.uniforms.uTime.value = time;
    this.coreMat.uniforms.uTime.value = time;
    if (!this.paused) {
      const v = this.state.visits;
      this.activity = this.activity * Math.pow(0.5, dt / 2500) + (v - this.seenVisits);
      this.seenVisits = v;
    }
    this.coreMat.uniforms.uLevel.value = 0.02 + 0.12 * (1 - Math.exp(-this.activity / 6));
    this.controls?.update();
    this.halo.quaternion.copy(this.camera.quaternion);
    this.core.quaternion.copy(this.camera.quaternion);
    this.root.updateMatrixWorld();
    this.updateNodes();
    this.updateLinks();
    this.updateAgents();
    this.updateHover();
    this.composer.render();
    this.frames++;
    this.cpuAcc += performance.now() - c0;
    this.fpsFrames++;
    if (t - this.fpsStart >= 1000) {
      this._stats = {
        fps: Math.round((this.fpsFrames * 1000) / (t - this.fpsStart)),
        frameMs: +(this.cpuAcc / this.fpsFrames).toFixed(2),
        nodes: this.state.nodes.size,
        links: this.state.links.length,
        agents: this.state.agents.size,
        visits: this.state.visits,
      };
      this.fpsFrames = 0;
      this.cpuAcc = 0;
      // Crochet des e2e (mode simulé seulement : `window.__orch`).
      if ("__orch" in window) this.host.dataset.frames = String(this.frames);
      this.fpsStart = t;
    }
    // En pause, on ne continue que le temps d'une interaction.
    // Vue non continue (petite orbe) : de même, figée hors des réveils.
    // La disposition qui converge (flux rechargé, grand graphe rejoué) va
    // jusqu'au repos, puis plus rien. Vue continue : rotation lente, à la
    // cadence du dessin discret s'il est demandé (`idle`).
    // Dessin discret : rien pendant le silence qui suit une saisie, même
    // réveillé (`resumeIdle` attend sa fin).
    const now = performance.now();
    this.settling = settling;
    const urgent = (!this.paused && settling) || now < this.wakeUntil;
    if (urgent && !this.yielding(now)) this.schedule();
    else if (urgent || (!this.paused && this.opts.continuous)) this.scheduleContinuous();
  };

  private resize(): void {
    const w = Math.max(1, this.host.clientWidth);
    const h = Math.max(1, this.host.clientHeight);
    this.width = w;
    this.height = h;
    this.renderer.setSize(w, h, false);
    this.composer.setPixelRatio(this.renderer.getPixelRatio());
    this.composer.setSize(w, h);
    this.camera.aspect = w / h;
    // Si la vue est très étroite, recul pour garder la sphère entière.
    const base = this.mini ? 3.75 : 4.7;
    if (!this.controls) this.camera.position.setLength(base * Math.max(1, 1 / this.camera.aspect));
    this.camera.updateProjectionMatrix();
    const scale = (h * this.renderer.getPixelRatio()) / (2 * Math.tan(THREE.MathUtils.degToRad(this.camera.fov / 2)));
    // Tailles en unités du monde : la part de surface couverte par les points
    // ne dépend pas de la taille de la vue (et un point ramené à la taille
    // minimale garde son énergie, cf. vFade). Seuls les traits de 1 px fixe
    // (liens) s'atténuent avec la hauteur de la vue.
    const dpr = this.renderer.getPixelRatio();
    this.pointsMat.uniforms.uScale.value = scale;
    this.sparkMat.uniforms.uScale.value = scale;
    this.pointsMat.uniforms.uMinSize.value = (this.mini ? 1.2 : 2.0) * dpr;
    this.sparkMat.uniforms.uMinSize.value = (this.mini ? 1.5 : 2.5) * dpr;
    this.lineGain = Math.min(1, Math.max(0.12, h / REF_HEIGHT));
    this.wake();
  }

  // ---------------------------------------------------------------- nœuds

  private ensurePointCap(n: number): void {
    if (n <= this.pointCap) return;
    const cap = Math.max(256, this.pointCap * 2, n);
    this.pointCap = cap;
    const g = this.pointGeom;
    g.setAttribute("position", new THREE.BufferAttribute(new Float32Array(cap * 3), 3).setUsage(THREE.DynamicDrawUsage));
    g.setAttribute("aColor", new THREE.BufferAttribute(new Float32Array(cap * 3), 3).setUsage(THREE.DynamicDrawUsage));
    g.setAttribute("aEdit", new THREE.BufferAttribute(new Float32Array(cap * 3), 3).setUsage(THREE.DynamicDrawUsage));
    g.setAttribute("aSize", new THREE.BufferAttribute(new Float32Array(cap), 1).setUsage(THREE.DynamicDrawUsage));
    g.setAttribute("aKind", new THREE.BufferAttribute(new Float32Array(cap), 1).setUsage(THREE.DynamicDrawUsage));
  }

  private updateNodes(): void {
    const n = this.layout.size;
    this.ensurePointCap(n);
    const g = this.pointGeom;
    const pos = g.getAttribute("position") as THREE.BufferAttribute;
    const col = g.getAttribute("aColor") as THREE.BufferAttribute;
    const edt = g.getAttribute("aEdit") as THREE.BufferAttribute;
    const siz = g.getAttribute("aSize") as THREE.BufferAttribute;
    const knd = g.getAttribute("aKind") as THREE.BufferAttribute;
    const P = this.layout.positions;
    (pos.array as Float32Array).set(P.subarray(0, n * 3));
    const C = col.array as Float32Array;
    const E = edt.array as Float32Array;
    const Z = siz.array as Float32Array;
    const K = knd.array as Float32Array;
    for (const s of this.state.nodes.values()) {
      const i = this.layout.indexOf(s.node.id);
      if (i < 0) continue;
      const hl = heatLevel(s.heat);
      const gl = Math.min(s.glow, 1.6);
      const el = editLevel(s);
      const search = s.node.kind === "search";
      const agg = s.node.aggregate === true;
      // Base lilas froide, blanchit avec la chaleur ; éclat à la couleur de l'agent.
      // Nœud vu seulement par des commandes (visites `probable`) : base atténuée.
      const b = (0.32 + 0.75 * hl) * (s.probableOnly ? 0.55 : 1);
      const gc = lin(s.glowColor, gl * 1.5);
      const ec = lin(s.editColor, el);
      C[i * 3] = (search ? 0.25 : 0.62) * b + gc[0] + ec[0] * 0.35;
      C[i * 3 + 1] = (search ? 0.75 : 0.55) * b + gc[1] + ec[1] * 0.35;
      C[i * 3 + 2] = (search ? 0.85 : 1.0) * b + gc[2] + ec[2] * 0.35;
      E[i * 3] = ec[0];
      E[i * 3 + 1] = ec[1];
      E[i * 3 + 2] = ec[2];
      // Nœud regroupé (dossier au-delà des bornes) : plus gros, dessiné en anneau.
      Z[i] = (agg ? 0.075 : 0.042) + 0.03 * hl + 0.05 * gl + 0.025 * el;
      K[i] = agg ? 2 : search ? 1 : 0;
    }
    pos.needsUpdate = col.needsUpdate = edt.needsUpdate = siz.needsUpdate = knd.needsUpdate = true;
    g.setDrawRange(0, n);
  }

  private updateLinks(): void {
    const links = this.state.links;
    const n = links.length;
    const per = LINK_SEGMENTS * 2; // sommets par lien
    if (n > this.linkCap) {
      const cap = Math.max(256, this.linkCap * 2, n);
      this.linkCap = cap;
      this.linksDirty = true; // nouveaux tampons : tout recalculer
      this.linkGeom.setAttribute("position", new THREE.BufferAttribute(new Float32Array(cap * per * 3), 3).setUsage(THREE.DynamicDrawUsage));
      this.linkGeom.setAttribute("aColor", new THREE.BufferAttribute(new Float32Array(cap * per * 3), 3).setUsage(THREE.DynamicDrawUsage));
    }
    if (n === 0) {
      this.linkGeom.setDrawRange(0, 0);
      return;
    }
    const pos = this.linkGeom.getAttribute("position") as THREE.BufferAttribute;
    const col = this.linkGeom.getAttribute("aColor") as THREE.BufferAttribute;
    const P = this.layout.positions;
    const A = pos.array as Float32Array;
    const C = col.array as Float32Array;
    const k = this.lineGain;
    const c = this.arcTmp;
    for (let j = 0; j < n; j++) {
      const l = links[j];
      const o = j * per * 3;
      const ia = this.layout.indexOf(l.source);
      const ib = this.layout.indexOf(l.target);
      if (ia < 0 || ib < 0) {
        A.fill(0, o, o + per * 3);
        C.fill(0, o, o + per * 3);
        continue;
      }
      const a = P.subarray(ia * 3, ia * 3 + 3);
      const b = P.subarray(ib * 3, ib * 3 + 3);
      const geo = this.linksDirty || j >= this.linkDrawn;
      if (geo) arcControl(a, b, c);
      const base = l.kind === "search" ? [0.02, 0.06, 0.08] : l.kind === "sequence" ? [0.03, 0.02, 0.06] : [0.04, 0.03, 0.09];
      const sa = this.state.nodes.get(l.source)!;
      const sb = this.state.nodes.get(l.target)!;
      const ga = lin(sa.glowColor, Math.min(sa.glow, 1.2) * 0.5);
      const gb = lin(sb.glowColor, Math.min(sb.glow, 1.2) * 0.5);
      // Morceaux (t0, t1) de l'arc ; couleur interpolée d'un bout à l'autre.
      for (let s = 0; s < LINK_SEGMENTS; s++) {
        for (let e = 0; e < 2; e++) {
          const t = (s + e) / LINK_SEGMENTS;
          const v = o + (s * 2 + e) * 3;
          if (geo) bezier(a, c, b, t, A, v);
          const u = 1 - t;
          C[v] = (base[0] + ga[0] * u + gb[0] * t) * k;
          C[v + 1] = (base[1] + ga[1] * u + gb[1] * t) * k;
          C[v + 2] = (base[2] + ga[2] * u + gb[2] * t) * k;
        }
      }
    }
    if (this.linksDirty || n !== this.linkDrawn) pos.needsUpdate = true;
    col.needsUpdate = true;
    this.linksDirty = false;
    this.linkDrawn = n;
    this.linkGeom.setDrawRange(0, n * per);
  }

  // ---------------------------------------------------------------- agents

  private headPosition(a: AgentState, r: Ribbon, out: THREE.Vector3): boolean {
    const pr = this.state.progress(a, this.clock);
    const to = pr.to ? this.layout.position(pr.to) : null;
    if (!to) return false;
    out.set(to[0], to[1], to[2]);
    const from = pr.from ? this.layout.position(pr.from) : null;
    if (from && pr.t < 1) {
      // Même arc que le lien entre ces deux fichiers (curve.ts).
      const c = this.arcTmp;
      arcControl(from, to, c);
      bezier(from, c, to, pr.t, this.headTmp);
      out.set(this.headTmp[0], this.headTmp[1], this.headTmp[2]);
    }
    if (!this.reduced) {
      // Petit orbite autour du point courant : l'agent « tourne » sur le fichier qu'il lit.
      const w = this.clock * 0.0042 + r.phase;
      const rad = 0.04;
      out.addScaledVector(r.u, Math.cos(w) * rad).addScaledVector(r.v, Math.sin(w) * rad);
    }
    return true;
  }

  private makeRibbon(id: string): Ribbon {
    const geom = new THREE.BufferGeometry();
    const vcount = TRAIL_SAMPLES * 2;
    geom.setAttribute("position", new THREE.BufferAttribute(new Float32Array(vcount * 3), 3).setUsage(THREE.DynamicDrawUsage));
    const side = new Float32Array(vcount);
    for (let i = 0; i < TRAIL_SAMPLES; i++) {
      side[i * 2] = -1;
      side[i * 2 + 1] = 1;
    }
    geom.setAttribute("aSide", new THREE.BufferAttribute(side, 1));
    geom.setAttribute("aAlong", new THREE.BufferAttribute(new Float32Array(vcount), 1).setUsage(THREE.DynamicDrawUsage));
    const idx: number[] = [];
    for (let i = 0; i < TRAIL_SAMPLES - 1; i++) {
      const a = i * 2;
      idx.push(a, a + 1, a + 2, a + 1, a + 3, a + 2);
    }
    geom.setIndex(idx);
    const mat = this.ribbonMat.clone();
    const mesh = new THREE.Mesh(geom, mat);
    mesh.frustumCulled = false;
    mesh.renderOrder = 5;
    this.root.add(mesh);
    const h = hashUnit(id);
    const u = new THREE.Vector3(h[0], h[1], h[2]).normalize();
    const v = new THREE.Vector3().crossVectors(u, new THREE.Vector3(0.3, 1, 0.2).normalize()).normalize();
    let label: HTMLDivElement | null = null;
    if (this.labelLayer) {
      label = document.createElement("div");
      label.className = "orb-agent-label";
      Object.assign(label.style, {
        position: "absolute",
        left: "0",
        top: "0",
        font: "11px/1.2 ui-monospace, 'Cascadia Mono', Consolas, monospace",
        color: "#efe6ff",
        textShadow: "0 0 6px rgba(0,0,0,0.9)",
        whiteSpace: "nowrap",
        padding: "1px 6px 1px 5px",
        borderRadius: "4px",
        background: "rgba(14, 7, 36, 0.55)",
        transform: "translate(10px, -140%)",
        opacity: "0",
        transition: "opacity 300ms",
      });
      this.labelLayer.appendChild(label);
    }
    return {
      mesh,
      geom,
      mat,
      pts: new Float32Array(TRAIL_SAMPLES * 3),
      times: new Float32Array(TRAIL_SAMPLES).fill(-1e9),
      head: 0,
      count: 0,
      u,
      v,
      phase: h[2] * 10,
      label,
    };
  }

  private dropRibbon(r: Ribbon): void {
    this.root.remove(r.mesh);
    r.geom.dispose();
    r.mat.dispose();
    r.label?.remove();
  }

  private updateAgents(): void {
    // Rubans retirés quand l'agent a disparu de l'état.
    for (const [id, r] of this.ribbons) {
      if (!this.state.agents.has(id)) {
        this.dropRibbon(r);
        this.ribbons.delete(id);
      }
    }
    const camLocal = this.root.worldToLocal(this.camLocal.copy(this.camera.position));
    this.placed.length = 0;
    const trailMs = this.reduced ? 300 : this.mini ? 1100 : 1500;
    const width = 0.03;
    const sp = this.sparkGeom.getAttribute("position") as THREE.BufferAttribute;
    const sc = this.sparkGeom.getAttribute("aColor") as THREE.BufferAttribute;
    const ss = this.sparkGeom.getAttribute("aSize") as THREE.BufferAttribute;
    const SP = sp.array as Float32Array;
    const SC = sc.array as Float32Array;
    const SS = ss.array as Float32Array;
    let k = 0;
    const head = this.tmp;
    for (const [id, a] of this.state.agents) {
      let r = this.ribbons.get(id);
      if (!r) {
        r = this.makeRibbon(id);
        this.ribbons.set(id, r);
      }
      const presence = this.state.presence(a, this.clock);
      const linColor = lin(a.rgb);
      (r.mat.uniforms.uColor.value as THREE.Color).setRGB(linColor[0], linColor[1], linColor[2]);
      r.mat.uniforms.uOpacity.value = presence;
      const has = this.headPosition(a, r, head);
      if (has) {
        // Échantillon de traînée (au plus un par image).
        const last = (r.head - 1 + TRAIL_SAMPLES) % TRAIL_SAMPLES;
        const dx = head.x - r.pts[last * 3];
        const dy = head.y - r.pts[last * 3 + 1];
        const dz = head.z - r.pts[last * 3 + 2];
        if (r.count === 0 || dx * dx + dy * dy + dz * dz > 1e-7) {
          r.pts[r.head * 3] = head.x;
          r.pts[r.head * 3 + 1] = head.y;
          r.pts[r.head * 3 + 2] = head.z;
          r.times[r.head] = this.clock;
          r.head = (r.head + 1) % TRAIL_SAMPLES;
          r.count = Math.min(r.count + 1, TRAIL_SAMPLES);
        } else {
          r.times[last] = this.clock;
        }
        if (k < MAX_SPARKS) {
          SP[k * 3] = head.x;
          SP[k * 3 + 1] = head.y;
          SP[k * 3 + 2] = head.z;
          const c = lin(a.rgb, 1.4 * presence);
          SC[k * 3] = c[0] + 0.3 * presence;
          SC[k * 3 + 1] = c[1] + 0.3 * presence;
          SC[k * 3 + 2] = c[2] + 0.3 * presence;
          SS[k] = 0.075 * presence;
          k++;
        }
      }
      this.buildRibbon(r, camLocal, trailMs, width);
      this.placeAgentLabel(a, r, presence);
    }
    // Étincelles des recherches.
    for (const s of this.state.sparks) {
      if (k >= MAX_SPARKS) break;
      const f = this.layout.position(s.from);
      const t = this.layout.position(s.to);
      if (!f || !t) continue;
      const u = Math.min(1, (this.clock - s.start) / 650);
      const e = u * u * (3 - 2 * u);
      SP[k * 3] = f[0] + (t[0] - f[0]) * e;
      SP[k * 3 + 1] = f[1] + (t[1] - f[1]) * e;
      SP[k * 3 + 2] = f[2] + (t[2] - f[2]) * e;
      const c = lin(s.rgb, 1.2 * (1 - u * 0.5));
      SC[k * 3] = c[0];
      SC[k * 3 + 1] = c[1];
      SC[k * 3 + 2] = c[2];
      SS[k] = 0.045;
      k++;
    }
    for (let i = k; i < MAX_SPARKS; i++) SS[i] = 0;
    sp.needsUpdate = sc.needsUpdate = ss.needsUpdate = true;
    this.sparkGeom.setDrawRange(0, Math.max(k, 1));
  }

  private buildRibbon(r: Ribbon, cam: THREE.Vector3, trailMs: number, width: number): void {
    const pos = r.geom.getAttribute("position") as THREE.BufferAttribute;
    const alo = r.geom.getAttribute("aAlong") as THREE.BufferAttribute;
    const A = pos.array as Float32Array;
    const L = alo.array as Float32Array;
    const n = r.count;
    const start = (r.head - n + TRAIL_SAMPLES) % TRAIL_SAMPLES;
    const at = (j: number) => ((start + Math.min(Math.max(j, 0), n - 1)) % TRAIL_SAMPLES) * 3;
    for (let j = 0; j < TRAIL_SAMPLES; j++) {
      const o = j * 6;
      if (j >= n) {
        // Sommets inutilisés : écrasés sur le dernier point, invisibles.
        A.fill(0, o, o + 6);
        L[j * 2] = L[j * 2 + 1] = 0;
        continue;
      }
      const p = at(j);
      const pPrev = at(j - 1);
      const pNext = at(j + 1);
      const tx = r.pts[pNext] - r.pts[pPrev];
      const ty = r.pts[pNext + 1] - r.pts[pPrev + 1];
      const tz = r.pts[pNext + 2] - r.pts[pPrev + 2];
      const vx = cam.x - r.pts[p];
      const vy = cam.y - r.pts[p + 1];
      const vz = cam.z - r.pts[p + 2];
      let sx = ty * vz - tz * vy;
      let sy = tz * vx - tx * vz;
      let sz = tx * vy - ty * vx;
      const sl = Math.hypot(sx, sy, sz) || 1;
      const age = this.clock - r.times[(start + j) % TRAIL_SAMPLES];
      const along = Math.max(0, 1 - age / trailMs);
      const w = width * (0.25 + 0.75 * along);
      sx = (sx / sl) * w;
      sy = (sy / sl) * w;
      sz = (sz / sl) * w;
      A[o] = r.pts[p] - sx;
      A[o + 1] = r.pts[p + 1] - sy;
      A[o + 2] = r.pts[p + 2] - sz;
      A[o + 3] = r.pts[p] + sx;
      A[o + 4] = r.pts[p + 1] + sy;
      A[o + 5] = r.pts[p + 2] + sz;
      L[j * 2] = L[j * 2 + 1] = along;
    }
    pos.needsUpdate = alo.needsUpdate = true;
  }

  private placeAgentLabel(a: AgentState, r: Ribbon, presence: number): void {
    if (!r.label) return;
    const id = a.to ?? a.at;
    const p = id ? this.layout.position(id) : null;
    const node = id ? this.state.nodes.get(id) : null;
    if (!p || !node) {
      r.label.style.opacity = "0";
      return;
    }
    const s = this.toScreen(p, this.tmp2);
    const text = `${a.ref.label} · ${node.node.label}`;
    if (r.label.textContent !== text) {
      r.label.textContent = text;
      r.label.style.borderLeft = `2px solid ${a.ref.color}`;
    }
    // Évitement : on descend l'étiquette tant qu'elle chevauche une précédente.
    const w = text.length * 6.8 + 16;
    let y = s.y;
    for (let k = 0; k < 8; k++) {
      const hit = this.placed.find((o) => Math.abs(o.y - y) < 17 && s.x < o.x + o.w && o.x < s.x + w);
      if (!hit) break;
      y = hit.y + 17;
    }
    this.placed.push({ x: s.x, y, w });
    r.label.style.translate = `${s.x.toFixed(1)}px ${y.toFixed(1)}px`;
    r.label.style.opacity = s.z < 1 ? String(0.85 * presence) : "0";
  }

  // ---------------------------------------------------------------- survol

  /** Coordonnées écran (px dans l'hôte) d'un point local à l'orbe ; z > 1 : derrière. */
  private toScreen(p: readonly number[], out: THREE.Vector3): THREE.Vector3 {
    out.set(p[0], p[1], p[2]).applyMatrix4(this.root.matrixWorld).project(this.camera);
    out.set((out.x * 0.5 + 0.5) * this.width, (-out.y * 0.5 + 0.5) * this.height, out.z);
    return out;
  }

  private pick(x: number, y: number): string | null {
    let best: string | null = null;
    let bestD = (this.mini ? 6 : 12) ** 2;
    let bestZ = Infinity;
    const P = this.layout.positions;
    const v = this.tmp2;
    for (const s of this.state.nodes.values()) {
      const i = this.layout.indexOf(s.node.id);
      if (i < 0) continue;
      this.toScreen([P[i * 3], P[i * 3 + 1], P[i * 3 + 2]], v);
      if (v.z > 1) continue;
      const d = (v.x - x) ** 2 + (v.y - y) ** 2;
      if (d < bestD || (d === bestD && v.z < bestZ)) {
        bestD = d;
        bestZ = v.z;
        best = s.node.id;
      }
    }
    return best;
  }

  private updateHover(): void {
    if (!this.tooltip) return;
    if (!this.opts.labels) {
      this.tooltip.style.display = "none";
      return;
    }
    this.hovered = this.pointer ? this.pick(this.pointer.x, this.pointer.y) : null;
    const s = this.hovered ? this.state.nodes.get(this.hovered) : null;
    if (!s) {
      this.tooltip.style.display = "none";
      this.renderer.domElement.style.cursor = "";
      return;
    }
    const p = this.layout.position(s.node.id)!;
    const sc = this.toScreen(p, this.tmp2);
    const visits = `${s.reads} lecture${s.reads > 1 ? "s" : ""}${s.edits ? ` · ${s.edits} modif.` : ""}`;
    const detail = s.node.kind === "search" ? "recherche" : s.node.aggregate ? `dossier regroupé · ${visits}` : visits;
    const text = `${s.node.path}  —  ${detail}`;
    if (this.tooltip.textContent !== text) this.tooltip.textContent = text;
    this.tooltip.style.display = "block";
    this.tooltip.style.left = `${sc.x}px`;
    this.tooltip.style.top = `${sc.y}px`;
    this.renderer.domElement.style.cursor = this.opts.onNodeClick ? "pointer" : "";
  }

  private localPoint(e: PointerEvent): { x: number; y: number } {
    const r = this.renderer.domElement.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  }

  private onPointerMove = (e: PointerEvent): void => {
    this.pointer = this.localPoint(e);
    this.wake();
  };

  private onPointerLeave = (): void => {
    this.pointer = null;
    this.wake();
  };

  private onPointerDown = (e: PointerEvent): void => {
    this.downAt = this.localPoint(e);
  };

  private onPointerUp = (e: PointerEvent): void => {
    const p = this.localPoint(e);
    const d = this.downAt;
    this.downAt = null;
    if (!d || Math.hypot(p.x - d.x, p.y - d.y) > 4 || !this.opts.onNodeClick) return;
    const id = this.pick(p.x, p.y);
    const s = id ? this.state.nodes.get(id) : null;
    if (s) this.opts.onNodeClick(s.node);
  };
}

/** Fond nuit violette en dégradé radial (dessiné localement, aucune ressource réseau). */
function makeBackground(mini: boolean): THREE.CanvasTexture {
  const c = document.createElement("canvas");
  c.width = c.height = mini ? 128 : 512;
  const g = c.getContext("2d")!;
  const s = c.width;
  const grad = g.createRadialGradient(s * 0.5, s * 0.48, 0, s * 0.5, s * 0.5, s * 0.75);
  grad.addColorStop(0, "#2a1a63");
  grad.addColorStop(0.45, "#1d1148");
  grad.addColorStop(1, "#0c0722");
  g.fillStyle = grad;
  g.fillRect(0, 0, s, s);
  const t = new THREE.CanvasTexture(c);
  t.colorSpace = THREE.SRGBColorSpace;
  return t;
}
