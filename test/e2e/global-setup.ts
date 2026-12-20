import { buildCli } from "../helpers/cli-harness";

export async function setup(): Promise<void> {
  await buildCli();
  process.env.CHAMP_CLI_PREBUILT = "1";
}
