/**
 * Workspace path utilities.
 *
 * All tools that accept a file path must pass it through `resolveInWorkspace`
 * to prevent path traversal attacks. The function rejects paths that
 * resolve outside the workspace root.
 */
import * as path from "path";
import * as fs from "fs";

// Cache canonical root paths by absolute root and mtime to avoid repeated disk I/O on hot paths
const canonicalRootCache = new Map<
  string,
  { mtime: number; realRoot: string }
>();

function getCanonicalRoot(root: string): string {
  try {
    const stat = fs.statSync(root);
    const cached = canonicalRootCache.get(root);
    if (cached && cached.mtime === stat.mtimeMs) {
      return cached.realRoot;
    }
    const realRoot = fs.realpathSync(root);
    canonicalRootCache.set(root, { mtime: stat.mtimeMs, realRoot });
    return realRoot;
  } catch {
    return root;
  }
}

function normalizeDriveLetter(p: string): string {
  // Normalize Windows drive letter to lowercase (e.g. C:\ -> c:\)
  if (/^[A-Za-z]:[/\\]/.test(p)) {
    return p.charAt(0).toLowerCase() + p.slice(1);
  }
  return p;
}

function isInsideBoundary(
  target: string,
  boundaryRoot: string,
  caseInsensitive: boolean,
): boolean {
  let normTarget = normalizeDriveLetter(path.normalize(target));
  let normRoot = normalizeDriveLetter(path.normalize(boundaryRoot));

  if (caseInsensitive) {
    normTarget = normTarget.toLowerCase();
    normRoot = normRoot.toLowerCase();
  }

  const boundaryWithSep = normRoot.endsWith(path.sep)
    ? normRoot
    : normRoot + path.sep;
  return normTarget === normRoot || normTarget.startsWith(boundaryWithSep);
}

/**
 * Verify that an existing path on disk resolves (via realpath) inside the
 * canonical workspace root. Returns the canonical path if inside, or null
 * if it escapes the workspace or cannot be resolved.
 */
export function resolveCanonicalInWorkspace(
  workspaceRoot: string,
  targetPath: string,
): string | null {
  try {
    const root = path.resolve(workspaceRoot);
    const realRoot = getCanonicalRoot(root);
    const realTarget = fs.realpathSync(targetPath);
    const isCaseInsensitive =
      process.platform === "darwin" || process.platform === "win32";
    return isInsideBoundary(realTarget, realRoot, isCaseInsensitive)
      ? realTarget
      : null;
  } catch {
    return null;
  }
}

/**
 * Resolve a user-supplied relative path against the workspace root and
 * verify it stays within the workspace. Returns null if the path would
 * escape the workspace.
 */
export function resolveInWorkspace(
  workspaceRoot: string,
  relativePath: string,
): string | null {
  // Normalize the workspace root to an absolute path.
  const root = path.resolve(workspaceRoot);
  // Resolve the relative path against the root (string-only, no I/O).
  const resolved = path.resolve(root, relativePath);

  const isCaseInsensitive =
    process.platform === "darwin" || process.platform === "win32";

  // String-level boundary check — catches plain traversal like ../../etc.
  if (!isInsideBoundary(resolved, root, isCaseInsensitive)) {
    return null;
  }

  // Symlink check: resolve the real path on disk and re-verify the boundary.
  // This blocks symlinks inside the workspace pointing outside it.
  try {
    const realRoot = getCanonicalRoot(root);

    // Check lstat first so dangling symlinks inside the workspace cannot escape
    // when a subsequent write follows the link.
    let targetLstat: fs.Stats | null = null;
    try {
      targetLstat = fs.lstatSync(resolved);
    } catch {
      targetLstat = null;
    }

    // If the path (or a symlink at the path) exists on disk, check its realpath
    if (targetLstat || fs.existsSync(resolved)) {
      const real = fs.realpathSync(resolved);
      if (!isInsideBoundary(real, realRoot, isCaseInsensitive)) {
        return null;
      }
    } else {
      // For paths that do not exist yet (e.g. create_file target),
      // verify that none of the existing ancestor directories are symlinks
      // pointing outside the workspace root.
      let current = path.dirname(resolved);
      while (current !== root && current.length >= root.length) {
        if (fs.existsSync(current)) {
          const realAncestor = fs.realpathSync(current);
          if (!isInsideBoundary(realAncestor, realRoot, isCaseInsensitive)) {
            return null;
          }
          break;
        }
        const parent = path.dirname(current);
        if (parent === current) break;
        current = parent;
      }
    }
  } catch {
    // If verification encounters an unresolvable I/O error, fail closed
    return null;
  }

  return resolved;
}

/**
 * Returns true if a relative path would escape the workspace root.
 */
export function isOutsideWorkspace(
  workspaceRoot: string,
  relativePath: string,
): boolean {
  return resolveInWorkspace(workspaceRoot, relativePath) === null;
}
