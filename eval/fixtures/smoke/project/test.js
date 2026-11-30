import { greet } from "./src/greet.js";

if (greet() !== "hello") {
  process.exit(1);
}