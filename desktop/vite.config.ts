import path from "node:path";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const fromNodeModules = (pkg: string) =>
  path.resolve(__dirname, "./node_modules", pkg);

export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
      "@streampeer/ui": path.resolve(__dirname, "../packages/ui/src"),
      "@streampeer/player-shared": path.resolve(
        __dirname,
        "../packages/player-shared/src"
      ),
      react: fromNodeModules("react"),
      "react-dom": fromNodeModules("react-dom"),
      clsx: fromNodeModules("clsx"),
      "tailwind-merge": fromNodeModules("tailwind-merge"),
      "class-variance-authority": fromNodeModules("class-variance-authority"),
      "lucide-react": fromNodeModules("lucide-react"),
      "radix-ui": fromNodeModules("radix-ui"),
    },
  },
});
