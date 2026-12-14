import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";

export default defineConfig({
  resolve: {
    alias: {
      "@kabelsalat/web": fileURLToPath(
        new URL("./src/kabelsalat-stub.ts", import.meta.url),
      ),
    },
  },
  test: {
    environment: "node",
  },
});
