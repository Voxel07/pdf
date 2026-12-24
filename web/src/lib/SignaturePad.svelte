<script lang="ts">
  import { modal } from './modal';
  let { title = 'Sign here', onsave, oncancel }: { title?: string; onsave: (dataUrl: string) => void; oncancel: () => void } = $props();

  let canvas: HTMLCanvasElement;
  let ctx: CanvasRenderingContext2D;
  let empty = $state(true);
  let drawing = false;
  let cssWidth = 0;
  let cssHeight = 0;
  let last: { x: number; y: number; t: number } | null = null;
  let lastMid: { x: number; y: number } | null = null;
  let lineW = 2.5;
  type Point = { x: number; y: number };
  type Segment = { from: Point; control: Point; to: Point; width: number };
  type Stroke = { start: Point; segments: Segment[] };
  const strokes: Stroke[] = [];

  function drawSegment(segment: Segment) {
    ctx.lineWidth = segment.width * Math.min(cssWidth, cssHeight);
    ctx.beginPath();
    ctx.moveTo(segment.from.x * cssWidth, segment.from.y * cssHeight);
    ctx.quadraticCurveTo(segment.control.x * cssWidth, segment.control.y * cssHeight, segment.to.x * cssWidth, segment.to.y * cssHeight);
    ctx.stroke();
  }

  function drawDot(point: Point) {
    ctx.beginPath();
    ctx.arc(point.x * cssWidth, point.y * cssHeight, 0.007 * Math.min(cssWidth, cssHeight), 0, Math.PI * 2);
    ctx.fill();
  }

  function normalized(point: Point): Point {
    return { x: point.x / cssWidth, y: point.y / cssHeight };
  }

  function replay() {
    ctx.clearRect(0, 0, cssWidth, cssHeight);
    if (cssWidth > 0 && cssHeight > 0) {
      for (const stroke of strokes) {
        drawDot(stroke.start);
        for (const segment of stroke.segments) drawSegment(segment);
      }
    }
    empty = !cssWidth || !cssHeight || strokes.length === 0;
  }

  $effect(() => {
    const resize = () => {
      up();
      const rect = canvas.getBoundingClientRect();
      cssWidth = rect.width;
      cssHeight = rect.height;
      const dpr = Math.min(3, Math.max(window.devicePixelRatio || 1, 2));
      canvas.width = Math.round(cssWidth * dpr);
      canvas.height = Math.round(cssHeight * dpr);
      ctx = canvas.getContext('2d')!;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.lineCap = 'round';
      ctx.lineJoin = 'round';
      ctx.strokeStyle = ctx.fillStyle = '#14215a';
      replay();
    };
    const observer = new ResizeObserver(resize);
    observer.observe(canvas);
    resize();
    return () => observer.disconnect();
  });

  function pos(e: PointerEvent) {
    const r = canvas.getBoundingClientRect();
    return { x: Math.max(0, Math.min(r.width, e.clientX - r.left)), y: Math.max(0, Math.min(r.height, e.clientY - r.top)), t: performance.now() };
  }

  function down(e: PointerEvent) {
    if (drawing || !cssWidth || !cssHeight || e.button !== 0) return;
    e.preventDefault();
    canvas.setPointerCapture(e.pointerId);
    drawing = true;
    last = pos(e);
    lastMid = { x: last.x, y: last.y };
    lineW = 2.6;
    strokes.push({ start: normalized(last), segments: [] });
    drawDot(normalized(last));
    empty = false;
  }

  function move(e: PointerEvent) {
    if (!drawing || !last) return;
    const coalesced = e.getCoalescedEvents?.();
    const events = coalesced?.length ? coalesced : [e];
    for (const ev of events) {
      const p = pos(ev);
      const dist = Math.hypot(p.x - last.x, p.y - last.y);
      if (dist < 0.8) continue;
      const v = dist / Math.max(p.t - last.t, 1);
      const pressure = ev.pointerType === 'pen' && ev.pressure > 0 ? ev.pressure : 0.5;
      const target = Math.max(1.2, Math.min(3.6, 3.6 - v * 1.1)) * (0.6 + pressure * 0.8);
      lineW = lineW * 0.7 + target * 0.3;
      const mid = { x: (last.x + p.x) / 2, y: (last.y + p.y) / 2 };
      const segment = { from: normalized(lastMid!), control: normalized(last), to: normalized(mid), width: lineW / Math.min(cssWidth, cssHeight) };
      strokes[strokes.length - 1].segments.push(segment);
      drawSegment(segment);
      lastMid = mid;
      last = p;
    }
  }

  function up() {
    drawing = false;
    last = null;
  }

  function clear() {
    up();
    strokes.length = 0;
    replay();
  }

  function undo() {
    up();
    strokes.pop();
    replay();
  }

  /** Exports the drawing trimmed to its bounding box. */
  function save() {
    const { width, height } = canvas;
    const data = ctx.getImageData(0, 0, width, height).data;
    let minX = width, minY = height, maxX = -1, maxY = -1;
    for (let y = 0; y < height; y++) {
      for (let x = 0; x < width; x++) {
        if (data[(y * width + x) * 4 + 3] > 8) {
          if (x < minX) minX = x;
          if (x > maxX) maxX = x;
          if (y < minY) minY = y;
          if (y > maxY) maxY = y;
        }
      }
    }
    if (maxX < 0) { empty = true; return; }
    const pad = 6;
    minX = Math.max(0, minX - pad); minY = Math.max(0, minY - pad);
    maxX = Math.min(width - 1, maxX + pad); maxY = Math.min(height - 1, maxY + pad);
    const w = maxX - minX + 1, h = maxY - minY + 1;
    const scale = Math.min(1, 900 / w);
    const out = document.createElement('canvas');
    out.width = Math.round(w * scale);
    out.height = Math.round(h * scale);
    out.getContext('2d')!.drawImage(canvas, minX, minY, w, h, 0, 0, out.width, out.height);
    onsave(out.toDataURL('image/png'));
  }
</script>

<dialog class="modal" {@attach modal(() => oncancel())} aria-label={title}>
    <div class="row">
      <h3 class="grow" style="margin:0">{title}</h3>
      <button class="ghost small" onclick={oncancel} aria-label="Close">✕</button>
    </div>
    <p class="muted small">Draw your signature with your finger, pen or mouse.</p>
    <div class="pad">
      <canvas
        bind:this={canvas}
        onpointerdown={down}
        onpointermove={move}
        onpointerup={up}
        onpointercancel={up}
        onlostpointercapture={up}
        aria-label="Draw your signature"
      ></canvas>
      <div class="line"></div>
      {#if empty}<div class="hint">Sign here</div>{/if}
    </div>
    <div class="row" style="margin-top:12px">
      <button onclick={undo} disabled={empty}>Undo</button>
      <button onclick={clear} disabled={empty}>Clear</button>
      <span class="spacer"></span>
      <button onclick={oncancel}>Cancel</button>
      <button class="primary" onclick={save} disabled={empty}>Apply signature</button>
    </div>
</dialog>

<style>
  .pad { position: relative; border: 1px dashed #b8c0cf; border-radius: 10px; background: #fcfcfd; }
  canvas { display: block; width: 100%; height: min(240px, 45vw, 42dvh); touch-action: none; cursor: crosshair; }
  .line { position: absolute; left: 6%; right: 6%; bottom: 26%; border-bottom: 1px solid #c7cdd8; pointer-events: none; }
  .hint { position: absolute; left: 7%; bottom: 28%; color: #b0b7c5; pointer-events: none; font-size: 0.9rem; }
</style>
