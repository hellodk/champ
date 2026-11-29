/**
 * Current working directory without the deleted-cwd crash — issue #240.
 *
 * process.cwd() throws ENOENT (uv_cwd) when the shell's directory has been
 * removed. CLI startup must not depend on that: fall back to an absolute,
 * existing PWD, then the home directory, then the filesystem root.
 */
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

function isDirectory(target: string): boolean {
  try {
    return fs.statSync(target).isDirectory();
  } catch {
    return false;
  }
}

export function safeCwd(env: NodeJS.ProcessEnv = process.env): string {
  try {
    return process.cwd();
  } catch {
    // Deleted cwd — use the last known directory from the environment.
  }

  const pwd = env.PWD;
  if (pwd && path.isAbsolute(pwd) && isDirectory(pwd)) {
    return pwd;
  }

  const home = os.homedir();
  if (isDirectory(home)) {
    return home;
  }

  return path.parse(path.resolve(home)).root;
}
