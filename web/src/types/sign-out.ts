export interface SignOutCallRequest {
  /** The request of the application, in base64url, as the page received it. */
  request: string;
  confirmed: boolean;
}

export type SignOutCallResponse =
  | { outcome: "confirm"; username: string }
  | { outcome: "signed_out"; return_to: string | null };
