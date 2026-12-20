/* Extension Host runner: executed against the unpacked VSIX only. */
const fs = require("node:fs");
const path = require("node:path");
const vscode = require("vscode");

function mark(stage) {
  const dir = process.env.CHAMP_E2E_MARKER_DIR;
  if (dir) fs.writeFileSync(path.join(dir, stage), "ok");
}

async function run() {
  mark("runner-started");
  const extension = vscode.extensions.getExtension("champ-oss.champ");
  if (!extension) {
    throw new Error("packaged champ-oss.champ extension was not found");
  }
  await extension.activate();
  mark("extension-activated");

  const available = await vscode.commands.getCommands(true);
  for (const id of [
    "champ.browserCheck",
    "champ.browserSetup",
    "champ.browserVerify",
  ]) {
    if (!available.includes(id)) {
      throw new Error(`packaged extension is missing command ${id}`);
    }
  }
  mark("commands-registered");

  const check = await vscode.commands.executeCommand("champ.browserCheck");
  if (!check || check.ok !== true) {
    throw new Error(`browser check failed: ${check && check.message}`);
  }
  mark("browser-checked");

  const verify = await vscode.commands.executeCommand("champ.browserVerify");
  if (!verify || verify.ok !== true) {
    throw new Error(`browser verification failed: ${verify && verify.message}`);
  }
  mark("browser-verified");
}

module.exports = { run };
