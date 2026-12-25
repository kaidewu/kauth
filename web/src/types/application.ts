export interface RegisterApplicationRequest {
  name: string;
  callbacks: string[];
}

export interface ApplicationResponse {
  client_id: string;
  name: string;
  callbacks: string[];
}

export interface ApplicationListResponse {
  applications: ApplicationResponse[];
}

export interface ApplicationRegistrationResponse {
  application: ApplicationResponse;
  client_secret: string;
}
