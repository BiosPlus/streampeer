# syntax=docker/dockerfile:1

FROM golang:1.26-alpine AS builder
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY cmd ./cmd
COPY internal ./internal
ARG VERSION=dev
ARG COMMIT=none
ARG DATE=unknown
RUN CGO_ENABLED=0 GOOS=linux go build -trimpath \
    -ldflags="-s -w -X main.version=${VERSION} -X main.commit=${COMMIT} -X main.date=${DATE}" \
    -o /out/streampeer-host ./cmd/streampeer-host

FROM cloudflare/cloudflared:latest AS cloudflared
FROM openziti/zrok:latest AS zrok

FROM alpine:3.21
RUN apk add --no-cache \
    bash \
    ca-certificates \
    ffmpeg \
    tzdata

COPY --from=builder /out/streampeer-host /usr/local/bin/streampeer-host
COPY --from=cloudflared /usr/local/bin/cloudflared /usr/local/bin/cloudflared
COPY --from=zrok /usr/local/bin/zrok /usr/local/bin/zrok
COPY entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod +x /usr/local/bin/entrypoint.sh

ENV RTMP_LISTEN="127.0.0.1:1935" \
    HTTP_LISTEN="127.0.0.1:8080" \
    HLS_DIR="/dev/shm/streampeer" \
    VIEWER_BASE_URL="https://streampeer.pages.dev" \
    EGRESS_MODE="quicktunnel" \
    RATE_LIMIT_SEGMENTS_PER_MIN="24" \
    RATE_LIMIT_BURST="6" \
    HLS_SEGMENT_TIME="10" \
    HLS_LIST_SIZE="12"

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
