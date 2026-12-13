import * as React from "react";

import type { JSX } from "react";

interface IProps {
  width?: string;
}
const Microphone = ({ width = "100%" }: IProps): JSX.Element => (
  <svg
    focusable="false"
    role="img"
    xmlns="http://www.w3.org/2000/svg"
    viewBox="0 0 16 16"
    fill="currentColor"
    width={width}
  >
    <rect x="6" y="1" width="4" height="7" rx="2" />
    <path
      d="M4 7a4 4 0 0 0 8 0"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.2"
      strokeLinecap="round"
    />
    <path
      d="M8 11v2M5.5 13h5"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.2"
      strokeLinecap="round"
    />
  </svg>
);

export default Microphone;
