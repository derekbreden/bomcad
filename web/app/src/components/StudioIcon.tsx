import sprite from "../../../../docs/brand/studios.svg?url";
import type { StudioId } from "../lib/studios";

export function StudioIcon({ id, size = 36 }: { id: StudioId; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 112 112" aria-hidden="true">
      <use href={`${sprite}#${id}`} />
    </svg>
  );
}
