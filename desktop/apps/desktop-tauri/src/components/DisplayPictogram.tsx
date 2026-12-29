import type { SessionUse } from "../types";

// Computer on the left, device on the right. Extend: the window crosses onto
// the device. Mirror: both show the same thing.
export function DisplayPictogram(props: { readonly use: SessionUse }) {
  return (
    <svg class="pictogram" viewBox="0 0 72 34" aria-hidden="true">
      <rect x="1.5" y="1.5" width="40" height="26" rx="3" class="pictogram-screen" />
      <path d="M14 32.5h15" class="pictogram-screen" />
      <rect x="47.5" y="9.5" width="23" height="16" rx="2.5" class="pictogram-screen" />
      {props.use === "extend" ? (
        <>
          <rect x="6" y="6" width="17" height="11" rx="1.5" class="pictogram-window faint" />
          <rect x="51.5" y="13" width="15" height="9" rx="1.5" class="pictogram-window" />
        </>
      ) : (
        <>
          <rect x="9" y="7" width="25" height="15" rx="1.5" class="pictogram-window" />
          <rect x="51.5" y="13" width="15" height="9" rx="1.5" class="pictogram-window" />
        </>
      )}
    </svg>
  );
}
