import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { RPC_PROTOCOL_VERSION } from "@/cli/rpc";
import {
  RPC_ERROR_CODES,
  RPC_EXTENSION_METHODS,
  RPC_METHODS,
  RPC_NOTIFICATIONS,
  SDK_PROTOCOL_VERSION,
} from "@/sdk/contract";

type RpcContractFixture = {
  id: string;
  protocol_version: number;
  sdk_methods: string[];
  extension_methods: string[];
  sdk_notifications: string[];
  extension_notifications: string[];
  server_error_codes: string[];
  client_error_codes: string[];
};

const FIXTURE_PATH = path.join(
  process.cwd(),
  "test/fixtures/rpc/rpc-contract-v1.json",
);

function loadFixture(): RpcContractFixture {
  return JSON.parse(readFileSync(FIXTURE_PATH, "utf8")) as RpcContractFixture;
}

describe("RPC contract shared fixture (W-PARITY P.2 / MR-1)", () => {
  const fixture = loadFixture();

  it("matches protocol version across SDK, TS server, and fixture", () => {
    expect(fixture.protocol_version).toBe(1);
    expect(SDK_PROTOCOL_VERSION).toBe(fixture.protocol_version);
    expect(RPC_PROTOCOL_VERSION).toBe(fixture.protocol_version);
  });

  it("matches SDK methods and documented Rust extensions", () => {
    expect([...RPC_METHODS]).toEqual(fixture.sdk_methods);
    expect([...RPC_EXTENSION_METHODS]).toEqual(fixture.extension_methods);
  });

  it("matches SDK notifications and Rust extension notifications", () => {
    expect([...RPC_NOTIFICATIONS]).toEqual(fixture.sdk_notifications);
  });

  it("matches server error codes and local protocol_mismatch", () => {
    const serverCodes = Object.values(RPC_ERROR_CODES).filter(
      (c) => c !== RPC_ERROR_CODES.protocolMismatch,
    );
    expect(serverCodes.sort()).toEqual([...fixture.server_error_codes].sort());
    expect(fixture.client_error_codes).toContain(
      RPC_ERROR_CODES.protocolMismatch,
    );
  });
});
