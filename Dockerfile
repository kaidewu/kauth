FROM node:22.23.1-trixie-slim@sha256:e6d9a389d34ff9678438af985c9913fbd1eb6ed36e80fea56644f4b4f6dd70ba AS web
WORKDIR /build/web
RUN corepack enable
COPY web/package.json web/pnpm-lock.yaml web/pnpm-workspace.yaml ./
RUN corepack install && pnpm install --frozen-lockfile
COPY web/index.html web/enroll.html web/console.html web/passkeys.html web/groups.html web/applications.html web/audit.html web/themes.html web/denied.html web/invalid-request.html web/sign-out.html web/login-sign-in.html web/login-denied.html web/login-preview-sign-in.html web/login-preview-denied.html web/tsconfig.json web/vite.config.ts ./
COPY web/src ./src
RUN pnpm build

FROM rust:1.100.1-slim-trixie@sha256:bdf548b9314415469f081d13981d641e7720fb716ca288af2006993cdf8fd819 AS server
WORKDIR /build
COPY rust-toolchain.toml Cargo.toml Cargo.lock ./
COPY migrations ./migrations
COPY src ./src
COPY themes ./themes
RUN cargo build --release --locked
# The image ships these crates in binary form, so it must carry their license texts.
RUN mkdir /licenses \
    && cargo tree --locked --edges normal --prefix none --format '{p} | {l} | {r}' \
        | sed -e 's/ (\*)$//' -e 's/ (proc-macro)//' | grep -v '^kauth ' | sort -u > /licenses/crates.txt \
    && sed -E 's/^([^ ]+) v([^ ]+) .*/\1-\2/' /licenses/crates.txt | while read -r crate; do \
        find "$CARGO_HOME"/registry/src/*/"$crate" -maxdepth 1 -type f \
            \( -iname 'licen[sc]e*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \) \
            -exec install -D -m 644 -t "/licenses/$crate" {} + || exit 1; \
    done

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY LICENCE /app/LICENCE
COPY --from=server /licenses /app/licenses
COPY themes/licenses /app/licenses/fonts
COPY --from=server /build/target/release/kauth /app/kauth
COPY --from=web /build/web/dist /app/web
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/app/kauth"]
