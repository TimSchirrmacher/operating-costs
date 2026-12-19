FROM docker.io/library/rust:1.100-alpine3.25 AS tools
RUN rustup component add rustfmt clippy
# cargo-audit prüft die Abhängigkeiten gegen die RustSec-Datenbank bekannter Sicherheitslücken.
# cargo-auditable schreibt die Liste der Abhängigkeiten ins Binary. Nur so erkennt der
# Schwachstellen-Scan der Registry (Trivy), welche Rust-Pakete im Image stecken.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install cargo-audit cargo-auditable --locked

FROM tools AS source
WORKDIR /src
ENV CARGO_TARGET_DIR=/target
COPY Cargo.toml Cargo.lock ./
COPY templates ./templates
COPY static ./static
COPY migrations ./migrations
COPY vorlagen ./vorlagen
COPY modelle ./modelle
COPY src ./src

# Format, Lints, Tests und Sicherheitslücken. build.sh baut diese Stage vor dem eigentlichen Image.
FROM source AS check
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/target \
    touch src/main.rs \
    && cargo fmt --check \
    && cargo clippy --locked --all-targets -- -D warnings \
    && cargo test --locked \
    && cargo audit

# Alpine linkt gegen musl, das Binary ist daher statisch und läuft ohne Basis-Image.
# "touch" verhindert, dass cargo bei älteren Zeitstempeln ein altes Binary aus dem Cache nimmt.
FROM source AS build
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/target \
    touch src/main.rs \
    && cargo auditable build --release --locked \
    && cp /target/release/operating-costs /operating-costs \
    && mkdir /data

FROM scratch AS runtime
# Beschreibung für die Registry. Version, Commit und Zeitpunkt ergänzt build.sh.
LABEL org.opencontainers.image.title="operating-costs" \
      org.opencontainers.image.description="Weboberfläche unter /nebenkosten/: Betriebskostenabrechnung mit Belegen, Zählerständen und Umlageschlüsseln. Liest Bescheide (PDF oder Foto) per Texterkennung und teilt Sammelpositionen auf. Schreiben aus LaTeX-Vorlagen, gebaut vom Service latex-builder, abgelegt im Volume /data. Trägt neue Vorauszahlungen in die Eingangskontrolle ein. Teil von immobilien-stack." \
      org.opencontainers.image.source="https://github.com/TimSchirrmacher/operating-costs" \
      org.opencontainers.image.url="https://github.com/TimSchirrmacher/operating-costs#readme" \
      org.opencontainers.image.documentation="https://github.com/TimSchirrmacher/operating-costs#readme" \
      org.opencontainers.image.vendor="Tim Schirrmacher"
COPY --from=build /operating-costs /operating-costs
# Datenverzeichnis für das Volume: ein neues Volume übernimmt Eigentümer und Rechte von hier
COPY --from=build --chown=65532:65532 /data /data
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/operating-costs"]
CMD ["run"]
