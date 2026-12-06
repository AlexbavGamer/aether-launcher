import { Megaphone } from "lucide-react";

/**
 * Hero banner. The sunset landscape is original SVG art drawn for
 * this launcher (sun, layered mountains, lake with reflections,
 * blocky trees) in the mockup's palette — not the Minecraft
 * screenshot from the mockup, which is third-party art and is
 * not in the repository. The left side is kept clear (water +
 * legibility scrim) so the title and the button never sit on
 * top of trees or mountains.
 */
export function Hero() {
  return (
    <section className="hero" aria-label="Bem-vindo de volta">
      <svg
        className="hero-art"
        viewBox="0 0 1200 220"
        preserveAspectRatio="xMidYMid slice"
        aria-hidden="true"
      >
        <defs>
          <linearGradient id="hero-sky" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="#1e1b4b" />
            <stop offset="38%" stopColor="#6d28d9" />
            <stop offset="62%" stopColor="#c2410c" />
            <stop offset="78%" stopColor="#f97316" />
            <stop offset="100%" stopColor="#fbbf24" />
          </linearGradient>
          <radialGradient id="hero-glow" cx="0.5" cy="0.5" r="0.5">
            <stop offset="0%" stopColor="#fde68a" stopOpacity="0.9" />
            <stop offset="45%" stopColor="#fbbf24" stopOpacity="0.35" />
            <stop offset="100%" stopColor="#fbbf24" stopOpacity="0" />
          </radialGradient>
          <linearGradient id="hero-water" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="#7c2d12" />
            <stop offset="18%" stopColor="#451a03" />
            <stop offset="100%" stopColor="#0f172a" />
          </linearGradient>
          <linearGradient id="hero-scrim" x1="0" y1="0" x2="1" y2="0">
            <stop offset="0%" stopColor="#0d0d14" stopOpacity="0.55" />
            <stop offset="45%" stopColor="#0d0d14" stopOpacity="0.28" />
            <stop offset="100%" stopColor="#0d0d14" stopOpacity="0" />
          </linearGradient>
        </defs>

        {/* sky */}
        <rect x="0" y="0" width="1200" height="152" fill="url(#hero-sky)" />
        {/* sun + glow — right side, as in the mockup, partly
            behind the right-hand trees */}
        <circle cx="1090" cy="66" r="86" fill="url(#hero-glow)" />
        <circle cx="1090" cy="66" r="30" fill="#fef3c7" />
        <circle cx="1090" cy="66" r="22" fill="#fde68a" />
        {/* soft clouds */}
        <g fill="#fde68a" opacity="0.16">
          <ellipse cx="180" cy="42" rx="72" ry="10" />
          <ellipse cx="240" cy="56" rx="52" ry="8" />
          <ellipse cx="620" cy="30" rx="60" ry="9" />
          <ellipse cx="1080" cy="34" rx="66" ry="9" />
        </g>
        <g fill="#fff7ed" opacity="0.12">
          <ellipse cx="420" cy="66" rx="56" ry="8" />
          <ellipse cx="1020" cy="86" rx="48" ry="7" />
        </g>

        {/* far mountains */}
        <path d="M0 152 L150 84 L260 152 Z" fill="#4c1d95" opacity="0.75" />
        <path d="M180 152 L360 62 L540 152 Z" fill="#3b0764" opacity="0.8" />
        <path d="M470 152 L700 74 L920 152 Z" fill="#312e81" opacity="0.85" />
        <path d="M830 152 L1010 66 L1200 152 Z" fill="#4c1d95" opacity="0.75" />
        {/* near ridge */}
        <path
          d="M0 152 L120 108 L240 152 L420 96 L600 152 L760 104 L940 152 L1080 110 L1200 152 V152 Z"
          fill="#1e1b4b"
        />
        {/* ridge trees (small, distant silhouettes) */}
        <g fill="#14532d">
          <polygon points="300,152 312,120 324,152" />
          <polygon points="660,152 670,124 680,152" />
          <polygon points="980,152 990,126 1000,152" />
        </g>

        {/* lake with the sun's reflection */}
        <rect x="0" y="152" width="1200" height="68" fill="url(#hero-water)" />
        <g fill="#fbbf24" opacity="0.5">
          <rect x="1062" y="156" width="56" height="4" rx="2" />
          <rect x="1050" y="168" width="80" height="3" rx="2" opacity="0.7" />
          <rect x="1068" y="180" width="44" height="3" rx="2" opacity="0.55" />
          <rect x="1056" y="194" width="68" height="3" rx="2" opacity="0.4" />
        </g>
        <g fill="#fde68a" opacity="0.28">
          <rect x="120" y="164" width="90" height="2" rx="1" />
          <rect x="420" y="178" width="120" height="2" rx="1" />
          <rect x="1040" y="166" width="100" height="2" rx="1" />
          <rect x="240" y="198" width="110" height="2" rx="1" />
          <rect x="700" y="204" width="90" height="2" rx="1" />
        </g>
        {/* shore line */}
        <rect x="0" y="152" width="1200" height="3" fill="#fbbf24" opacity="0.35" />

        {/* blocky oak trees, right side and mid-ground — the
            title/button area on the left stays clear */}
        <g>
          <rect x="1050" y="118" width="12" height="34" fill="#4a2f18" />
          <rect x="1036" y="96" width="42" height="24" fill="#166534" />
          <rect x="1042" y="80" width="30" height="18" fill="#15803d" />
          <rect x="1042" y="80" width="30" height="6" fill="#4ade80" opacity="0.55" />
        </g>
        <g>
          <rect x="1145" y="126" width="11" height="26" fill="#4a2f18" />
          <rect x="1132" y="106" width="36" height="20" fill="#14532d" />
          <rect x="1137" y="92" width="26" height="15" fill="#166534" />
        </g>
        <g>
          <rect x="635" y="128" width="11" height="24" fill="#4a2f18" />
          <rect x="622" y="108" width="36" height="20" fill="#166534" />
          <rect x="627" y="94" width="26" height="15" fill="#15803d" />
          <rect x="627" y="94" width="26" height="5" fill="#4ade80" opacity="0.5" />
        </g>
        <g>
          <rect x="715" y="134" width="10" height="18" fill="#4a2f18" />
          <rect x="704" y="116" width="30" height="18" fill="#14532d" />
          <rect x="709" y="104" width="20" height="13" fill="#166534" />
        </g>
        {/* legibility scrim over the left (text) area */}
        <rect x="0" y="0" width="640" height="220" fill="url(#hero-scrim)" />
      </svg>
      <h1>Bem-vindo de volta!</h1>
      <p>Pronto para uma nova aventura?</p>
      <button
        type="button"
        className="btn btn-primary"
        disabled
        title="Em breve: novidades do launcher por aqui"
      >
        <Megaphone size={16} /> Ver novidades
      </button>
      <p className="hero-note">Em breve: novidades do launcher por aqui.</p>
    </section>
  );
}
