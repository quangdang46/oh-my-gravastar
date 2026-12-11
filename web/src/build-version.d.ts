/** Stamped by vite.config.ts (package version + source hash). */
declare const __BUILD_VERSION__: string;

/** Minimal node: shims (no @types/node dep) for vite.config + tests. */
declare module 'node:crypto' {
  export function createHash(algorithm: string): {
    update(data: string | Uint8Array): { update(d: string | Uint8Array): unknown; digest(enc: string): string };
    digest(enc: string): string;
  };
}
declare module 'node:fs' {
  export function readFileSync(path: string | URL, encoding?: string): string & Uint8Array;
  export function readdirSync(path: string): string[];
  export function statSync(path: string): { isDirectory(): boolean };
}
declare module 'node:path' {
  export function join(...parts: string[]): string;
}
declare module 'node:assert/strict' {
  const assert: {
    ok(value: unknown, message?: string): void;
    equal(a: unknown, b: unknown, message?: string): void;
  };
  export default assert;
}
