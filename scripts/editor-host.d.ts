// What VS Code gives an extension beside its own API, as far as extension/src uses it (scripts/check-js.cjs).
declare module "node:*";
declare const process: any;
declare const Buffer: any;
declare const require: any;
declare const module: any;
declare const __dirname: string;
declare const console: any;
declare const fetch: any;
declare const AbortController: any;
declare const AbortSignal: any;
declare const TextDecoder: any;
declare const URL: any;
declare function setTimeout(run: (...given: any[]) => void, ms?: number, ...given: any[]): any;
declare function setInterval(run: (...given: any[]) => void, ms?: number, ...given: any[]): any;
declare function clearTimeout(timer: any): void;
declare function clearInterval(timer: any): void;
declare namespace NodeJS {
  type ProcessEnv = Record<string, string | undefined>;
}
