// Checks the extension and the console with the TypeScript inside VS Code (scripts/vscode-js.sh check).
"use strict";

const { existsSync } = require("node:fs");
const { dirname, join } = require("node:path");

/** VS Code's own folder: beside its program on Linux, one up in Resources on a Mac, perhaps under a commit's name. */
function editorFolder() {
  const beside = dirname(process.execPath);
  const found = [join(beside, "..", "Resources", "app"), join(beside, "resources", "app")].find((at) => existsSync(at));
  if (!found) throw new Error(`no VS Code around ${process.execPath}`);
  return found;
}

const editor = editorFolder();
const ts = require(join(editor, "extensions", "node_modules", "typescript"));
const root = join(__dirname, "..");
const filesIn = (folder) => ts.sys.readDirectory(join(root, folder), [".js"]);

const common = {
  allowJs: true,
  checkJs: true,
  noEmit: true,
  strict: false,
  skipLibCheck: true,
  noUnusedLocals: true,
  noImplicitThis: true,
  noFallthroughCasesInSwitch: true,
  target: ts.ScriptTarget.ES2023,
  types: [],
};
// The console's code carries no types. What still holds there: syntax, names and imports that exist, constants kept,
// nothing unused.
const UNTYPED = (code) => code < 2000 || [2300, 2304, 2305, 2307, 2451, 2552, 2588, 2614, 6133, 6192, 6196, 6198].includes(code);
const programs = [
  {
    files: [
      ...filesIn("extension/src"),
      join(__dirname, "editor-host.d.ts"),
      join(editor, "out", "vscode-dts", "vscode.d.ts"),
    ],
    options: { module: ts.ModuleKind.CommonJS, lib: ["lib.es2023.d.ts"] },
  },
  {
    only: UNTYPED,
    files: [...filesIn("rust/assets/app"), ...filesIn("site")],
    options: {
      module: ts.ModuleKind.ESNext,
      moduleResolution: ts.ModuleResolutionKind.Bundler,
      lib: ["lib.es2023.d.ts", "lib.dom.d.ts", "lib.dom.iterable.d.ts"],
    },
  },
];

const found = programs.flatMap(({ files, options, only = () => true }) =>
  ts.getPreEmitDiagnostics(ts.createProgram(files, { ...common, ...options })).filter(({ code }) => only(code)),
);
if (found.length > 0) {
  const host = {
    getCanonicalFileName: (name) => name,
    getCurrentDirectory: () => root,
    getNewLine: () => "\n",
  };
  process.stderr.write(ts.formatDiagnostics(found, host));
  process.exitCode = 1;
}
