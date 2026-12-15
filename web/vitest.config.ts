import path from "node:path";
import { defineConfig } from "vitest/config";

export default defineConfig({
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
      "@streampeer/ui": path.resolve(__dirname, "../packages/ui/src"),
      "@streampeer/player-shared": path.resolve(
        __dirname,
        "../packages/player-shared/src"
      ),
    },
  },
  test: {
    environment: "node",
    passWithNoTests: true,
  },
});
