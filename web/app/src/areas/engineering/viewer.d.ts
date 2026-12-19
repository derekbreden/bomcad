declare module "*viewer/digest.js" {
  export function sha256Hex(bytes: ArrayBuffer): Promise<string>;
}

declare module "*viewer/scene-file.js" {
  export interface Solid {
    name: string;
    positions: Float32Array;
    indices: Uint32Array;
  }
  export interface DecodeSceneOptions {
    name?: string;
    inputUnit?: "m" | "mm" | "in";
  }
  export function decodeSceneFile(bytes: ArrayBuffer | Uint8Array, options?: DecodeSceneOptions | string): {
    solids: Solid[];
    format?: string;
  };
  export function sceneBounds(solids: Solid[]): { min: number[]; max: number[] };
}
