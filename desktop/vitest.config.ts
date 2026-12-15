import path from "node:path";

export default {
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
};
