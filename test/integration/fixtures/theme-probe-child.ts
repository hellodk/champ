/**
 * Child process for the OSC 11 PTY integration test. It runs under a real
 * pseudo-terminal, announces readiness, then probes the terminal background.
 * The parent plays the role of the terminal and sends the OSC reply.
 */
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import { probeTerminalBackground, resolveTheme } from "../../../src/tui/theme";

function terminalModes(): string {
  const fd = fs.openSync("/dev/tty", "r");
  try {
    return execFileSync("stty", ["-g"], {
      stdio: [fd, "pipe", "pipe"],
    }).toString("utf8");
  } finally {
    fs.closeSync(fd);
  }
}

const before = terminalModes();
process.stdout.write("READY\n");

void probeTerminalBackground(2000).then((reply) => {
  const after = terminalModes();
  process.stdout.write(`THEME=${resolveTheme({}, reply)}\n`);
  process.stdout.write(`MODES_EQUAL=${before === after}\n`);
  process.stdout.write(`REPLY_NULL=${reply === null}\n`);
});
