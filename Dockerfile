# syntax=docker/dockerfile:1.7
# OjanPDF server: Axum + PDFium + LibreOffice + Tesseract, serving the Vue frontend.

FROM node:20-slim AS web
WORKDIR /src/apps/web
COPY apps/web/package.json apps/web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci
COPY apps/web/ ./
RUN npm run build

FROM rust:1-slim-trixie AS server
RUN apt-get update && apt-get install -y --no-install-recommends curl ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY scripts/fetch-pdfium.sh scripts/
RUN bash scripts/fetch-pdfium.sh
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY apps/server apps/server
# Workspace member; only its manifest and sources are needed to resolve the workspace.
COPY apps/desktop/src-tauri/Cargo.toml apps/desktop/src-tauri/Cargo.toml
COPY apps/desktop/src-tauri/src apps/desktop/src-tauri/src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p server && cp target/release/server /usr/local/bin/ojanpdf-server

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      libreoffice-writer-nogui libreoffice-calc-nogui libreoffice-impress-nogui \
      tesseract-ocr tesseract-ocr-eng tesseract-ocr-ind \
      libheif-examples \
      fonts-liberation fonts-crosextra-carlito fonts-crosextra-caladea fonts-dejavu-core \
      tini \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --home-dir /home/ojan ojan \
    && mkdir -p /data && chown ojan /data
COPY --from=server /src/vendor/pdfium/lib/libpdfium.so /opt/pdfium/libpdfium.so
COPY --from=server /usr/local/bin/ojanpdf-server /usr/local/bin/ojanpdf-server
COPY --from=web /src/apps/web/dist /opt/ojanpdf/web
ENV BIND=0.0.0.0:8080 \
    DATA_DIR=/data \
    WEB_DIST=/opt/ojanpdf/web \
    PDFIUM_LIB_DIR=/opt/pdfium \
    OCR_PROVIDER=tesseract \
    RUST_LOG=info
USER ojan
VOLUME /data
EXPOSE 8080
ENTRYPOINT ["tini", "--", "ojanpdf-server"]
