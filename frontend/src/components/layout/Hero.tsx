import { Megaphone } from "lucide-react";

/**
 * Hero banner. The sunset landscape is original SVG art drawn for
 * this launcher (sun, mountains, water, blocky trees) in the
 * mockup's palette — not the Minecraft screenshot from the mockup,
 * which is third-party art and is not in the repository.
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
        <circle cx="880" cy="62" r="30" fill="#fde68a" />
        <circle cx="880" cy="62" r="46" fill="#fde68a" opacity="0.25" />
        <path d="M0 150 L220 70 L420 150 Z" fill="#312e81" opacity="0.85" />
        <path d="M300 150 L560 55 L820 150 Z" fill="#1e1b4b" opacity="0.9" />
        <path d="M720 150 L980 80 L1200 150 Z" fill="#312e81" opacity="0.85" />
        <rect x="0" y="150" width="1200" height="70" fill="#0f172a" opacity="0.55" />
        <rect x="0" y="150" width="1200" height="4" fill="#fbbf24" opacity="0.5" />
        {/* blocky pine trees, kept low and away from the title */}
        <g fill="#14532d">
          <polygon points="1050,150 1075,96 1100,150" />
          <rect x="1070" y="148" width="10" height="12" fill="#3f2d20" />
          <polygon points="1140,150 1160,108 1180,150" />
          <rect x="1156" y="148" width="8" height="12" fill="#3f2d20" />
        </g>
        <g fill="#166534">
          <polygon points="90,150 112,104 134,150" />
          <rect x="108" y="148" width="8" height="12" fill="#3f2d20" />
        </g>
      </svg>
      <h1>Bem-vindo de volta!</h1>
      <p>Pronto para uma nova aventura?</p>
      <button type="button" className="btn btn-primary" disabled>
        <Megaphone size={16} /> Ver novidades
      </button>
      <p style={{ fontSize: 12, color: "rgba(255,255,255,0.75)" }}>
        Novidades chegam com as próximas fases — por enquanto, suas
        instâncias estão abaixo.
      </p>
    </section>
  );
}
