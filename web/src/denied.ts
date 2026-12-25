const query = new URLSearchParams(location.search);
query.set("prompt", "none");
(document.getElementById("return") as HTMLAnchorElement).href = `/oidc/authorize?${query}`;
(document.getElementById("return-line") as HTMLElement).hidden = false;

export {};
