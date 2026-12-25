import { expect, test } from "@playwright/test";
import { jwtVerify } from "jose";
import { ORIGIN } from "./support/browser";
import { AUDIENCE, discoverIssuer, signedToken } from "./support/oidc-client";

test("the token no longer verifies after the key is replaced", async () => {
  const issuer = await discoverIssuer();
  try {
    const verification = jwtVerify(signedToken(), issuer.keys, {
      issuer: ORIGIN,
      audience: AUDIENCE,
      algorithms: ["RS256"],
    });

    await expect(verification).rejects.toMatchObject({ code: "ERR_JWKS_NO_MATCHING_KEY" });
  } finally {
    await issuer.close();
  }
});
