import { expect, test } from "@playwright/test";
import { calculateJwkThumbprint, jwtVerify } from "jose";
import { ORIGIN } from "./support/browser";
import { AUDIENCE, discoverIssuer, signedToken } from "./support/oidc-client";

test("a standard library verifies the token with the published key", async () => {
  const issuer = await discoverIssuer();
  try {
    expect(issuer.config.serverMetadata().supportsPKCE()).toBe(true);

    const { protectedHeader } = await jwtVerify(signedToken(), issuer.keys, {
      issuer: ORIGIN,
      audience: AUDIENCE,
      algorithms: ["RS256"],
    });

    const [key, ...others] = issuer.keys.jwks()!.keys;
    expect(others).toEqual([]);
    const thumbprint = await calculateJwkThumbprint(key!);
    expect(key!.kid).toBe(thumbprint);
    expect(protectedHeader.kid).toBe(thumbprint);
  } finally {
    await issuer.close();
  }
});
