/**
 * Signed-checksum verification for released CLI tarballs.
 *
 * The release workflow signs the exact bytes of the `.sha256` file with the
 * private half of `DEFAULT_RELEASE_PUBLIC_KEY`. The updater verifies that
 * signature before trusting the digest, then checks the downloaded artifact
 * against the digest. Both steps fail closed.
 */
import { createHash, verify } from "node:crypto";

export const DEFAULT_RELEASE_PUBLIC_KEY = `-----BEGIN PUBLIC KEY-----
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA2ZZwrs3iU9aGXPnKUyRZ
Mk3hmZkgIhWLjDl9tjT2fp1Pr5AO8SaO6xsk/zCFRODLJKBhy4GkBMYPvX5sMTXg
njJPPHqbVTHLHMsTnYuBbndcWDzGT6n68tsbH0QmVIWq4yRYFLtr6gxZFwVkNz5K
AUvH5CrdfYG+MrBpmNmhWsdIfHTMXEV3k+u755k1jV+V2v2/pamAtdCcDe2gmZd2
eYUsTxI0xuiHNxc46VtnfhagfBZhvyg6aAV/jkEFg7njROhYUDA5iygnT+s6TLI6
+as60sec8zymNWi+LsgGRCHAtwFKpIYf9NE/AtFw5QyF9U7en3dIdx/j1ctnTmEs
lQIDAQAB
-----END PUBLIC KEY-----
`;

export interface SignedChecksumInput {
  artifact: Buffer;
  checksum: Buffer;
  signature: Buffer;
  publicKeyPem?: string;
}

export interface SignedChecksumResult {
  ok: boolean;
  digest?: string;
  error?: string;
}

/** Return the hex digest from a sha256sum-format file, or null if malformed. */
export function parseChecksumFile(bytes: Buffer): string | null {
  const first = bytes.toString("utf8").split(/\r?\n/)[0]?.trim() ?? "";
  const digest = first.split(/\s+/)[0] ?? "";
  return /^[0-9a-f]{64}$/.test(digest) ? digest : null;
}

/** Verify the detached checksum signature and the artifact digest. */
export function verifySignedChecksum(
  input: SignedChecksumInput,
): SignedChecksumResult {
  const digest = parseChecksumFile(input.checksum);
  if (!digest) return { ok: false, error: "malformed checksum file" };

  let signatureValid = false;
  try {
    signatureValid = verify(
      "sha256",
      input.checksum,
      input.publicKeyPem ?? DEFAULT_RELEASE_PUBLIC_KEY,
      input.signature,
    );
  } catch {
    signatureValid = false;
  }
  if (!signatureValid) {
    return { ok: false, error: "checksum signature is invalid" };
  }

  const actual = createHash("sha256").update(input.artifact).digest("hex");
  if (actual !== digest) {
    return { ok: false, error: `artifact digest mismatch (${actual})` };
  }
  return { ok: true, digest };
}
