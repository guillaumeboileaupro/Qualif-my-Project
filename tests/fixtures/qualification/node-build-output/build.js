"use strict";
// Sortie de build générée pendant l'installation (script `prepare`).
const fs = require("node:fs");
fs.mkdirSync("dist", { recursive: true });
fs.writeFileSync("dist/value.js", "module.exports = 42;\n");
