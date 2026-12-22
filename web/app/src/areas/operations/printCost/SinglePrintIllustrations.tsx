import type { IdeaPreset } from "./printMaterials";

function MiniCostReceipt() {
  return (
    <>
      <rect x="176" y="14.5" width="92" height="118" rx="8" fill="#111315" />
      <rect x="176" y="12" width="92" height="118" rx="8" fill="#FFFFFF" stroke="#111315" strokeWidth="2" />
      <text x="186" y="42" fontFamily="-apple-system, BlinkMacSystemFont, sans-serif" fontSize="22" fontWeight="800" fill="#111315">$</text>
      <rect x="203" y="27" width="38" height="12" rx="3" fill="#DDD5C5" />
      <rect x="186" y="51" width="72" height="9" rx="3" fill="#D9481E" stroke="#111315" strokeWidth="1.4" />
      <rect x="244" y="51.7" width="13.3" height="7.6" rx="1.6" fill="#52616B" />
      <line x1="243.5" y1="51.7" x2="243.5" y2="59.3" stroke="#FFFFFF" strokeWidth="1.4" />
      <line x1="186" y1="71" x2="258" y2="71" stroke="#E4DCCB" strokeWidth="1.2" />
      <circle cx="204" cy="98" r="16.5" fill="#EFE8D8" stroke="#111315" strokeWidth="1.4" />
      <circle cx="204" cy="98" r="11" fill="none" stroke="#DCD4C2" strokeWidth="5.6" />
      <circle cx="204" cy="98" r="11" fill="none" stroke="#D9481E" strokeWidth="5.6" strokeDasharray="16 70" transform="rotate(-90 204 98)" />
      <circle cx="204" cy="98" r="7.2" fill="#FBF9F4" stroke="#111315" strokeWidth="1.3" />
      <rect x="226" y="91" width="31" height="5" rx="2.5" fill="#111315" opacity="0.72" />
      <rect x="226" y="101" width="23" height="4" rx="2" fill="#C4BBA7" />
    </>
  );
}

export function DoorFileThumb() {
  return (
    <svg viewBox="0 0 280 144" fill="none">
      <rect x="12" y="12" width="152" height="120" rx="9" fill="#FFFFFF" stroke="#111315" strokeWidth="2" strokeDasharray="6 4.5" />
      <path d="M88 26V52M88 52L79 43M88 52L97 43" stroke="#D9481E" strokeWidth="3.2" strokeLinecap="round" strokeLinejoin="round" />
      <path d="M48 75L88 91L128 75L88 59L48 75Z" fill="#F2EDE1" stroke="#111315" strokeWidth="1.8" strokeLinejoin="round" />
      <path d="M74 68L88 62.5L102 68L88 73.5L74 68Z" fill="#FFFFFF" stroke="#111315" strokeWidth="1.5" strokeLinejoin="round" />
      <path d="M74 68V76L88 81.5V73.5L74 68Z" fill="#E7DFCE" stroke="#111315" strokeWidth="1.5" strokeLinejoin="round" />
      <path d="M102 68V76L88 81.5V73.5L102 68Z" fill="#DAD2C2" stroke="#111315" strokeWidth="1.5" strokeLinejoin="round" />
      <rect x="48" y="101" width="80" height="20" rx="10" fill="#111315" />
      <text x="88" y="114.5" textAnchor="middle" fontFamily="ui-monospace, SF Mono, Menlo, monospace" fontSize="9.8" fontWeight="800" letterSpacing="-0.02em" fill="#FBF9F4">.3mf / .stl</text>
      <MiniCostReceipt />
    </svg>
  );
}

export function DoorSlicerThumb() {
  return (
    <svg viewBox="0 0 280 144" fill="none">
      <rect x="12" y="12" width="150" height="66" rx="8" fill="#FFFFFF" stroke="#111315" strokeWidth="2" />
      <rect x="21" y="21" width="42" height="4" rx="2" fill="#111315" opacity="0.65" />
      <rect x="103" y="21" width="30" height="4" rx="2" fill="#111315" opacity="0.65" />
      <rect x="21" y="31" width="74" height="35" rx="6" fill="#FCECE7" stroke="#D9481E" strokeWidth="2.2" />
      <rect x="31" y="40" width="2.2" height="17" rx="1" fill="#D9481E" />
      <rect x="38" y="43" width="24" height="11" rx="3" fill="#D9481E" opacity="0.22" />
      <text x="86" y="54" textAnchor="end" fontFamily="-apple-system, BlinkMacSystemFont, sans-serif" fontSize="15" fontWeight="800" fill="#A63110">g</text>
      <rect x="103" y="31" width="50" height="35" rx="6" fill="#FBF9F4" stroke="#111315" strokeWidth="1.8" />
      <rect x="111" y="44" width="15" height="9" rx="2.5" fill="#D5CCB9" />
      <text x="145" y="54" textAnchor="end" fontFamily="-apple-system, BlinkMacSystemFont, sans-serif" fontSize="14" fontWeight="800" fill="#434B52">h</text>
      <path d="M166 40L172 45L166 50" stroke="#D9481E" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" />
      <rect x="12" y="86" width="150" height="46" rx="8" fill="#EFE8D8" stroke="#C8BFA9" strokeWidth="1.5" />
      <rect x="21" y="94" width="56" height="30" rx="4" fill="#FFFFFF" stroke="#434B52" strokeWidth="1.3" />
      <path d="M21 98C21 95.79 22.79 94 25 94H73C75.21 94 77 95.79 77 98V100H21V98Z" fill="#1F2428" />
      <rect x="52" y="109" width="21" height="11" rx="2" fill="#FCECE7" stroke="#D9481E" strokeWidth="1.2" strokeDasharray="2.5 1.5" />
      <path d="M79 114H87M84.5 111.5L87.5 114L84.5 116.5" stroke="#D9481E" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
      <rect x="91" y="94" width="62" height="30" rx="4" fill="#FFFFFF" stroke="#111315" strokeWidth="1.4" />
      <path d="M91 98C91 95.79 92.79 94 95 94H149C151.21 94 153 95.79 153 98V100H91V98Z" fill="#111315" />
      <rect x="96" y="104" width="52" height="6.5" rx="2" fill="#FCECE7" stroke="#D9481E" strokeWidth="1" />
      <rect x="96" y="114" width="52" height="6.5" rx="2" fill="#FCECE7" stroke="#D9481E" strokeWidth="1" />
      <MiniCostReceipt />
    </svg>
  );
}

export function DoorIdeaThumb() {
  return (
    <svg viewBox="0 0 280 144" fill="none">
      <rect x="12" y="12" width="46" height="42" rx="6" fill="#FFFFFF" stroke="#C8BFA9" strokeWidth="1.4" />
      <circle cx="25" cy="29" r="3.8" stroke="#434B52" strokeWidth="1.4" />
      <rect x="28.5" y="24" width="16" height="10" rx="3" fill="#F2EDE1" stroke="#434B52" strokeWidth="1.4" />
      <rect x="21" y="42" width="22" height="3.5" rx="1.75" fill="#C8BFA9" />

      <rect x="64" y="14" width="48" height="42" rx="6" fill="#111315" />
      <rect x="64" y="12" width="48" height="42" rx="6" fill="#FCECE7" stroke="#111315" strokeWidth="2" />
      <path d="M77 36H96V33H84L90 19L86.5 18L78.5 34L77 36Z" fill="#F9D2C4" stroke="#111315" strokeWidth="1.5" strokeLinejoin="round" />
      <path d="M92 33V28H96V36H92" fill="#FFFFFF" stroke="#111315" strokeWidth="1.4" strokeLinejoin="round" />
      <rect x="74" y="42" width="28" height="3.8" rx="1.9" fill="#D9481E" />

      <rect x="118" y="12" width="46" height="42" rx="6" fill="#FFFFFF" stroke="#C8BFA9" strokeWidth="1.4" />
      <path d="M132 20H150L148 36H134L132 20Z" fill="#F2EDE1" stroke="#434B52" strokeWidth="1.4" strokeLinejoin="round" />
      <ellipse cx="141" cy="20" rx="9" ry="2.2" fill="#FFFFFF" stroke="#434B52" strokeWidth="1.3" />
      <rect x="129" y="42" width="24" height="3.5" rx="1.75" fill="#C8BFA9" />

      <rect x="12" y="60" width="73" height="32" rx="6" fill="#FFFFFF" stroke="#C8BFA9" strokeWidth="1.4" />
      <path d="M21 72L32 67L43 72L32 77L21 72Z" fill="#FFFFFF" stroke="#434B52" strokeWidth="1.3" strokeLinejoin="round" />
      <path d="M21 72V81L32 86V77L21 72Z" fill="#F2EDE1" stroke="#434B52" strokeWidth="1.3" strokeLinejoin="round" />
      <path d="M43 72V81L32 86V77L43 72Z" fill="#E7DFCE" stroke="#434B52" strokeWidth="1.3" strokeLinejoin="round" />
      <rect x="49" y="71" width="27" height="4.2" rx="2" fill="#434B52" opacity="0.6" />
      <rect x="49" y="79" width="20" height="3.2" rx="1.6" fill="#C8BFA9" />

      <rect x="91" y="60" width="73" height="32" rx="6" fill="#FFFFFF" stroke="#C8BFA9" strokeWidth="1.4" />
      <path d="M101 77C101 69 105.5 65 112 65C117.5 65 120.5 68.5 121 75L120 81L115.5 85H106L102 81L101 77Z" fill="#F2EDE1" stroke="#434B52" strokeWidth="1.4" strokeLinejoin="round" />
      <path d="M111 73H121V77.5H111C109.5 77.5 108.8 76.5 108.8 75.2C108.8 74 109.5 73 111 73Z" fill="#434B52" />
      <rect x="128" y="71" width="27" height="4.2" rx="2" fill="#434B52" opacity="0.6" />
      <rect x="128" y="79" width="20" height="3.2" rx="1.6" fill="#C8BFA9" />

      <rect x="12" y="98" width="152" height="34" rx="7" fill="#FFFFFF" stroke="#111315" strokeWidth="1.6" />
      <line x1="88" y1="107" x2="88" y2="123" stroke="#BFB5A2" strokeWidth="1.5" />
      <rect x="24" y="112" width="128" height="6" rx="3" fill="#E7DFCE" stroke="#111315" strokeWidth="1.3" />
      <circle cx="88" cy="115" r="6.8" fill="#D9481E" stroke="#111315" strokeWidth="1.8" />
      <MiniCostReceipt />
    </svg>
  );
}

export function DropzonePlateIcon() {
  return (
    <svg viewBox="0 0 68 56" fill="none">
      <path d="M8 40L34 50L60 40L34 30L8 40Z" fill="#F2EDE1" stroke="#111315" strokeWidth="2.2" strokeLinejoin="round" />
      <path d="M34 8V34M34 34L25 25M34 34L43 25" stroke="#D9481E" strokeWidth="3" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

export function SlicerCheatSvg() {
  return (
    <svg viewBox="0 0 460 168" fill="none" role="img" aria-label="Simplified slicer screenshot showing bottom-right summary box highlighting 127 g total filament and 5 h 20 m print time">
      <rect x="4" y="6" width="208" height="156" rx="8" fill="#FBF9F4" stroke="#111315" strokeWidth="1.8" />
      <path d="M4 14C4 9.58 7.58 6 12 6H204C208.42 6 212 9.58 212 14V26H4V14Z" fill="#1F2428" />
      <circle cx="16" cy="16" r="3" fill="#D9481E" />
      <circle cx="26" cy="16" r="3" fill="#B87408" />
      <circle cx="36" cy="16" r="3" fill="#0E5A52" />
      <rect x="144" y="10" width="60" height="12" rx="6" fill="#0E5A52" />
      <text x="174" y="19" textAnchor="middle" fontFamily="-apple-system, BlinkMacSystemFont, sans-serif" fontSize="8.5" fontWeight="700" fill="#FFFFFF">Slice plate</text>

      <path d="M32 96L104 124L176 96L104 68L32 96Z" fill="#F2EDE1" stroke="#BFB5A2" strokeWidth="1.5" />
      <path d="M56 105L128 77M80 114L152 86M56 87L128 115M80 78L152 106" stroke="#DAD2C2" strokeWidth="1" />
      <path d="M84 89L104 81L124 89L104 97L84 89Z" fill="#D9481E" stroke="#111315" strokeWidth="1.4" strokeLinejoin="round" />
      <path d="M84 89V100L104 108V97L84 89Z" fill="#A63110" stroke="#111315" strokeWidth="1.4" strokeLinejoin="round" />
      <path d="M124 89V100L104 108V97L124 89Z" fill="#D9481E" stroke="#111315" strokeWidth="1.4" strokeLinejoin="round" />

      <rect x="134" y="114" width="70" height="40" rx="5" fill="#FCECE7" stroke="#D9481E" strokeWidth="2" strokeDasharray="4 2.5" />
      <rect x="142" y="123" width="38" height="6" rx="2" fill="#D9481E" />
      <rect x="142" y="135" width="48" height="6" rx="2" fill="#D9481E" opacity="0.65" />

      <path d="M206 134H226V84H242" stroke="#D9481E" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" />
      <path d="M237 78L244 84L237 90" stroke="#D9481E" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" />

      <rect x="248" y="14" width="206" height="140" rx="10" fill="#FFFFFF" stroke="#111315" strokeWidth="2.2" />
      <path d="M248 24C248 18.48 252.48 14 258 14H444C449.52 14 454 18.48 454 24V40H248V24Z" fill="#111315" />
      <text x="262" y="31" fontFamily="-apple-system, BlinkMacSystemFont, sans-serif" fontSize="11.5" fontWeight="700" fill="#FBF9F4">Slicing result · Bottom right</text>

      <rect x="260" y="52" width="182" height="38" rx="7" fill="#FCECE7" stroke="#D9481E" strokeWidth="2" />
      <text x="272" y="75" fontFamily="-apple-system, BlinkMacSystemFont, sans-serif" fontSize="13" fontWeight="600" fill="#434B52">Total filament</text>
      <text x="430" y="76" textAnchor="end" fontFamily="-apple-system, BlinkMacSystemFont, sans-serif" fontSize="17" fontWeight="800" fill="#A63110">127 g</text>

      <rect x="260" y="102" width="182" height="38" rx="7" fill="#FCECE7" stroke="#D9481E" strokeWidth="2" />
      <text x="272" y="125" fontFamily="-apple-system, BlinkMacSystemFont, sans-serif" fontSize="13" fontWeight="600" fill="#434B52">Print time</text>
      <text x="430" y="126" textAnchor="end" fontFamily="-apple-system, BlinkMacSystemFont, sans-serif" fontSize="17" fontWeight="800" fill="#A63110">5 h 20 m</text>
    </svg>
  );
}

export function IdeaObjectIcon({ id }: { id: IdeaPreset["id"] }) {
  if (id === "keychain") {
    return (
      <svg viewBox="0 0 72 58" fill="none">
        <line x1="6" y1="52" x2="66" y2="52" stroke="#DAD2C2" strokeWidth="1.5" strokeLinecap="round" />
        <circle cx="19" cy="34" r="8" stroke="#111315" strokeWidth="2" />
        <circle cx="19" cy="34" r="5" stroke="#434B52" strokeWidth="1.2" strokeDasharray="8 4" />
        <rect x="25" y="24" width="32" height="20" rx="5" className="accent-fill" fill="#F2EDE1" stroke="#111315" strokeWidth="2" />
        <circle cx="32" cy="34" r="2.6" fill="#FFFFFF" stroke="#111315" strokeWidth="1.6" />
        <line x1="39" y1="31" x2="50" y2="31" className="accent-stroke" stroke="#111315" strokeWidth="2" strokeLinecap="round" />
        <line x1="39" y1="37" x2="46" y2="37" className="accent-stroke" stroke="#434B52" strokeWidth="1.8" strokeLinecap="round" />
      </svg>
    );
  }
  if (id === "phone-stand") {
    return (
      <svg viewBox="0 0 72 58" fill="none">
        <line x1="6" y1="52" x2="66" y2="52" stroke="#DAD2C2" strokeWidth="1.5" strokeLinecap="round" />
        <path d="M18 48H54V42H31L43 12L36 10L21 44L18 48Z" className="accent-fill" fill="#F2EDE1" stroke="#111315" strokeWidth="2" strokeLinejoin="round" />
        <path d="M47 42V33H53V48H47" className="accent-fill" fill="#FFFFFF" stroke="#111315" strokeWidth="2" strokeLinejoin="round" />
        <line x1="39" y1="15" x2="50" y2="38" className="accent-stroke" stroke="#D9481E" strokeWidth="2.2" strokeLinecap="round" strokeDasharray="3 3.5" />
      </svg>
    );
  }
  if (id === "planter") {
    return (
      <svg viewBox="0 0 72 58" fill="none">
        <line x1="6" y1="52" x2="66" y2="52" stroke="#DAD2C2" strokeWidth="1.5" strokeLinecap="round" />
        <path d="M19 16H53L49 49H23L19 16Z" className="accent-fill" fill="#F2EDE1" stroke="#111315" strokeWidth="2" strokeLinejoin="round" />
        <ellipse cx="36" cy="16" rx="17" ry="4.5" fill="#FFFFFF" stroke="#111315" strokeWidth="2" />
        <line x1="27" y1="22" x2="29" y2="47" className="accent-stroke" stroke="#434B52" strokeWidth="1.7" strokeLinecap="round" />
        <line x1="36" y1="22" x2="36" y2="47" className="accent-stroke" stroke="#434B52" strokeWidth="1.7" strokeLinecap="round" />
        <line x1="45" y1="22" x2="43" y2="47" className="accent-stroke" stroke="#434B52" strokeWidth="1.7" strokeLinecap="round" />
      </svg>
    );
  }
  if (id === "desk-bin") {
    return (
      <svg viewBox="0 0 72 58" fill="none">
        <line x1="4" y1="53" x2="68" y2="53" stroke="#DAD2C2" strokeWidth="1.5" strokeLinecap="round" />
        <path d="M10 22L36 12L62 22L36 32L10 22Z" fill="#FFFFFF" stroke="#111315" strokeWidth="2" strokeLinejoin="round" />
        <path d="M10 22V41L36 51V32L10 22Z" className="accent-fill" fill="#F2EDE1" stroke="#111315" strokeWidth="2" strokeLinejoin="round" />
        <path d="M62 22V41L36 51V32L62 22Z" fill="#E7DFCE" stroke="#111315" strokeWidth="2" strokeLinejoin="round" />
        <path d="M23 27L49 17" className="accent-stroke" stroke="#111315" strokeWidth="1.8" />
        <path d="M18 22L36 29L54 22" stroke="#434B52" strokeWidth="1.3" />
      </svg>
    );
  }
  return (
    <svg viewBox="0 0 72 58" fill="none">
      <line x1="4" y1="53" x2="68" y2="53" stroke="#DAD2C2" strokeWidth="1.5" strokeLinecap="round" />
      <path d="M14 34C14 16 24 7 39 7C51 7 58 15 59 29L57 42L47 50H25L16 42L14 34Z" className="accent-fill" fill="#F2EDE1" stroke="#111315" strokeWidth="2.2" strokeLinejoin="round" />
      <path d="M36 24H58.5V34H36C32.5 34 30.5 31.8 30.5 29C30.5 26.2 32.5 24 36 24Z" fill="#111315" />
      <path d="M22 18C27 12 36 10 47 12" className="accent-stroke" stroke="#434B52" strokeWidth="1.8" strokeLinecap="round" />
      <line x1="40" y1="42" x2="50" y2="42" stroke="#111315" strokeWidth="2" strokeLinecap="round" />
    </svg>
  );
}

export function CraftSpoolDonut({
  totalGrams,
  spoolGrams,
  color,
}: {
  totalGrams: number;
  spoolGrams: number;
  color: string;
}) {
  const safeSpool = Math.max(1, spoolGrams);
  const pct = (totalGrams / safeSpool) * 100;
  const clamped = Math.min(100, Math.max(0, pct));
  const r = 36;
  const circ = 2 * Math.PI * r;
  const dash = (clamped / 100) * circ;
  const centerText = pct >= 100
    ? `${(totalGrams / safeSpool).toFixed(1)}×`
    : `${Math.max(1, Math.round(pct))}%`;

  return (
    <svg viewBox="0 0 112 112" width={78} height={78} aria-hidden="true">
      <circle cx="56" cy="56" r="52" fill="#EFE8D8" stroke="#111315" strokeWidth="2.4" />
      <circle cx="56" cy="56" r={r} fill="none" stroke="#DCD4C2" strokeWidth="18" />
      <circle
        cx="56"
        cy="56"
        r={r}
        fill="none"
        stroke={color}
        strokeWidth="18"
        strokeDasharray={`${dash.toFixed(1)} ${circ.toFixed(1)}`}
        transform="rotate(-90 56 56)"
      />
      <circle cx="56" cy="56" r="45" fill="none" stroke="#111315" strokeWidth="1.4" opacity="0.25" />
      <circle cx="56" cy="56" r="27" fill="none" stroke="#111315" strokeWidth="1.4" opacity="0.25" />
      <circle cx="56" cy="56" r="23" fill="#FBF9F4" stroke="#111315" strokeWidth="2.2" />
      <text
        x="56"
        y="61"
        textAnchor="middle"
        fontFamily="-apple-system, BlinkMacSystemFont, sans-serif"
        fontSize="16"
        fontWeight="800"
        fill="#111315"
      >
        {centerText}
      </text>
    </svg>
  );
}
