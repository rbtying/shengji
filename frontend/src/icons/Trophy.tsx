import * as React from "react";

import type { JSX } from "react";

interface IProps {
  width?: string;
}
const Trophy = ({ width = "100%" }: IProps): JSX.Element => {
  // Unique gradient id per instance so multiple trophies on one page
  // (header + champion rows) don't collide.
  const gradientId = `trophy-gold-${React.useId().replace(/:/g, "")}`;
  const gold = `url(#${gradientId})`;
  return (
    <svg
      focusable="false"
      role="img"
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 16 16"
      width={width}
    >
      <defs>
        <linearGradient id={gradientId} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="#ffe9a8" />
          <stop offset="45%" stopColor="#f6c945" />
          <stop offset="78%" stopColor="#d4a017" />
          <stop offset="100%" stopColor="#b8860b" />
        </linearGradient>
      </defs>
      <path
        d="M4 1.5h8V6a4 4 0 0 1-8 0V1.5z"
        fill={gold}
        stroke="#a67c00"
        strokeWidth="0.5"
      />
      <path
        d="M4 2.5H2.5v1a2.5 2.5 0 0 0 2.4 2.5M12 2.5h1.5v1a2.5 2.5 0 0 1-2.4 2.5"
        fill="none"
        stroke="#b8860b"
        strokeWidth="1.2"
      />
      <path
        d="M5.7 2.8c-.5 1.4-.4 2.8.2 4"
        fill="none"
        stroke="#ffffff"
        strokeOpacity="0.55"
        strokeWidth="1"
        strokeLinecap="round"
      />
      <rect width="1.6" height="2.5" x="7.2" y="10" fill={gold} />
      <rect
        width="7"
        height="2"
        x="4.5"
        y="12.5"
        rx="0.8"
        fill={gold}
        stroke="#a67c00"
        strokeWidth="0.5"
      />
    </svg>
  );
};

export default Trophy;
