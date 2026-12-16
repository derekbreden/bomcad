declare module "*viewer/digest.js" {
  export function sha256Hex(bytes: ArrayBuffer): Promise<string>;
}

declare module "*viewer/scene-file.js" {
  export interface Solid {
    name: string;
    positions: Float32Array;
    indices: Uint32Array;
  }
  export function decodeSceneFile(bytes: ArrayBuffer): { solids: Solid[] };
  export function sceneBounds(solids: Solid[]): { min: number[]; max: number[] };
}
