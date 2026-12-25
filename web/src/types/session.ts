export interface BeginSignInRequest {
  username: string;
}

export interface BeginSignInResponse {
  options: { publicKey: PublicKeyCredentialRequestOptionsJSON };
}

export interface FinishSignInRequest {
  credential: AuthenticationResponseJSON;
}

export interface SessionResponse {
  username: string;
  is_administrator: boolean;
}
