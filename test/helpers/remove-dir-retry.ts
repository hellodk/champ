import * as fs from "fs";

/** Windows CI can briefly lock temp dirs while job log handles close. */
export async function removeDirWithRetry(
  dir: string,
  attempts = 24,
): Promise<void> {
  for (let attempt = 0; attempt < attempts; attempt++) {
    try {
      fs.rmSync(dir, {
        recursive: true,
        force: true,
        maxRetries: 3,
        retryDelay: 100,
      });
      return;
    } catch (err) {
      const code = (err as NodeJS.ErrnoException).code;
      if ((code !== "EBUSY" && code !== "EPERM") || attempt === attempts - 1) {
        throw err;
      }
      await new Promise((resolve) => setTimeout(resolve, 100 * (attempt + 1)));
    }
  }
}
