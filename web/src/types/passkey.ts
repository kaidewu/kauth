export interface PasskeyResponse {
  id: string;
  created_at: string;
  last_used_at: string | null;
}

export interface PasskeyListResponse {
  passkeys: PasskeyResponse[];
}

export interface PasskeyVerificationResponse {
  ceremony_id: string;
  options: { publicKey: PublicKeyCredentialRequestOptionsJSON };
}

export interface VerifyPasskeyRequest {
  ceremony_id: string;
  credential: AuthenticationResponseJSON;
}
