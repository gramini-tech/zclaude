// Writes zclaude's committed marks from src/ui/logo.js: the website's logo and
// favicon and the VS Code extension's icon. Run `npm run render:logo` after
// changing src/ui/font.js; a contract test fails when a committed file is stale.

import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { faviconSvg, iconPng, logoSvg } from "../src/ui/logo.js";

// The page and the extension live at the repository root, three levels up from legacy/node/scripts.
const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..");
writeFileSync(join(root, "site", "logo.svg"), logoSvg());
writeFileSync(join(root, "site", "favicon.svg"), faviconSvg());
writeFileSync(join(root, "extension", "icon.png"), iconPng());
process.stdout.write("wrote site/logo.svg, site/favicon.svg and extension/icon.png\n");
