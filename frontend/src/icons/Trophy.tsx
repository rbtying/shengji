import * as React from "react";

import type { JSX } from "react";

interface IProps {
  width?: string;
}
const Trophy = ({ width = "100%" }: IProps): JSX.Element => (
  <svg
    focusable="false"
    role="img"
    xmlns="http://www.w3.org/2000/svg"
    viewBox="0 0 16 16"
    fill="currentColor"
    width={width}
  >
    <path d="M4 1.5h8V6a4 4 0 0 1-8 0V1.5z" />
    <path
      d="M4 2.5H2.5v1a2.5 2.5 0 0 0 2.4 2.5M12 2.5h1.5v1a2.5 2.5 0 0 1-2.4 2.5"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.2"
    />
    <rect width="1.6" height="2.5" x="7.2" y="10" />
    <rect width="7" height="2" x="4.5" y="12.5" rx="0.8" />
  </svg>
);

export default Trophy;
