export interface CreateAccountRequest {
  username: string;
}

export interface RenameAccountRequest {
  username: string;
}

export interface SetEmailRequest {
  email: string;
}

export interface AccountResponse {
  id: string;
  username: string;
  email: string | null;
  status: "pending" | "active" | "disabled";
  is_administrator: boolean;
}

export interface AccountListResponse {
  accounts: AccountResponse[];
}

export interface AccountSessionResponse {
  id: string;
  client: string;
  signed_in_at: string;
  last_used_at: string;
  current: boolean;
}

export interface AccountSessionListResponse {
  sessions: AccountSessionResponse[];
}

export interface ActivationCodeResponse {
  code: string;
  expires_in_seconds: number;
}

export interface AccountActivationResponse {
  account: AccountResponse;
  activation: ActivationCodeResponse;
}
