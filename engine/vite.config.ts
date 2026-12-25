import { Buffer } from "node:buffer";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";

const SUPERDOUGH_MODULE_SUFFIX = "/superdough/dist/index.mjs";
const STRUDEL_WEBAUDIO_SUFFIX = "/@strudel/webaudio/dist/index.mjs";
const EMBEDDED_WORKLET =
  /\bconst\s+([A-Za-z_$][\w$]*)\s*=\s*"data:text\/javascript;base64,([A-Za-z0-9+/=]+)"/;
// WebKitGTK + PipeWire filter-chain sinks can report destination.maxChannelCount === 0
// while destination.channelCount is already 2; assigning 0 throws NotSupportedError and
// aborts every superdough note and the analyser tap.
const DEST_CHANNEL_ASSIGN =
  /const\s+([A-Za-z_$][\w$]*)\s*=\s*this\.audioContext,\s*([A-Za-z_$][\w$]*)\s*=\s*\1\.destination\.maxChannelCount;\s*this\.audioContext\.destination\.channelCount\s*=\s*\2,/;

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
      const cleanId = id.split("?")[0] ?? "";
      const isSuperdough = cleanId.endsWith(SUPERDOUGH_MODULE_SUFFIX);
      const isWebaudio = cleanId.endsWith(STRUDEL_WEBAUDIO_SUFFIX);
      if (!isSuperdough && !isWebaudio) return;

      let transformed = code;
      if (isSuperdough) {
        const match = EMBEDDED_WORKLET.exec(transformed);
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
          '(typeof location !== "undefined" && location.origin && location.origin !== "null" ? location.origin + "/superdough-worklets.js" : "algorave://app/superdough-worklets.js")',
        );
        transformed = transformed.replace(declaration, replacement);
      }

      const channelMatch = DEST_CHANNEL_ASSIGN.exec(transformed);
      if (!channelMatch?.[1] || !channelMatch[2]) {
        this.error(`Could not find destination channelCount assignment in ${cleanId}.`);
      }
      const [, ctxVar, maxVar] = channelMatch;
      transformed = transformed.replace(
        channelMatch[0],
        `const ${ctxVar} = this.audioContext, ${maxVar} = ${ctxVar}.destination.maxChannelCount; if (${maxVar} > 0) { try { this.audioContext.destination.channelCount = ${maxVar}; } catch {} }`,
      );
      return transformed;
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
        codeSplitting: false,
        entryFileNames: "engine.js",
        chunkFileNames: "[name].js",
        assetFileNames: "[name][extname]",
      },
    },
  },
});
