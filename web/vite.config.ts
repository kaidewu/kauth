import { readFileSync } from "node:fs";
import { defineConfig, type Plugin } from "vite";

const BOOT = "src/scheme-boot.js";

/** Vite bundles modules only, and a module would run after the first paint. */
function schemeBoot(): Plugin {
  return {
    name: "kauth-scheme-boot",
    buildStart() {
      if (this.environment.mode !== "build") return;
      this.emitFile({ type: "asset", name: "scheme-boot.js", source: readFileSync(BOOT, "utf8") });
    },
    transformIndexHtml: {
      order: "post",
      handler(_html, { bundle }) {
        const built = Object.values(bundle ?? {}).find(
          (file) => file.type === "asset" && file.names.includes("scheme-boot.js"),
        );
        if (bundle && !built) throw new Error("scheme-boot.js was not emitted");
        const src = `/${built?.fileName ?? BOOT}`;
        return [{ tag: "script", attrs: { src }, injectTo: "head-prepend" }];
      },
    },
  };
}

export default defineConfig({
  base: "/",
  envPrefix: "KAUTH_WEB_UNUSED_",
  plugins: [schemeBoot()],
  build: {
    outDir: "dist",
    assetsDir: "assets",
    sourcemap: false,
    // Older browsers lack the passkey calls these pages need. A lower target also rewrites
    // light-dark() into a form that ignores the scheme chosen with the button.
    cssTarget: ["chrome129", "firefox120", "safari18"],
    rolldownOptions: {
      input: [
        "index.html",
        "sign-out.html",
        "enroll.html",
        "console.html",
        "passkeys.html",
        "groups.html",
        "applications.html",
        "audit.html",
        "themes.html",
        "denied.html",
        "invalid-request.html",
        "login-sign-in.html",
        "login-denied.html",
        "login-preview-sign-in.html",
        "login-preview-denied.html",
      ],
    },
  },
});
