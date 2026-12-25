export interface BeginEnrollmentRequest {
  username: string;
  code: string;
}

export interface BeginEnrollmentResponse {
  ceremony_id: string;
  options: { publicKey: PublicKeyCredentialCreationOptionsJSON };
}

export interface FinishEnrollmentRequest {
  ceremony_id: string;
  credential: RegistrationResponseJSON;
}
