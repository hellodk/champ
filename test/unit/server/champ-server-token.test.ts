/**
 * TDD: local API server must never accept an empty or malformed bearer token.
 */
import { describe, it, expect, afterEach } from "vitest";
import * as http from "http";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { ChampServer } from "@/server/champ-server";

const BASE_PORT = 13600;
let portOffset = 0;

interface RawResponse {
  status: number;
}

function rawRequest(
  port: number,
  reqPath: string,
  headers: Record<string, string> = {},
): Promise<RawResponse> {
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        hostname: "127.0.0.1",
        port,
        path: reqPath,
        method: "GET",
        headers,
      },
      (res) => {
        res.resume();
        res.on("end", () => resolve({ status: res.statusCode ?? 0 }));
      },
    );
    req.on("error", reject);
    req.end();
  });
}

describe("ChampServer token validation", () => {
  const servers: ChampServer[] = [];
  const dirs: string[] = [];

  afterEach(() => {
    for (const server of servers) server.stop();
    servers.length = 0;
    for (const dir of dirs) fs.rmSync(dir, { recursive: true, force: true });
    dirs.length = 0;
  });

  function setup(tokenContents: string | null): {
    server: ChampServer;
    port: number;
    tokenPath: string;
  } {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-token-test-"));
    dirs.push(dir);
    const tokenPath = path.join(dir, "server-token.txt");
    if (tokenContents !== null) fs.writeFileSync(tokenPath, tokenContents);
    const port = BASE_PORT + portOffset++;
    const server = new ChampServer({ port, tokenPath } as ConstructorParameters<
      typeof ChampServer
    >[0] & { tokenPath: string });
    servers.push(server);
    return { server, port, tokenPath };
  }

  it("regenerates an empty token file", async () => {
    const { server, tokenPath } = setup("");
    await server.start();
    expect(server.getToken()).toMatch(/^[0-9a-f]{64}$/);
    expect(fs.readFileSync(tokenPath, "utf-8").trim()).toBe(server.getToken());
  });

  it("regenerates a truncated token file", async () => {
    const { server, tokenPath } = setup("abc");
    await server.start();
    expect(server.getToken()).toMatch(/^[0-9a-f]{64}$/);
    expect(fs.readFileSync(tokenPath, "utf-8").trim()).toBe(server.getToken());
  });

  it("rejects requests without a bearer header when the token file was empty", async () => {
    const { server, port, tokenPath } = setup("");
    await server.start();
    expect(server.getToken()).toBe(fs.readFileSync(tokenPath, "utf-8").trim());
    const res = await rawRequest(port, "/metrics");
    expect(res.status).toBe(401);
  });

  it("rejects a non-Bearer header", async () => {
    const { server, port, tokenPath } = setup("");
    await server.start();
    expect(server.getToken()).toBe(fs.readFileSync(tokenPath, "utf-8").trim());
    const res = await rawRequest(port, "/metrics", {
      Authorization: server.getToken(),
    });
    expect(res.status).toBe(401);
  });

  it("accepts the regenerated token", async () => {
    const { server, port, tokenPath } = setup("");
    await server.start();
    expect(server.getToken()).toBe(fs.readFileSync(tokenPath, "utf-8").trim());
    const res = await rawRequest(port, "/metrics", {
      Authorization: `Bearer ${server.getToken()}`,
    });
    expect(res.status).toBe(200);
  });
});
