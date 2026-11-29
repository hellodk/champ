import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { describe, expect, it } from "vitest";
import { parseChecksumFile, verifySignedChecksum } from "@/cli/update-signing";

function keypair() {
  return generateKeyPairSync("rsa", { modulusLength: 2048 });
}

function checksumFor(bytes: Buffer): Buffer {
  return Buffer.from(
    `${createHash("sha256").update(bytes).digest("hex")}  champ-cli.tgz\n`,
    "utf8",
  );
}

describe("signed update checksums", () => {
  it("accepts a correctly signed, matching artifact", () => {
    const { privateKey, publicKey } = keypair();
    const artifact = Buffer.from("release-tarball");
    const checksum = checksumFor(artifact);
    const signature = sign("sha256", checksum, privateKey);

    const result = verifySignedChecksum({
      artifact,
      checksum,
      signature,
      publicKeyPem: publicKey
        .export({ type: "spki", format: "pem" })
        .toString(),
    });
    expect(result.ok).toBe(true);
    expect(result.digest).toBe(
      createHash("sha256").update(artifact).digest("hex"),
    );
  });

  it("rejects a tampered artifact even when the checksum is signed", () => {
    const { privateKey, publicKey } = keypair();
    const artifact = Buffer.from("original");
    const checksum = checksumFor(artifact);
    const signature = sign("sha256", checksum, privateKey);

    const result = verifySignedChecksum({
      artifact: Buffer.from("tampered"),
      checksum,
      signature,
      publicKeyPem: publicKey
        .export({ type: "spki", format: "pem" })
        .toString(),
    });
    expect(result.ok).toBe(false);
    expect(result.error).toMatch(/digest mismatch/);
  });

  it("rejects a checksum signed by an untrusted key", () => {
    const { privateKey } = keypair();
    const other = keypair();
    const artifact = Buffer.from("release");
    const checksum = checksumFor(artifact);
    const signature = sign("sha256", checksum, privateKey);

    const result = verifySignedChecksum({
      artifact,
      checksum,
      signature,
      publicKeyPem: other.publicKey
        .export({ type: "spki", format: "pem" })
        .toString(),
    });
    expect(result.ok).toBe(false);
    expect(result.error).toMatch(/invalid/);
  });

  it("rejects malformed checksum files", () => {
    expect(parseChecksumFile(Buffer.from("not-a-digest\n"))).toBeNull();
    expect(
      verifySignedChecksum({
        artifact: Buffer.from("x"),
        checksum: Buffer.from("nope\n"),
        signature: Buffer.from("sig"),
      }).error,
    ).toMatch(/malformed/);
  });
});
