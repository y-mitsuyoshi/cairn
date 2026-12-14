import type { SVGProps } from "react";

type IconProps = SVGProps<SVGSVGElement> & { readonly size?: number | undefined };

function lineProps(size: number, props: IconProps): SVGProps<SVGSVGElement> {
  const { size: _size, className, ...rest } = props;
  return {
    width: size,
    height: size,
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    strokeWidth: 1.65,
    strokeLinecap: "round",
    strokeLinejoin: "round",
    "aria-hidden": true,
    className: className ?? "shrink-0",
    ...rest,
  };
}

/** Stacked stone cairn emblem matching the desktop / Microsoft Store app icon (navy squircle + slate stones + emerald capstone). */
export function CairnLogoMark(props: IconProps) {
  const { size = 24, className, ...rest } = props;
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 64 64"
      fill="none"
      aria-hidden="true"
      className={className ?? "shrink-0"}
      {...rest}
    >
      <rect
        x="2"
        y="2"
        width="60"
        height="60"
        rx="15"
        fill="#0d1526"
        stroke="#223047"
        strokeWidth="1.75"
      />
      <rect x="12" y="42.5" width="40" height="9.5" rx="4.75" fill="#73859c" />
      <rect x="17" y="33.5" width="30" height="8.5" rx="4.25" fill="#92a3b8" />
      <rect x="21.5" y="25" width="21" height="7.5" rx="3.75" fill="#b8c6d6" />
      <rect x="25.5" y="15.5" width="13" height="7.25" rx="3.6" fill="#14b885" />
      <rect x="21" y="54.2" width="22" height="1.6" rx="0.8" fill="#10b981" fillOpacity="0.88" />
    </svg>
  );
}

export function IconDownload(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 16, props)}>
      <path d="M12 4v11" />
      <path d="m7.5 10.5 4.5 4.5 4.5-4.5" />
      <path d="M4 19h16" />
    </svg>
  );
}

export function IconCopy(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 14, props)}>
      <rect x="9" y="9" width="11" height="11" rx="2" />
      <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" />
    </svg>
  );
}

export function IconCheck(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 14, props)}>
      <path d="m5 12.5 4.5 4.5L19 7.5" />
    </svg>
  );
}

export function IconSun(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 16, props)}>
      <circle cx="12" cy="12" r="4" />
      <path d="M12 2.5v2" />
      <path d="M12 19.5v2" />
      <path d="m5.28 5.28 1.42 1.42" />
      <path d="m17.3 17.3 1.42 1.42" />
      <path d="M2.5 12h2" />
      <path d="M19.5 12h2" />
      <path d="m5.28 18.72 1.42-1.42" />
      <path d="m17.3 6.7 1.42-1.42" />
    </svg>
  );
}

export function IconMoon(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 16, props)}>
      <path d="M20.5 14.2A8.5 8.5 0 1 1 9.8 3.5a6.8 6.8 0 0 0 10.7 10.7Z" />
    </svg>
  );
}

export function IconCode(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 16, props)}>
      <path d="m8 7-5 5 5 5" />
      <path d="m16 7 5 5-5 5" />
    </svg>
  );
}

export function IconLayers(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 18, props)}>
      <path d="m12 3 9 4.5-9 4.5-9-4.5L12 3Z" />
      <path d="m3 12 9 4.5 9-4.5" />
      <path d="m3 16.5 9 4.5 9-4.5" />
    </svg>
  );
}

export function IconTable(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 18, props)}>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M3 10h18" />
      <path d="M9 10v10" />
    </svg>
  );
}

export function IconTerminal(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 18, props)}>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="m7.5 10 2.5 2.5-2.5 2.5" />
      <path d="M12.5 15h4" />
    </svg>
  );
}

export function IconBraces(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 18, props)}>
      <path d="M8 4a2 2 0 0 0-2 2v3a2 2 0 0 1-2 2 2 2 0 0 1 2 2v5a2 2 0 0 0 2 2" />
      <path d="M16 4a2 2 0 0 1 2 2v3a2 2 0 0 0 2 2 2 2 0 0 0-2 2v5a2 2 0 0 1-2 2" />
    </svg>
  );
}

export function IconRefresh(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 18, props)}>
      <path d="M20 12a8 8 0 0 1-14.3 4.9" />
      <path d="M4 12A8 8 0 0 1 18.3 7.1" />
      <path d="M18.5 3.5v4h-4" />
      <path d="M5.5 20.5v-4h4" />
    </svg>
  );
}

export function IconCpu(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 18, props)}>
      <rect x="6" y="6" width="12" height="12" rx="2" />
      <path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4" />
    </svg>
  );
}

export function IconShield(props: IconProps) {
  return (
    <svg {...lineProps(props.size ?? 17, props)}>
      <path d="M12 3 5 6v5.5c0 4.5 3 8.1 7 9.5 4-1.4 7-5 7-9.5V6l-7-3Z" />
      <path d="m9.2 12 1.9 1.9 3.7-3.9" />
    </svg>
  );
}
