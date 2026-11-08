import { useEffect, useRef } from 'react';

/**
 * Шёлк: слои переливающейся ткани плывут по экрану (умеренный темп),
 * редкие звёзды дышат под ними, курсор/гироскоп даёт лёгкий параллакс.
 * Один rAF-цикл, пауза при скрытой вкладке, статичный кадр при reduced-motion.
 */

interface Layer {
  color: [number, number, number];
  base: number; amp: number; freq: number; speed: number; alpha: number; depth: number;
}

const LAYERS: Layer[] = [
  { color: [139, 92, 246], base: 0.20, amp: 0.09, freq: 0.0042, speed: 0.22, alpha: 0.30, depth: 0.4 },
  { color: [168, 85, 247], base: 0.36, amp: 0.11, freq: 0.0035, speed: 0.17, alpha: 0.26, depth: 0.6 },
  { color: [236, 72, 153], base: 0.53, amp: 0.10, freq: 0.0048, speed: 0.24, alpha: 0.22, depth: 0.8 },
  { color: [99, 102, 241], base: 0.70, amp: 0.09, freq: 0.0038, speed: 0.15, alpha: 0.24, depth: 1.0 },
  { color: [217, 70, 239], base: 0.86, amp: 0.10, freq: 0.0052, speed: 0.19, alpha: 0.18, depth: 1.2 },
];

interface Star { x: number; y: number; r: number; phase: number; speed: number }

export function SilkBackground() {
  const ref = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = ref.current!;
    const ctx = canvas.getContext('2d')!;
    const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    const dpr = Math.min(window.devicePixelRatio || 1, 1.75);

    let w = 0;
    let h = 0;
    let stars: Star[] = [];
    let raf = 0;
    let tx = 0, ty = 0, px = 0, py = 0;

    const resize = () => {
      w = window.innerWidth;
      h = window.innerHeight;
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
      canvas.style.width = `${w}px`;
      canvas.style.height = `${h}px`;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      const count = Math.min(110, Math.round((w * h) / 12000));
      stars = Array.from({ length: count }, () => ({
        x: Math.random(), y: Math.random(),
        r: 0.4 + Math.random() * 1.1,
        phase: Math.random() * Math.PI * 2,
        speed: 0.4 + Math.random() * 1.2,
      }));
    };

    const onPointer = (e: PointerEvent) => {
      tx = (e.clientX / w - 0.5) * 2;
      ty = (e.clientY / h - 0.5) * 2;
    };
    const onTilt = (e: DeviceOrientationEvent) => {
      if (e.gamma == null || e.beta == null) return;
      tx = Math.max(-1, Math.min(1, e.gamma / 28));
      ty = Math.max(-1, Math.min(1, (e.beta - 45) / 30));
    };

    const waveY = (l: Layer, x: number, t: number) =>
      h * l.base +
      Math.sin(x * l.freq + t * l.speed + l.depth * 2.1) * h * l.amp +
      Math.sin(x * l.freq * 2.3 - t * l.speed * 0.7 + l.depth) * h * l.amp * 0.42 -
      py * 18 * l.depth;

    const draw = (t: number) => {
      const base = ctx.createLinearGradient(0, 0, 0, h);
      base.addColorStop(0, '#0a0618');
      base.addColorStop(0.55, '#070312');
      base.addColorStop(1, '#0d0518');
      ctx.fillStyle = base;
      ctx.fillRect(0, 0, w, h);

      for (const s of stars) {
        ctx.globalAlpha = 0.12 + 0.3 * Math.abs(Math.sin(t * s.speed + s.phase));
        ctx.fillStyle = '#e9d5ff';
        ctx.beginPath();
        ctx.arc(s.x * w - px * 10, s.y * h, s.r, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.globalAlpha = 1;

      ctx.globalCompositeOperation = 'screen';
      for (const l of LAYERS) {
        const [r, g, b] = l.color;
        const xOff = -px * 26 * l.depth;
        const crest = h * l.base - py * 18 * l.depth;
        const breathe = 0.85 + 0.15 * Math.sin(t * 0.12 + l.depth * 1.7);

        ctx.beginPath();
        ctx.moveTo(-40, h + 40);
        for (let x = -40; x <= w + 40; x += 7) {
          ctx.lineTo(x, waveY(l, x + xOff, t));
        }
        ctx.lineTo(w + 40, h + 40);
        ctx.closePath();

        const grad = ctx.createLinearGradient(0, crest - h * l.amp * 1.7, 0, crest + h * l.amp * 2.4);
        grad.addColorStop(0, `rgba(${r},${g},${b},0)`);
        grad.addColorStop(0.42, `rgba(${r},${g},${b},${l.alpha * breathe})`);
        grad.addColorStop(1, `rgba(${r},${g},${b},0)`);
        ctx.fillStyle = grad;
        ctx.fill();

        // гребень волны ловит свет — шёлковый блик
        ctx.beginPath();
        for (let x = -40; x <= w + 40; x += 7) {
          const y = waveY(l, x + xOff, t);
          if (x === -40) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
        }
        ctx.strokeStyle = `rgba(${Math.min(255, r + 70)},${Math.min(255, g + 70)},${Math.min(255, b + 40)},${0.10 * breathe})`;
        ctx.lineWidth = 1.4;
        ctx.stroke();
      }
      ctx.globalCompositeOperation = 'source-over';
    };

    const frame = (now: number) => {
      px += (tx - px) * 0.04;
      py += (ty - py) * 0.04;
      draw(now / 1000);
      raf = requestAnimationFrame(frame);
    };
    const start = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(frame);
    };
    const onVis = () => (document.hidden ? cancelAnimationFrame(raf) : start());

    resize();
    if (reduced) {
      draw(0);
    } else {
      start();
      window.addEventListener('pointermove', onPointer, { passive: true });
      window.addEventListener('deviceorientation', onTilt, { passive: true });
      document.addEventListener('visibilitychange', onVis);
    }
    window.addEventListener('resize', resize);

    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener('resize', resize);
      window.removeEventListener('pointermove', onPointer);
      window.removeEventListener('deviceorientation', onTilt);
      document.removeEventListener('visibilitychange', onVis);
    };
  }, []);

  return (
    <div className="pointer-events-none fixed inset-0 z-0" aria-hidden="true">
      <canvas ref={ref} className="block" />
      <div
        className="absolute inset-0"
        style={{
          background:
            'radial-gradient(ellipse 120% 90% at 50% 42%, transparent 55%, rgba(4,2,10,0.55) 100%)',
        }}
      />
    </div>
  );
}