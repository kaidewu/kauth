export interface RegisterApplicationRequest {
  name: string;
  callbacks: string[];
  sign_out_addresses?: string[];
}

export interface EditApplicationRequest {
  name: string;
  callbacks: string[];
  sign_out_addresses: string[];
}

export interface ApplicationResponse {
  client_id: string;
  name: string;
  callbacks: string[];
  sign_out_addresses: string[];
}

export interface ApplicationListResponse {
  applications: ApplicationResponse[];
}

export interface ApplicationRegistrationResponse {
  application: ApplicationResponse;
  client_secret: string;
}
