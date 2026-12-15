# syntax=docker/dockerfile:1

FROM golang:1.26-alpine@sha256:d8fb4fff81351d1107e8cf6e1e542e556dcb78bb55e70631c65813e4a4e685dd AS builder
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

FROM cloudflare/cloudflared:latest@sha256:cfe98613e211b393c5dd7dfd7adc4d302a16d87d7601b5f193edf343cc1e0254 AS cloudflared
FROM openziti/zrok2:2.0.12@sha256:5e23456fd036b06a4bed8911cdbfb48b33dbe2537e1b8d2f1c5bd38160a66125 AS zrok

FROM alpine:3.25@sha256:69447917796609cfd4bc55d0e4989e311549510ca3c5ee4eb768e25dce5f78bc
RUN apk add --no-cache \
    bash \
    ca-certificates \
    ffmpeg \
    tzdata

RUN addgroup -g 10001 -S streampeer \
    && adduser -u 10001 -S -G streampeer -h /home/streampeer streampeer \
    && mkdir -p /home/streampeer/.zrok /home/streampeer/.zrok2 /dev/shm/streampeer \
    && chown -R 10001:10001 /home/streampeer /dev/shm/streampeer

COPY --from=builder /out/streampeer-host /usr/local/bin/streampeer-host
COPY --from=cloudflared /usr/local/bin/cloudflared /usr/local/bin/cloudflared
COPY --from=zrok /usr/local/bin/zrok2 /usr/local/bin/zrok
COPY entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod 0755 /usr/local/bin/entrypoint.sh

ENV HOME="/home/streampeer" \
    RTMP_LISTEN="127.0.0.1:1935" \
    HTTP_LISTEN="127.0.0.1:8080" \
    HLS_DIR="/dev/shm/streampeer" \
    VIEWER_BASE_URL="https://streampeer.pages.dev" \
    EGRESS_MODE="quicktunnel" \
    RATE_LIMIT_SEGMENTS_PER_MIN="24" \
    RATE_LIMIT_BURST="6" \
    HLS_SEGMENT_TIME="10" \
    HLS_LIST_SIZE="12"

USER 10001:10001
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
