import type { Page } from "@playwright/test";
import { HOST } from "./browser";

// CDP rather than Playwright's Credentials class, which replaces navigator.credentials
// and would bypass the browser's own origin and user verification rules.
export async function addVirtualAuthenticator(page: Page, { hasResidentKey = true } = {}) {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const add = async () => {
    const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", {
      options: {
        protocol: "ctap2",
        transport: "internal",
        hasResidentKey,
        hasUserVerification: true,
        isUserVerified: true,
        automaticPresenceSimulation: true,
      },
    });
    return authenticatorId;
  };
  let authenticatorId = await add();

  const credentials = async () =>
    (await cdp.send("WebAuthn.getCredentials", { authenticatorId })).credentials;

  return {
    credentials,
    /** Removes the authenticator with its keys and continues with an empty one. */
    async replace() {
      await cdp.send("WebAuthn.removeVirtualAuthenticator", { authenticatorId });
      authenticatorId = await add();
    },
    // getCredentials omits the relying party of a non-resident credential.
    async importCredential(credential: Awaited<ReturnType<typeof credentials>>[number]) {
      await cdp.send("WebAuthn.addCredential", {
        authenticatorId,
        credential: { ...credential, rpId: HOST },
      });
    },
    async setUserVerified(isUserVerified: boolean) {
      await cdp.send("WebAuthn.setUserVerified", { authenticatorId, isUserVerified });
    },
    async setBadUserVerification(isBadUV: boolean) {
      await cdp.send("WebAuthn.setResponseOverrideBits", { authenticatorId, isBadUV });
    },
  };
}
