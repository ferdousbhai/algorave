import { Buffer } from "node:buffer";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";

const SUPERDOUGH_MODULE_SUFFIX = "/superdough/dist/index.mjs";
const EMBEDDED_WORKLET =
  /\bconst\s+([A-Za-z_$][\w$]*)\s*=\s*"data:text\/javascript;base64,([A-Za-z0-9+/=]+)"/;

function superdoughPackageRoot(): string {
  const fromEngine = createRequire(
    fileURLToPath(new URL("./package.json", import.meta.url)),
  );
  const webaudio = fromEngine.resolve("@strudel/webaudio");
  const entry = createRequire(webaudio).resolve("superdough");
  return path.join(entry.slice(0, entry.lastIndexOf("/superdough/")), "superdough");
}

function sameOriginSuperdoughWorklet(): Plugin {
  let workletSource: string | undefined;

  return {
    name: "algorave-same-origin-superdough-worklet",
    enforce: "pre",
    config: () => ({
      optimizeDeps: { exclude: ["superdough"] },
      resolve: {
        alias: { superdough: superdoughPackageRoot() },
      },
    }),
    transform(code, id) {
      if (!id.split("?")[0]?.endsWith(SUPERDOUGH_MODULE_SUFFIX)) return;
      const match = EMBEDDED_WORKLET.exec(code);
      if (!match?.[1] || !match[2]) {
        this.error("Could not find superdough's embedded AudioWorklet.");
      }

      workletSource = Buffer.from(match[2], "base64").toString("utf8");
      if (!workletSource.includes("registerProcessor")) {
        this.error("Superdough's embedded AudioWorklet is not a processor module.");
      }

      const declaration = match[0];
      const replacement = declaration.replace(
        /"data:text\/javascript;base64,[A-Za-z0-9+/=]+"/,
        JSON.stringify("algorave://app/superdough-worklets.js"),
      );
      return code.replace(declaration, replacement);
    },
    generateBundle() {
      if (!workletSource) {
        this.error("The same-origin superdough AudioWorklet was not extracted.");
      }
      this.emitFile({
        type: "asset",
        fileName: "superdough-worklets.js",
        source: workletSource,
      });
    },
  };
}

const kabelsalatStub = fileURLToPath(
  new URL("./src/kabelsalat-stub.ts", import.meta.url),
);

export default defineConfig({
  base: "/",
  plugins: [sameOriginSuperdoughWorklet()],
  resolve: {
    alias: {
      "@kabelsalat/web": kabelsalatStub,
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2022",
    sourcemap: false,
    rollupOptions: {
      output: {
        inlineDynamicImports: true,
        entryFileNames: "engine.js",
        chunkFileNames: "[name].js",
        assetFileNames: "[name][extname]",
      },
    },
  },
});
